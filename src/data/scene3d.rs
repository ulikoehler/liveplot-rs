//! CPU-side 3D scene construction for XYZ scopes.
//!
//! This module deliberately separates *scene construction* from rendering.  It
//! joins stream data into cache-friendly flat arrays, evaluates parametric
//! math surfaces, and leaves all egui/Vulkan presentation decisions to the
//! renderer.  The implementation is optimized for the common live case where
//! all channels of one 3D series share the same timestamp grid.

use crate::data::expr::{parse, BinOp, Expr, Func, SpatialVar};
use crate::data::trace_look::TraceLook;
use crate::data::traces::{TraceRef, TracesCollection};
use std::collections::HashSet;

/// Source for one spatial axis of a streamed 3D line.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Axis3DSource {
    /// No binding yet; the axis evaluates to a gap until configured.
    #[default]
    None,
    /// Sample a trace with last-sample-hold semantics on the series time grid.
    Trace(TraceRef),
    /// Use the sample timestamp.
    Time,
    /// Use the zero-based output sample index.
    Index,
    /// Use a constant value.
    Constant(f64),
}

/// Source for the scalar fourth/color axis.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Color3DSource {
    /// No scalar channel; use the series' fixed [`TraceLook`] color.
    #[default]
    Fixed,
    /// Use the already-computed Z coordinate.
    Z,
    /// Use the sample timestamp.
    Time,
    /// Sample a trace with last-sample-hold semantics.
    Trace(TraceRef),
    /// Use a constant scalar value.
    Constant(f64),
    /// Evaluate a spatial math expression (`t`, `u`, `v`, `x`, `y`, `z`,
    /// `{trace}`, and `at({trace}, time_expr)`).
    Expression(String),
}

/// User override for automatic XYZ row classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum XyzRowMode {
    /// Infer line vs. surface from trace shapes and math-axis dependencies.
    #[default]
    Auto,
    /// Force pointwise line/trajectory construction.
    Line,
    /// Force surface construction when a compatible surface input exists.
    Surface,
}

/// One streamed XYZ line definition.
#[derive(Debug, Clone)]
pub struct XyzSeriesBinding {
    pub x: Axis3DSource,
    pub y: Axis3DSource,
    pub z: Axis3DSource,
    pub color: Color3DSource,
    pub look: TraceLook,
    /// Optional display label. When empty, one is generated from the bindings.
    pub label: String,
    /// Maximum number of points submitted to the renderer. Higher-density data
    /// is stride-decimated while preserving both endpoints.
    pub max_render_points: usize,
    pub visible: bool,
    /// Automatic classification can be overridden for ambiguous rows.
    pub mode: XyzRowMode,
}

impl Default for XyzSeriesBinding {
    fn default() -> Self {
        Self {
            x: Axis3DSource::default(),
            y: Axis3DSource::default(),
            z: Axis3DSource::default(),
            color: Color3DSource::default(),
            look: TraceLook::default(),
            label: String::new(),
            max_render_points: 2_000,
            visible: true,
            mode: XyzRowMode::Auto,
        }
    }
}

impl XyzSeriesBinding {
    /// Unique trace dependencies of this binding, including color expressions.
    pub fn trace_refs(&self) -> Vec<TraceRef> {
        collect_binding_traces(self)
    }

    /// Whether this binding references `trace` on any spatial or color axis.
    pub fn uses_trace(&self, trace: &TraceRef) -> bool {
        self.trace_refs().iter().any(|t| t == trace)
    }

    /// Ordinary `(x,y,z)` trajectory from three scalar traces.
    pub fn xyz_traces(x: impl Into<String>, y: impl Into<String>, z: impl Into<String>) -> Self {
        Self {
            x: Axis3DSource::Trace(TraceRef::new(x.into())),
            y: Axis3DSource::Trace(TraceRef::new(y.into())),
            z: Axis3DSource::Trace(TraceRef::new(z.into())),
            color: Color3DSource::Z,
            ..Default::default()
        }
    }

    /// XY-time trajectory preset: spatial axes are `(x, y, t)`, with time as
    /// the fourth/color axis by default.
    pub fn xy_time(x: impl Into<String>, y: impl Into<String>) -> Self {
        Self {
            x: Axis3DSource::Trace(TraceRef::new(x.into())),
            y: Axis3DSource::Trace(TraceRef::new(y.into())),
            z: Axis3DSource::Time,
            color: Color3DSource::Time,
            ..Default::default()
        }
    }
}

/// How the `v` coordinate of a math surface is interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SurfaceTimeMode3D {
    /// Static parametric `(u,v)` surface evaluated at the latest input time.
    #[default]
    Static,
    /// Rolling-time surface: normalized `v` maps linearly into
    /// `[latest - time_window, latest]`. This is the `(x,t,z)` waterfall mode.
    Rolling,
    /// Stacked time snapshots: row `v` maps to discrete times separated by
    /// `time_window` seconds (despite the field name, in this mode
    /// `time_window` is the snapshot interval `dt`).
    Snapshots,
}

/// How evaluated surface rows are presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurfaceGeometry3D {
    /// Connect neighboring rows and columns as a dense triangle mesh.
    #[default]
    Mesh,
    /// Render each time/v row as an independent line strip. This is the
    /// natural presentation for stacked `(x,y)` time snapshots.
    RowLines,
}

/// Dense parametric math surface definition.
///
/// Expressions are evaluated sequentially per vertex: first `x_expr`, then
/// `y_expr` (which may refer to `x`), then `z_expr` (which may refer to `x`
/// and `y`), and finally `color_expr` (which may refer to all spatial
/// coordinates). Available variables are `u`, `v`, `t`, `x`, `y`, `z`,
/// trace references `{name}`, and explicit-time samples `at({name}, expr)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Surface3DDef {
    pub name: String,
    pub x_expr: String,
    pub y_expr: String,
    pub z_expr: String,
    /// Empty means "use z" as the scalar color value.
    pub color_expr: String,
    /// Number of rows in the `v` direction.
    pub rows: usize,
    /// Number of columns in the `u` direction.
    pub cols: usize,
    pub u_range: (f64, f64),
    pub v_range: (f64, f64),
    pub time_mode: SurfaceTimeMode3D,
    pub geometry: SurfaceGeometry3D,
    /// Rolling window for [`SurfaceTimeMode3D::Rolling`], snapshot interval
    /// for [`SurfaceTimeMode3D::Snapshots`], ignored for static surfaces.
    pub time_window: f64,
    pub visible: bool,
}

impl Default for Surface3DDef {
    fn default() -> Self {
        Self {
            name: "surface".to_string(),
            x_expr: "u".to_string(),
            y_expr: "v".to_string(),
            z_expr: "0".to_string(),
            color_expr: String::new(),
            rows: 65,
            cols: 65,
            u_range: (-1.0, 1.0),
            v_range: (-1.0, 1.0),
            time_mode: SurfaceTimeMode3D::Static,
            geometry: SurfaceGeometry3D::Mesh,
            time_window: 10.0,
            visible: true,
        }
    }
}

impl Surface3DDef {
    /// Rolling waterfall preset for a declared vector group: axes are
    /// `(element index u, time t, value)`, with value also used as color.
    ///
    /// `vector_base` must be declared in the vector registry; elements are
    /// sampled as `base[u]` at time `t` via `at_elem`.
    pub fn rolling_vector_waterfall(
        vector_base: impl Into<String>,
        element_count: usize,
        time_window: f64,
    ) -> Self {
        let base = vector_base.into();
        Self {
            name: format!("{base} waterfall"),
            x_expr: "u".to_string(),
            y_expr: "t".to_string(),
            z_expr: format!("at_elem({{{base}}}, u, t)"),
            rows: 65,
            cols: element_count.max(2),
            u_range: (0.0, element_count.saturating_sub(1) as f64),
            v_range: (0.0, 1.0),
            time_mode: SurfaceTimeMode3D::Rolling,
            geometry: SurfaceGeometry3D::Mesh,
            time_window,
            visible: true,
            ..Default::default()
        }
    }

    /// Stacked `(x,y)` time-snapshot preset for two declared vector groups.
    /// Each row is one time snapshot drawn as a separate XY polyline; z is
    /// the snapshot time and color defaults to z/time.
    pub fn stacked_vector_xy_snapshots(
        x_vector_base: impl Into<String>,
        y_vector_base: impl Into<String>,
        element_count: usize,
        snapshot_count: usize,
        snapshot_dt: f64,
    ) -> Self {
        let xbase = x_vector_base.into();
        let ybase = y_vector_base.into();
        Self {
            name: format!("{xbase}/{ybase} time stack"),
            x_expr: format!("at_elem({{{xbase}}}, u, t)"),
            y_expr: format!("at_elem({{{ybase}}}, u, t)"),
            z_expr: "t".to_string(),
            rows: snapshot_count.max(2),
            cols: element_count.max(2),
            u_range: (0.0, element_count.saturating_sub(1) as f64),
            v_range: (0.0, 1.0),
            time_mode: SurfaceTimeMode3D::Snapshots,
            geometry: SurfaceGeometry3D::RowLines,
            time_window: snapshot_dt,
            visible: true,
            ..Default::default()
        }
    }
}

/// Settings for the independent scalar/color axis.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorAxisSettings {
    pub enabled: bool,
    pub auto_fit: bool,
    pub bounds: (f64, f64),
    pub log_scale: bool,
    pub name: Option<String>,
    pub colormap: ColorMap3D,
}

impl Default for ColorAxisSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_fit: true,
            bounds: (0.0, 1.0),
            log_scale: false,
            name: None,
            colormap: ColorMap3D::Viridis,
        }
    }
}

/// Built-in scalar colormaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorMap3D {
    #[default]
    Viridis,
    Turbo,
    Grayscale,
}

/// Camera state for the lightweight CPU 3D renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera3DState {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    /// Normalized target/center in data units. Defaults to the data center.
    pub center: Option<[f64; 3]>,
}

impl Default for Camera3DState {
    fn default() -> Self {
        Self {
            yaw: -0.75,
            pitch: 0.55,
            zoom: 1.0,
            center: None,
        }
    }
}

/// One prepared line in flat cache-friendly arrays.
#[derive(Debug, Clone)]
pub struct LineInstance3D {
    pub label: String,
    /// Row-major XYZ triples.
    pub positions: Vec<[f64; 3]>,
    /// Per-point scalar color values. Empty means fixed-color rendering.
    pub color_values: Vec<f64>,
    pub look: TraceLook,
}

/// One dense row-major surface mesh. Triangle topology is implicit and shared
/// by renderers for a given `(rows, cols)`.
#[derive(Debug, Clone)]
pub struct SurfaceInstance3D {
    pub label: String,
    pub rows: usize,
    pub cols: usize,
    pub geometry: SurfaceGeometry3D,
    /// `rows * cols` row-major XYZ triples. Non-finite vertices create holes.
    pub positions: Vec<[f64; 3]>,
    /// `rows * cols` scalar color values.
    pub color_values: Vec<f64>,
}

/// CPU-side scene ready for projection/rendering.
#[derive(Debug, Clone, Default)]
pub struct Scene3D {
    pub lines: Vec<LineInstance3D>,
    pub surfaces: Vec<SurfaceInstance3D>,
    /// Finite spatial bounds, if any geometry exists.
    pub bounds: Option<([f64; 3], [f64; 3])>,
    /// Finite scalar-color bounds, if any scalar-colored geometry exists.
    pub color_bounds: Option<(f64, f64)>,
    pub latest_time: Option<f64>,
    /// Non-fatal surface parse/evaluation errors, keyed by surface name.
    pub surface_errors: Vec<(String, String)>,
}

/// Monotonic last-sample-hold sampler. Because output timestamps are produced
/// in ascending order, each input cursor advances amortized O(1) per output.
struct TraceSampler<'a> {
    points: &'a std::collections::VecDeque<[f64; 2]>,
    next_idx: usize,
    current_idx: Option<usize>,
    offset: f64,
}

impl<'a> TraceSampler<'a> {
    fn new(points: &'a std::collections::VecDeque<[f64; 2]>, offset: f64) -> Self {
        Self {
            points,
            next_idx: 0,
            current_idx: None,
            offset,
        }
    }

    #[inline]
    fn sample_le(&mut self, t: f64) -> Option<f64> {
        while self.points.get(self.next_idx).is_some_and(|p| p[0] <= t) {
            self.current_idx = Some(self.next_idx);
            self.next_idx += 1;
        }
        self.current_idx
            .and_then(|i| self.points.get(i))
            .map(|p| p[1] + self.offset)
    }
}

#[inline]
fn source_trace(src: &Axis3DSource) -> Option<&TraceRef> {
    match src {
        Axis3DSource::Trace(name) => Some(name),
        _ => None,
    }
}

#[inline]
fn color_source_trace(src: &Color3DSource) -> Option<&TraceRef> {
    match src {
        Color3DSource::Trace(name) => Some(name),
        _ => None,
    }
}

fn axis_label(src: &Axis3DSource) -> String {
    match src {
        Axis3DSource::None => "empty".to_string(),
        Axis3DSource::Trace(name) => name.to_string(),
        Axis3DSource::Time => "t".to_string(),
        Axis3DSource::Index => "index".to_string(),
        Axis3DSource::Constant(v) => format!("{v}"),
    }
}

fn push_unique_trace(out: &mut Vec<TraceRef>, seen: &mut HashSet<TraceRef>, name: &TraceRef) {
    if seen.insert(name.clone()) {
        out.push(name.clone());
    }
}

fn collect_binding_traces(binding: &XyzSeriesBinding) -> Vec<TraceRef> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for src in [&binding.x, &binding.y, &binding.z] {
        if let Some(name) = source_trace(src) {
            push_unique_trace(&mut out, &mut seen, name);
        }
    }
    if let Some(name) = color_source_trace(&binding.color) {
        push_unique_trace(&mut out, &mut seen, name);
    }
    if let Color3DSource::Expression(expr) = &binding.color {
        if let Ok(ast) = parse(expr) {
            for name in ast.referenced_traces() {
                push_unique_trace(&mut out, &mut seen, &name);
            }
        }
    }
    out
}

fn eval_axis(
    src: &Axis3DSource,
    t: f64,
    index: usize,
    samplers: &mut [(TraceRef, TraceSampler<'_>)],
) -> f64 {
    match src {
        Axis3DSource::None => f64::NAN,
        Axis3DSource::Trace(name) => samplers
            .iter_mut()
            .find(|(n, _)| n == name)
            .and_then(|(_, s)| s.sample_le(t))
            .unwrap_or(f64::NAN),
        Axis3DSource::Time => t,
        Axis3DSource::Index => index as f64,
        Axis3DSource::Constant(v) => *v,
    }
}

fn decimated_indices(len: usize, max_points: usize) -> Vec<usize> {
    if len == 0 || max_points == 0 {
        return Vec::new();
    }
    if len <= max_points {
        return (0..len).collect();
    }
    let max_points = max_points.max(2);
    let stride = (len - 1) / (max_points - 1);
    let mut out: Vec<usize> = (0..len).step_by(stride).collect();
    if out.last().copied() != Some(len - 1) {
        out.push(len - 1);
    }
    out
}

/// Display label for an XYZ series binding: the explicit label when present,
/// otherwise a compact `x × y × z` binding description.
pub fn xyz_series_label(binding: &XyzSeriesBinding) -> String {
    if binding.label.trim().is_empty() {
        format!(
            "{} × {} × {}",
            axis_label(&binding.x),
            axis_label(&binding.y),
            axis_label(&binding.z)
        )
    } else {
        binding.label.clone()
    }
}

/// Build one streamed XYZ line. Returns `None` when no finite points exist.
pub fn build_line_instance(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
) -> Option<LineInstance3D> {
    if !binding.visible || !binding.look.visible {
        return None;
    }

    let trace_names = collect_binding_traces(binding);
    if trace_names.is_empty() {
        return None;
    }

    // CPU-conscious grid selection: use the longest input channel as master
    // and last-sample-hold the others. In the dominant live-streaming case all
    // channels are chunk-aligned, so this is exactly the union/intersection
    // grid but avoids materializing and merging multiple timestamp arrays.
    let mut master: Option<&std::collections::VecDeque<[f64; 2]>> = None;
    let mut samplers = Vec::with_capacity(trace_names.len());
    for name in &trace_names {
        let pts = traces.get_points_ref(name, paused)?;
        let offset = traces.get_trace(name).map_or(0.0, |tr| tr.offset);
        if master.is_none_or(|m| pts.len() > m.len()) {
            master = Some(pts);
        }
        samplers.push((name.clone(), TraceSampler::new(pts, offset)));
    }
    let master = master?;
    if master.is_empty() {
        return None;
    }

    let indices = decimated_indices(master.len(), binding.max_render_points);
    let mut positions = Vec::with_capacity(indices.len());
    let expression_ast = match &binding.color {
        Color3DSource::Expression(expr) => parse(expr).ok(),
        _ => None,
    };
    let has_scalar_color = !matches!(binding.color, Color3DSource::Fixed);
    let mut color_values = if has_scalar_color {
        Vec::with_capacity(indices.len())
    } else {
        Vec::new()
    };

    for out_index in indices {
        let t = master.get(out_index)?[0];
        let x = eval_axis(&binding.x, t, out_index, &mut samplers);
        let y = eval_axis(&binding.y, t, out_index, &mut samplers);
        let z = eval_axis(&binding.z, t, out_index, &mut samplers);
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            continue;
        }

        let c = match &binding.color {
            Color3DSource::Fixed => f64::NAN,
            Color3DSource::Z => z,
            Color3DSource::Time => t,
            Color3DSource::Constant(v) => *v,
            Color3DSource::Trace(name) => samplers
                .iter_mut()
                .find(|(n, _)| n == name)
                .and_then(|(_, s)| s.sample_le(t))
                .unwrap_or(f64::NAN),
            Color3DSource::Expression(_) => expression_ast.as_ref().map_or(f64::NAN, |ast| {
                let mut ctx = SpatialEvalContext {
                    u: 0.0,
                    v: 0.0,
                    t,
                    x,
                    y,
                    z,
                    traces,
                    paused,
                };
                eval_spatial(ast, &mut ctx)
            }),
        };
        if has_scalar_color && !c.is_finite() {
            // A missing scalar is a hole in the same spirit as missing XYZ;
            // dropping it is cheaper and visually clearer than clamping.
            continue;
        }

        positions.push([x, y, z]);
        if has_scalar_color {
            color_values.push(c);
        }
    }

    if positions.is_empty() {
        return None;
    }
    let label = xyz_series_label(binding);
    Some(LineInstance3D {
        label,
        positions,
        color_values,
        look: binding.look.clone(),
    })
}

fn axis_source_matches_global(
    src: &Axis3DSource,
    axis: crate::data::axis1d::GlobalAxis,
    traces: &TracesCollection,
) -> bool {
    use crate::data::axis1d::GlobalAxis;
    let axis_name = traces.global_axis_names.get(&axis);
    match src {
        Axis3DSource::Trace(name) => axis_name.is_some_and(|expected| expected == name),
        Axis3DSource::Time => axis == GlobalAxis::T,
        _ => false,
    }
}

fn axis_gap_vertex(axis: &crate::data::axis1d::Axis1D, idx: usize) -> bool {
    let gap_before = idx > 0 && !axis.same_interval(idx - 1, idx);
    let gap_after = idx + 1 < axis.samples.len() && !axis.same_interval(idx, idx + 1);
    gap_before || gap_after
}

fn sample_trace_value(
    traces: &TracesCollection,
    name: &TraceRef,
    time: f64,
    paused: bool,
) -> Option<f64> {
    let pts = traces.get_points_ref(name, paused)?;
    if pts.is_empty() || !time.is_finite() {
        return None;
    }
    let offset = traces.get_trace(name).map_or(0.0, |tr| tr.offset);
    let mut lo = 0usize;
    let mut hi = pts.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if pts.get(mid)?[0] <= time {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        None
    } else {
        pts.get(lo - 1).map(|p| p[1] + offset)
    }
}

fn axis_group<'a>(
    src: &Axis3DSource,
    traces: &'a TracesCollection,
) -> Option<&'a crate::data::vector::VectorGroup> {
    match src {
        Axis3DSource::Trace(name) => traces.vectors.group(name),
        _ => None,
    }
}

fn group_latest_time(
    group: &crate::data::vector::VectorGroup,
    traces: &TracesCollection,
    paused: bool,
) -> Option<f64> {
    group
        .elements
        .iter()
        .filter_map(|name| traces.get_points_ref(name, paused))
        .filter_map(|pts| pts.back().map(|p| p[0]))
        .reduce(f64::max)
}

fn group_values_at(
    group: &crate::data::vector::VectorGroup,
    traces: &TracesCollection,
    time: f64,
    paused: bool,
) -> Vec<f64> {
    group
        .elements
        .iter()
        .map(|name| sample_trace_value(traces, name, time, paused).unwrap_or(f64::NAN))
        .collect()
}

/// Current-time 3D polyline represented by three equal-length vector groups.
///
/// This is intentionally separate from scalar line construction: the vector
/// index is the spatial sample dimension, while time selects the current
/// vector snapshot. It covers rows such as `X=xvec`, `Y=yvec`, `Z=zvec`.
pub fn build_vector_group_line(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
) -> Option<LineInstance3D> {
    if !binding.visible || !binding.look.visible || binding.mode == XyzRowMode::Surface {
        return None;
    }
    let xg = axis_group(&binding.x, traces)?;
    let yg = axis_group(&binding.y, traces)?;
    let zg = axis_group(&binding.z, traces)?;
    let len = match (xg.shape, yg.shape, zg.shape) {
        (
            crate::data::vector::VectorShape::Vector(nx),
            crate::data::vector::VectorShape::Vector(ny),
            crate::data::vector::VectorShape::Vector(nz),
        ) if nx == ny && ny == nz => nx,
        _ => return None,
    };
    if len < 2 {
        return None;
    }
    let latest = [xg, yg, zg]
        .into_iter()
        .filter_map(|g| group_latest_time(g, traces, paused))
        .reduce(f64::max)?;
    let xs = group_values_at(xg, traces, latest, paused);
    let ys = group_values_at(yg, traces, latest, paused);
    let zs = group_values_at(zg, traces, latest, paused);
    let indices = decimated_indices(len, binding.max_render_points);
    let scalar_color = !matches!(binding.color, Color3DSource::Fixed);
    let mut positions = Vec::with_capacity(indices.len());
    let mut color_values = if scalar_color {
        Vec::with_capacity(indices.len())
    } else {
        Vec::new()
    };
    for i in indices {
        let (x, y, z) = (xs[i], ys[i], zs[i]);
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            continue;
        }
        positions.push([x, y, z]);
        if scalar_color {
            let c = match &binding.color {
                Color3DSource::Fixed => unreachable!(),
                Color3DSource::Z => z,
                Color3DSource::Time => latest,
                Color3DSource::Constant(v) => *v,
                Color3DSource::Trace(name) => {
                    sample_trace_value(traces, name, latest, paused).unwrap_or(f64::NAN)
                }
                Color3DSource::Expression(expr) => parse(expr).ok().map_or(f64::NAN, |ast| {
                    let mut ctx = SpatialEvalContext {
                        u: i as f64,
                        v: 0.0,
                        t: latest,
                        x,
                        y,
                        z,
                        traces,
                        paused,
                    };
                    eval_spatial(&ast, &mut ctx)
                }),
            };
            color_values.push(c);
        }
    }
    if positions.len() < 2 {
        return None;
    }
    Some(LineInstance3D {
        label: xyz_series_label(binding),
        positions,
        color_values,
        look: binding.look.clone(),
    })
}

enum AxisGridValues {
    Matrix(Vec<f64>),
    Vector(Vec<f64>),
    Scalar(f64),
    Index,
    Invalid,
}

impl AxisGridValues {
    #[inline]
    fn value(&self, row: usize, col: usize, cols: usize, horizontal: bool) -> f64 {
        match self {
            Self::Matrix(v) => v.get(row * cols + col).copied().unwrap_or(f64::NAN),
            Self::Vector(v) => {
                let idx = if horizontal { col } else { row };
                v.get(idx).copied().unwrap_or(f64::NAN)
            }
            Self::Scalar(v) => *v,
            Self::Index => {
                (if horizontal { col } else { row }) as f64
            }
            Self::Invalid => f64::NAN,
        }
    }
}

fn prepare_axis_grid_values(
    src: &Axis3DSource,
    rows: usize,
    cols: usize,
    horizontal: bool,
    time: f64,
    traces: &TracesCollection,
    paused: bool,
) -> AxisGridValues {
    match src {
        Axis3DSource::None | Axis3DSource::Index => AxisGridValues::Index,
        Axis3DSource::Time => AxisGridValues::Scalar(time),
        Axis3DSource::Constant(v) => AxisGridValues::Scalar(*v),
        Axis3DSource::Trace(name) => {
            if let Some(group) = traces.vectors.group(name) {
                let values = group_values_at(group, traces, time, paused);
                match group.shape {
                    crate::data::vector::VectorShape::Matrix {
                        rows: gr,
                        cols: gc,
                    } if gr == rows && gc == cols => AxisGridValues::Matrix(values),
                    crate::data::vector::VectorShape::Vector(n)
                        if n == if horizontal { cols } else { rows } =>
                    {
                        AxisGridValues::Vector(values)
                    }
                    _ => AxisGridValues::Invalid,
                }
            } else {
                sample_trace_value(traces, name, time, paused)
                    .map_or(AxisGridValues::Invalid, AxisGridValues::Scalar)
            }
        }
    }
}

fn group_surface_color(
    binding: &XyzSeriesBinding,
    x: f64,
    y: f64,
    z: f64,
    time: f64,
    traces: &TracesCollection,
    paused: bool,
) -> f64 {
    match &binding.color {
        // Surface instances do not carry a fixed RGB color, so the useful
        // automatic default is height coloring even when the row color is fixed.
        Color3DSource::Fixed | Color3DSource::Z => z,
        Color3DSource::Time => time,
        Color3DSource::Constant(v) => *v,
        Color3DSource::Trace(name) => {
            sample_trace_value(traces, name, time, paused).unwrap_or(f64::NAN)
        }
        Color3DSource::Expression(expr) => parse(expr).ok().map_or(f64::NAN, |ast| {
            let mut ctx = SpatialEvalContext {
                u: 0.0,
                v: 0.0,
                t: time,
                x,
                y,
                z,
                traces,
                paused,
            };
            eval_spatial(&ast, &mut ctx)
        }),
    }
}

/// Current-time matrix/height-field surface.
///
/// `Z` must be a declared matrix. X/Y may be same-shaped matrices (parametric
/// mesh), vectors with column/row lengths (height-field coordinates), scalar
/// traces/constants/time, or empty/index. Empty axes default to matrix column
/// and row indices as requested by the unified row design.
pub fn build_matrix_group_surface(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
) -> Option<SurfaceInstance3D> {
    if !binding.visible || !binding.look.visible || binding.mode == XyzRowMode::Line {
        return None;
    }
    let zg = axis_group(&binding.z, traces)?;
    let crate::data::vector::VectorShape::Matrix { rows, cols } = zg.shape else {
        return None;
    };
    if rows < 2 || cols < 2 {
        return None;
    }
    let latest = group_latest_time(zg, traces, paused)?;
    let zvalues = group_values_at(zg, traces, latest, paused);
    let xv = prepare_axis_grid_values(&binding.x, rows, cols, true, latest, traces, paused);
    let yv = prepare_axis_grid_values(&binding.y, rows, cols, false, latest, traces, paused);

    // CPU tessellation guard. Matrix groups can be much larger than a useful
    // realtime CPU mesh; stride-decimation preserves endpoints and shape.
    let row_ids = decimated_indices(rows, rows.min(256));
    let col_ids = decimated_indices(cols, cols.min(256));
    let out_rows = row_ids.len();
    let out_cols = col_ids.len();
    let mut positions = Vec::with_capacity(out_rows * out_cols);
    let mut color_values = Vec::with_capacity(out_rows * out_cols);
    let mut finite_count = 0usize;
    for &r in &row_ids {
        for &c in &col_ids {
            let z = zvalues.get(r * cols + c).copied().unwrap_or(f64::NAN);
            let x = xv.value(r, c, cols, true);
            let y = yv.value(r, c, cols, false);
            let valid = x.is_finite() && y.is_finite() && z.is_finite();
            if valid {
                finite_count += 1;
                positions.push([x, y, z]);
            } else {
                positions.push([f64::NAN, f64::NAN, f64::NAN]);
            }
            color_values.push(group_surface_color(
                binding, x, y, z, latest, traces, paused,
            ));
        }
    }
    if finite_count == 0 {
        return None;
    }
    Some(SurfaceInstance3D {
        label: xyz_series_label(binding),
        rows: out_rows,
        cols: out_cols,
        geometry: SurfaceGeometry3D::Mesh,
        positions,
        color_values,
    })
}

fn longest_element_points<'a>(
    group: &'a crate::data::vector::VectorGroup,
    traces: &'a TracesCollection,
    paused: bool,
) -> Option<&'a std::collections::VecDeque<[f64; 2]>> {
    group
        .elements
        .iter()
        .filter_map(|name| traces.get_points_ref(name, paused))
        .max_by_key(|pts| pts.len())
        .filter(|pts| !pts.is_empty())
}

/// Time-history surfaces represented directly by vector groups.
///
/// Supported automatic forms are:
/// - `X=index/empty`, `Y=time`, `Z=vector` → rolling waterfall mesh
/// - `X=x-vector`, `Y=y-vector`, `Z=time` → stacked XY snapshot row-lines
pub fn build_vector_time_surface(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
) -> Option<SurfaceInstance3D> {
    if !binding.visible || !binding.look.visible || binding.mode == XyzRowMode::Line {
        return None;
    }

    // Rolling waterfall: element index horizontally, time vertically.
    if matches!(binding.x, Axis3DSource::None | Axis3DSource::Index)
        && matches!(binding.y, Axis3DSource::Time)
    {
        if let Some(zg) = axis_group(&binding.z, traces) {
            if let crate::data::vector::VectorShape::Vector(n) = zg.shape {
                if n >= 2 {
                    let master = longest_element_points(zg, traces, paused)?;
                    let col_ids = decimated_indices(n, n.min(256));
                    let row_ids = decimated_indices(master.len(), master.len().min(160));
                    let rows = row_ids.len();
                    let cols = col_ids.len();
                    if rows >= 2 && cols >= 2 {
                        let mut positions = Vec::with_capacity(rows * cols);
                        let mut color_values = Vec::with_capacity(rows * cols);
                        let mut finite_count = 0usize;
                        for &ri in &row_ids {
                            let time = master.get(ri)?[0];
                            for (out_c, &element_idx) in col_ids.iter().enumerate() {
                                let z = sample_trace_value(
                                    traces,
                                    &zg.elements[element_idx],
                                    time,
                                    paused,
                                )
                                .unwrap_or(f64::NAN);
                                let x = out_c as f64;
                                let y = time;
                                if z.is_finite() {
                                    finite_count += 1;
                                    positions.push([x, y, z]);
                                } else {
                                    positions.push([f64::NAN, f64::NAN, f64::NAN]);
                                }
                                color_values.push(group_surface_color(
                                    binding, x, y, z, time, traces, paused,
                                ));
                            }
                        }
                        if finite_count > 0 {
                            return Some(SurfaceInstance3D {
                                label: xyz_series_label(binding),
                                rows,
                                cols,
                                geometry: SurfaceGeometry3D::Mesh,
                                positions,
                                color_values,
                            });
                        }
                    }
                }
            }
        }
    }

    // Stacked XY snapshots: two equal-length vectors spatially, time on Z.
    if matches!(binding.z, Axis3DSource::Time) {
        let xg = axis_group(&binding.x, traces)?;
        let yg = axis_group(&binding.y, traces)?;
        let n = match (xg.shape, yg.shape) {
            (
                crate::data::vector::VectorShape::Vector(nx),
                crate::data::vector::VectorShape::Vector(ny),
            ) if nx == ny => nx,
            _ => return None,
        };
        if n < 2 {
            return None;
        }
        let master = longest_element_points(xg, traces, paused)
            .or_else(|| longest_element_points(yg, traces, paused))?;
        let col_ids = decimated_indices(n, n.min(256));
        let row_ids = decimated_indices(master.len(), master.len().min(128));
        let rows = row_ids.len();
        let cols = col_ids.len();
        if rows < 2 || cols < 2 {
            return None;
        }
        let mut positions = Vec::with_capacity(rows * cols);
        let mut color_values = Vec::with_capacity(rows * cols);
        let mut finite_count = 0usize;
        for &ri in &row_ids {
            let time = master.get(ri)?[0];
            for &element_idx in &col_ids {
                let x = sample_trace_value(traces, &xg.elements[element_idx], time, paused)
                    .unwrap_or(f64::NAN);
                let y = sample_trace_value(traces, &yg.elements[element_idx], time, paused)
                    .unwrap_or(f64::NAN);
                let z = time;
                if x.is_finite() && y.is_finite() {
                    finite_count += 1;
                    positions.push([x, y, z]);
                } else {
                    positions.push([f64::NAN, f64::NAN, f64::NAN]);
                }
                color_values.push(group_surface_color(
                    binding, x, y, z, time, traces, paused,
                ));
            }
        }
        if finite_count == 0 {
            return None;
        }
        return Some(SurfaceInstance3D {
            label: xyz_series_label(binding),
            rows,
            cols,
            geometry: SurfaceGeometry3D::RowLines,
            positions,
            color_values,
        });
    }
    None
}

/// Build an automatic surface from a shared two-axis math grid.
///
/// Detection is intentionally row-based: the row must place the grid's two
/// independent axes on its X/Y cells and the math trace producing the grid on
/// Z. Thus `X=x`, `Y=y`, `Z=f(x,y)` becomes a static spatial surface, while
/// `X=x`, `Y=t`, `Z=f(x,t)` becomes a rolling surface. No separate surface
/// editor or parametric definition is involved.
pub fn build_math_grid_surface(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
) -> Option<SurfaceInstance3D> {
    if !binding.visible || !binding.look.visible || binding.mode == XyzRowMode::Line {
        return None;
    }
    let Axis3DSource::Trace(math_name) = &binding.z else {
        return None;
    };
    let grid = traces.math_grids.get(math_name)?;
    if !axis_source_matches_global(&binding.x, grid.horizontal_axis, traces)
        || !axis_source_matches_global(&binding.y, grid.vertical_axis, traces)
    {
        return None;
    }

    let rows = grid.height();
    let cols = grid.width();
    if rows < 2 || cols < 2 {
        return None;
    }
    let mut positions = Vec::with_capacity(rows * cols);
    let scalar_color = !matches!(binding.color, Color3DSource::Fixed);
    let mut color_values = if scalar_color {
        Vec::with_capacity(rows * cols)
    } else {
        Vec::new()
    };
    let mut finite_count = 0usize;

    for yi in 0..rows {
        for xi in 0..cols {
            let hv = grid.horizontal.samples[xi];
            let vv = grid.vertical.samples[yi];
            let z = grid.value(xi, yi);
            let discontinuous =
                axis_gap_vertex(&grid.horizontal, xi) || axis_gap_vertex(&grid.vertical, yi);
            let valid = z.is_finite() && !discontinuous;
            let pos = if valid {
                finite_count += 1;
                [hv, vv, z]
            } else {
                [f64::NAN, f64::NAN, f64::NAN]
            };
            positions.push(pos);

            if scalar_color {
                let time = match (grid.horizontal_axis, grid.vertical_axis) {
                    (crate::data::axis1d::GlobalAxis::T, _) => hv,
                    (_, crate::data::axis1d::GlobalAxis::T) => vv,
                    _ => grid.evaluation_time,
                };
                let c = match &binding.color {
                    Color3DSource::Fixed => unreachable!(),
                    Color3DSource::Z => z,
                    Color3DSource::Time => time,
                    Color3DSource::Constant(v) => *v,
                    Color3DSource::Trace(name) => {
                        let ctx = SpatialEvalContext {
                            u: 0.0,
                            v: 0.0,
                            t: time,
                            x: hv,
                            y: vv,
                            z,
                            traces,
                            paused,
                        };
                        ctx.sample_trace_at(name, time).unwrap_or(f64::NAN)
                    }
                    Color3DSource::Expression(expr) => parse(expr).ok().map_or(f64::NAN, |ast| {
                        let mut ctx = SpatialEvalContext {
                            u: 0.0,
                            v: 0.0,
                            t: time,
                            x: hv,
                            y: vv,
                            z,
                            traces,
                            paused,
                        };
                        eval_spatial(&ast, &mut ctx)
                    }),
                };
                color_values.push(c);
            }
        }
    }

    if finite_count == 0 {
        return None;
    }
    Some(SurfaceInstance3D {
        label: xyz_series_label(binding),
        rows,
        cols,
        geometry: SurfaceGeometry3D::Mesh,
        positions,
        color_values,
    })
}

/// Evaluation context for multidimensional spatial expressions.
pub struct SpatialEvalContext<'a> {
    pub u: f64,
    pub v: f64,
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub traces: &'a TracesCollection,
    pub paused: bool,
}

impl SpatialEvalContext<'_> {
    /// Last-sample-hold lookup at an arbitrary timestamp. Used both for
    /// ordinary `{trace}` references (at `t`) and `at({trace}, time_expr)`.
    pub fn sample_trace_at(&self, name: &TraceRef, time: f64) -> Option<f64> {
        let pts = self.traces.get_points_ref(name, self.paused)?;
        if pts.is_empty() || !time.is_finite() {
            return None;
        }
        let offset = self.traces.get_trace(name).map_or(0.0, |tr| tr.offset);

        // Custom binary search over VecDeque (random access is O(1)).
        let mut lo = 0usize;
        let mut hi = pts.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if pts.get(mid)?[0] <= time {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == 0 {
            None
        } else {
            pts.get(lo - 1).map(|p| p[1] + offset)
        }
    }
}

/// Evaluate an expression in the multidimensional spatial context.
///
/// This intentionally reuses the existing formula AST and scalar function
/// semantics. `at({trace}, time_expr)` is intercepted before ordinary function
/// evaluation. Stateful history functions are treated like their stateless
/// min/max counterparts here; persistent surface-history accumulation is not
/// meaningful for a mesh that is re-evaluated on a changing time grid.
pub fn eval_spatial(expr: &Expr, ctx: &mut SpatialEvalContext<'_>) -> f64 {
    match expr {
        Expr::Num(v) => *v,
        Expr::Time => ctx.t,
        Expr::Const(_, v) => *v,
        Expr::Spatial(var) => match var {
            SpatialVar::U => ctx.u,
            SpatialVar::V => ctx.v,
            SpatialVar::X => ctx.x,
            SpatialVar::Y => ctx.y,
            SpatialVar::Z => ctx.z,
        },
        Expr::Trace(name) => ctx.sample_trace_at(name, ctx.t).unwrap_or(f64::NAN),
        Expr::Neg(inner) => -eval_spatial(inner, ctx),
        Expr::Group(inner) => eval_spatial(inner, ctx),
        Expr::Bin(op, l, r) => {
            let a = eval_spatial(l, ctx);
            let b = eval_spatial(r, ctx);
            match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => a / b,
                BinOp::Pow => a.powf(b),
            }
        }
        Expr::Call(f, args) => {
            if *f == Func::At && args.len() == 2 {
                let Expr::Trace(name) = &args[0] else {
                    return f64::NAN;
                };
                let time = eval_spatial(&args[1], ctx);
                return ctx.sample_trace_at(name, time).unwrap_or(f64::NAN);
            }
            if *f == Func::AtElem && args.len() == 3 {
                let Expr::Trace(base) = &args[0] else {
                    return f64::NAN;
                };
                let index = eval_spatial(&args[1], ctx);
                let time = eval_spatial(&args[2], ctx);
                if !index.is_finite() || index < 0.0 {
                    return f64::NAN;
                }
                let Some(group) = ctx.traces.vectors.group(base) else {
                    return f64::NAN;
                };
                let Some(name) = group.elements.get(index.round() as usize) else {
                    return f64::NAN;
                };
                return ctx.sample_trace_at(name, time).unwrap_or(f64::NAN);
            }
            let vals: Vec<f64> = args.iter().map(|a| eval_spatial(a, ctx)).collect();
            f.eval(&vals)
        }
    }
}

fn parse_non_empty(src: &str, field: &str) -> Result<Expr, String> {
    let src = if src.trim().is_empty() {
        "0"
    } else {
        src.trim()
    };
    parse(src).map_err(|e| format!("{field}: {e}"))
}

/// Collect actual data dependencies of a spatial expression. In particular,
/// `at_elem({vector}, …)` depends on the vector group's element traces rather
/// than on the (usually nonexistent) base trace itself.
pub fn spatial_dependency_traces(expr: &Expr, traces: &TracesCollection, out: &mut Vec<TraceRef>) {
    match expr {
        Expr::Trace(name) => out.push(name.clone()),
        Expr::Num(_) | Expr::Time | Expr::Const(..) | Expr::Spatial(_) => {}
        Expr::Neg(inner) | Expr::Group(inner) => spatial_dependency_traces(inner, traces, out),
        Expr::Bin(_, l, r) => {
            spatial_dependency_traces(l, traces, out);
            spatial_dependency_traces(r, traces, out);
        }
        Expr::Call(f, args) => {
            if *f == Func::At && args.len() == 2 {
                if let Expr::Trace(name) = &args[0] {
                    out.push(name.clone());
                }
                spatial_dependency_traces(&args[1], traces, out);
                return;
            }
            if *f == Func::AtElem && args.len() == 3 {
                if let Expr::Trace(base) = &args[0] {
                    if let Some(group) = traces.vectors.group(base) {
                        out.extend(group.elements.iter().cloned());
                    } else {
                        out.push(base.clone());
                    }
                }
                spatial_dependency_traces(&args[1], traces, out);
                spatial_dependency_traces(&args[2], traces, out);
                return;
            }
            for arg in args {
                spatial_dependency_traces(arg, traces, out);
            }
        }
    }
}

fn latest_time_for_exprs(exprs: &[&Expr], traces: &TracesCollection, paused: bool) -> Option<f64> {
    let mut latest = None;
    for expr in exprs {
        let mut deps = Vec::new();
        spatial_dependency_traces(expr, traces, &mut deps);
        deps.sort();
        deps.dedup();
        for name in deps {
            if let Some(pts) = traces.get_points_ref(&name, paused) {
                if let Some(p) = pts.back() {
                    latest = Some(latest.map_or(p[0], |v: f64| v.max(p[0])));
                }
            }
        }
    }
    latest
}

/// Evaluate one dense math surface.
pub fn evaluate_surface(
    def: &Surface3DDef,
    traces: &TracesCollection,
    paused: bool,
) -> Result<Option<SurfaceInstance3D>, String> {
    if !def.visible || def.rows < 2 || def.cols < 2 {
        return Ok(None);
    }
    // Moderate-resolution guard: this is a CPU renderer input, not an offline
    // mesh generator. Applications can still set higher values explicitly by
    // constructing/evaluating a custom def; scope UI clamps to this range.
    let rows = def.rows.min(256);
    let cols = def.cols.min(256);

    let x_ast = parse_non_empty(&def.x_expr, "x expression")?;
    let y_ast = parse_non_empty(&def.y_expr, "y expression")?;
    let z_ast = parse_non_empty(&def.z_expr, "z expression")?;
    let color_ast = if def.color_expr.trim().is_empty() {
        None
    } else {
        Some(parse_non_empty(&def.color_expr, "color expression")?)
    };

    let exprs: Vec<&Expr> = [&x_ast, &y_ast, &z_ast]
        .into_iter()
        .chain(color_ast.iter())
        .collect();
    let latest = latest_time_for_exprs(&exprs, traces, paused).unwrap_or(0.0);

    let len = rows * cols;
    let mut positions = Vec::with_capacity(len);
    let mut color_values = Vec::with_capacity(len);

    for row in 0..rows {
        let fv = if rows == 1 {
            0.0
        } else {
            row as f64 / (rows - 1) as f64
        };
        let v = def.v_range.0 + (def.v_range.1 - def.v_range.0) * fv;
        let t = match def.time_mode {
            SurfaceTimeMode3D::Static => latest,
            SurfaceTimeMode3D::Rolling => latest - def.time_window.max(0.0) * (1.0 - fv),
            SurfaceTimeMode3D::Snapshots => {
                latest - def.time_window.max(0.0) * (rows.saturating_sub(1 + row) as f64)
            }
        };
        for col in 0..cols {
            let fu = if cols == 1 {
                0.0
            } else {
                col as f64 / (cols - 1) as f64
            };
            let u = def.u_range.0 + (def.u_range.1 - def.u_range.0) * fu;
            let mut ctx = SpatialEvalContext {
                u,
                v,
                t,
                x: 0.0,
                y: 0.0,
                z: 0.0,
                traces,
                paused,
            };
            ctx.x = eval_spatial(&x_ast, &mut ctx);
            ctx.y = eval_spatial(&y_ast, &mut ctx);
            ctx.z = eval_spatial(&z_ast, &mut ctx);
            let c = color_ast
                .as_ref()
                .map_or(ctx.z, |ast| eval_spatial(ast, &mut ctx));
            positions.push([ctx.x, ctx.y, ctx.z]);
            color_values.push(c);
        }
    }

    Ok(Some(SurfaceInstance3D {
        label: def.name.clone(),
        rows,
        cols,
        geometry: def.geometry,
        positions,
        color_values,
    }))
}

#[inline]
fn extend_bounds(bounds: &mut Option<([f64; 3], [f64; 3])>, p: [f64; 3]) {
    if !p.iter().all(|v| v.is_finite()) {
        return;
    }
    match bounds {
        None => *bounds = Some((p, p)),
        Some((min, max)) => {
            for i in 0..3 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
    }
}

#[inline]
fn extend_color_bounds(bounds: &mut Option<(f64, f64)>, v: f64) {
    if !v.is_finite() {
        return;
    }
    match bounds {
        None => *bounds = Some((v, v)),
        Some((min, max)) => {
            *min = min.min(v);
            *max = max.max(v);
        }
    }
}

/// Build all line and surface instances in one pass and compute scene bounds.
pub fn build_scene(
    bindings: &[XyzSeriesBinding],
    surface_defs: &[Surface3DDef],
    traces: &TracesCollection,
    paused: bool,
) -> Scene3D {
    let mut scene = Scene3D::default();
    for binding in bindings {
        if let Some(line) = build_vector_group_line(binding, traces, paused) {
            for &p in &line.positions {
                extend_bounds(&mut scene.bounds, p);
            }
            for &c in &line.color_values {
                extend_color_bounds(&mut scene.color_bounds, c);
            }
            scene.lines.push(line);
            continue;
        }
        if let Some(surface) = build_matrix_group_surface(binding, traces, paused)
            .or_else(|| build_vector_time_surface(binding, traces, paused))
        {
            for &p in &surface.positions {
                extend_bounds(&mut scene.bounds, p);
            }
            for &c in &surface.color_values {
                extend_color_bounds(&mut scene.color_bounds, c);
            }
            scene.surfaces.push(surface);
            continue;
        }
        if let Some(surface) = build_math_grid_surface(binding, traces, paused) {
            for &p in &surface.positions {
                extend_bounds(&mut scene.bounds, p);
            }
            for &c in &surface.color_values {
                extend_color_bounds(&mut scene.color_bounds, c);
            }
            scene.surfaces.push(surface);
            continue;
        }
        if binding.mode == XyzRowMode::Surface {
            // A forced surface row has no line fallback; an incompatible
            // surface input should be visibly empty rather than silently
            // changing geometry type.
            continue;
        }
        if let Some(line) = build_line_instance(binding, traces, paused) {
            for &p in &line.positions {
                extend_bounds(&mut scene.bounds, p);
            }
            for &c in &line.color_values {
                extend_color_bounds(&mut scene.color_bounds, c);
            }
            scene.lines.push(line);
        }
    }
    scene.latest_time = traces
        .traces_iter()
        .filter_map(|(_, tr)| {
            let pts = if paused {
                tr.snap.as_ref().unwrap_or(&tr.live)
            } else {
                &tr.live
            };
            pts.back().map(|p| p[0])
        })
        .reduce(f64::max);
    for def in surface_defs {
        match evaluate_surface(def, traces, paused) {
            Ok(Some(surface)) => {
                for &p in &surface.positions {
                    extend_bounds(&mut scene.bounds, p);
                }
                for &c in &surface.color_values {
                    extend_color_bounds(&mut scene.color_bounds, c);
                }
                scene.surfaces.push(surface);
            }
            Ok(None) => {}
            Err(err) => {
                scene.surface_errors.push((def.name.clone(), err));
            }
        }
    }
    scene
}

/// Map a normalized scalar in `[0,1]` to an egui color.
pub fn sample_colormap(map: ColorMap3D, x: f32) -> eframe::egui::Color32 {
    let x = x.clamp(0.0, 1.0);
    fn lerp(a: f32, b: f32, t: f32) -> f32 {
        a + (b - a) * t
    }
    fn stops(x: f32, stops: &[(f32, [f32; 3])]) -> [f32; 3] {
        for w in stops.windows(2) {
            let (x0, c0) = w[0];
            let (x1, c1) = w[1];
            if x <= x1 {
                let t = if x1 > x0 { (x - x0) / (x1 - x0) } else { 0.0 };
                return [
                    lerp(c0[0], c1[0], t),
                    lerp(c0[1], c1[1], t),
                    lerp(c0[2], c1[2], t),
                ];
            }
        }
        stops.last().map(|(_, c)| *c).unwrap_or([1.0, 1.0, 1.0])
    }
    let rgb = match map {
        // Compact piecewise approximations, adequate for live visualization.
        ColorMap3D::Viridis => stops(
            x,
            &[
                (0.0, [0.267, 0.005, 0.329]),
                (0.25, [0.230, 0.322, 0.545]),
                (0.5, [0.128, 0.567, 0.551]),
                (0.75, [0.369, 0.789, 0.383]),
                (1.0, [0.993, 0.906, 0.144]),
            ],
        ),
        ColorMap3D::Turbo => stops(
            x,
            &[
                (0.0, [0.190, 0.072, 0.232]),
                (0.25, [0.160, 0.471, 0.973]),
                (0.5, [0.455, 0.996, 0.382]),
                (0.75, [0.986, 0.652, 0.104]),
                (1.0, [0.480, 0.016, 0.010]),
            ],
        ),
        ColorMap3D::Grayscale => [x, x, x],
    };
    eframe::egui::Color32::from_rgb(
        (rgb[0] * 255.0).round() as u8,
        (rgb[1] * 255.0).round() as u8,
        (rgb[2] * 255.0).round() as u8,
    )
}

/// Normalize a scalar according to the color-axis settings.
pub fn normalize_color_value(mut v: f64, settings: &ColorAxisSettings) -> Option<f32> {
    if !v.is_finite() {
        return None;
    }
    let (mut lo, mut hi) = settings.bounds;
    if settings.log_scale {
        if v <= 0.0 || lo <= 0.0 || hi <= 0.0 {
            return None;
        }
        v = v.log10();
        lo = lo.log10();
        hi = hi.log10();
    }
    if !lo.is_finite() || !hi.is_finite() || hi <= lo {
        return None;
    }
    Some(((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::traces::TracesCollection;

    fn add_trace(traces: &mut TracesCollection, name: &str, pts: &[[f64; 2]]) {
        let tref = TraceRef::new(name);
        traces.get_trace_or_new(&tref);
        if let Some(tr) = traces.get_trace_mut(&tref) {
            for p in pts {
                tr.live_push(*p);
            }
        }
    }

    #[test]
    fn spatial_expression_supports_variables_and_at() {
        let mut traces = TracesCollection::default();
        add_trace(&mut traces, "a", &[[0.0, 1.0], [1.0, 3.0], [2.0, 7.0]]);
        let ast = parse("x + y + z + u + v + at({a}, t - 1.0)").unwrap();
        let mut ctx = SpatialEvalContext {
            u: 2.0,
            v: 3.0,
            t: 2.0,
            x: 4.0,
            y: 5.0,
            z: 6.0,
            traces: &traces,
            paused: false,
        };
        assert_eq!(eval_spatial(&ast, &mut ctx), 23.0);
    }

    #[test]
    fn line_builder_stride_decimates_and_preserves_endpoints() {
        let mut traces = TracesCollection::default();
        let pts: Vec<[f64; 2]> = (0..1000).map(|i| [i as f64 * 0.001, i as f64]).collect();
        add_trace(&mut traces, "x", &pts);
        let mut binding = XyzSeriesBinding {
            x: Axis3DSource::Index,
            y: Axis3DSource::Trace(TraceRef::new("x")),
            z: Axis3DSource::Time,
            color: Color3DSource::Z,
            max_render_points: 100,
            ..Default::default()
        };
        binding.look.visible = true;
        let line = build_line_instance(&binding, &traces, false).unwrap();
        assert!(line.positions.len() <= 102);
        assert_eq!(line.positions.first().unwrap()[0], 0.0);
        assert_eq!(line.positions.last().unwrap()[0], 999.0);
        assert_eq!(line.color_values.len(), line.positions.len());
    }

    #[test]
    fn rolling_surface_evaluates_dense_grid() {
        let mut traces = TracesCollection::default();
        let pts: Vec<[f64; 2]> = (0..20).map(|i| [i as f64, (i as f64).sin()]).collect();
        add_trace(&mut traces, "sig", &pts);
        let def = Surface3DDef {
            x_expr: "u".into(),
            y_expr: "t".into(),
            z_expr: "at({sig}, t)".into(),
            rows: 5,
            cols: 7,
            time_mode: SurfaceTimeMode3D::Rolling,
            time_window: 4.0,
            ..Default::default()
        };
        let surface = evaluate_surface(&def, &traces, false).unwrap().unwrap();
        assert_eq!(surface.positions.len(), 35);
        assert_eq!(surface.color_values.len(), 35);
        assert!(surface
            .positions
            .iter()
            .any(|p| p.iter().all(|v| v.is_finite())));
    }

    #[test]
    fn build_scene_handles_fifty_1khz_series_after_ten_chunks() {
        // Simulate 50 XYZ series (150 input traces), each having received ten
        // 100-point chunks at 1 kHz. The assert is functional rather than a
        // wall-clock benchmark so CI remains deterministic; scene construction
        // is nevertheless the exact hot path used by live rendering.
        let mut traces = TracesCollection::default();
        let mut bindings = Vec::new();
        for series in 0..50 {
            for axis in ["x", "y", "z"] {
                let name = format!("s{series}-{axis}");
                let pts: Vec<[f64; 2]> = (0..1_000)
                    .map(|i| {
                        let t = i as f64 * 0.001;
                        let v = match axis {
                            "x" => series as f64 + t,
                            "y" => (t * 20.0).sin(),
                            _ => (t * 20.0).cos(),
                        };
                        [t, v]
                    })
                    .collect();
                add_trace(&mut traces, &name, &pts);
            }
            bindings.push(XyzSeriesBinding {
                x: Axis3DSource::Trace(TraceRef::new(format!("s{series}-x"))),
                y: Axis3DSource::Trace(TraceRef::new(format!("s{series}-y"))),
                z: Axis3DSource::Trace(TraceRef::new(format!("s{series}-z"))),
                color: Color3DSource::Z,
                max_render_points: 2_000,
                ..Default::default()
            });
        }
        let start = std::time::Instant::now();
        let scene = build_scene(&bindings, &[], &traces, false);
        let elapsed = start.elapsed();
        assert_eq!(scene.lines.len(), 50);
        assert!(scene.lines.iter().all(|l| l.positions.len() == 1_000));
        assert!(scene.bounds.is_some());
        assert!(scene.color_bounds.is_some());
        // Very generous regression guard even for unoptimized CI test builds:
        // 150k streamed input samples should never take seconds to join. The
        // intended release-mode budget is orders of magnitude lower.
        assert!(
            elapsed.as_secs_f64() < 2.0,
            "50×3×1000 scene build too slow: {elapsed:?}"
        );
    }

    #[test]
    fn xy_time_constructor_uses_time_as_z_and_color() {
        let mut traces = TracesCollection::default();
        add_trace(&mut traces, "x", &[[1.0, 2.0], [2.0, 4.0]]);
        add_trace(&mut traces, "y", &[[1.0, 3.0], [2.0, 5.0]]);
        let binding = XyzSeriesBinding::xy_time("x", "y");
        let line = build_line_instance(&binding, &traces, false).unwrap();
        assert_eq!(line.positions[0], [2.0, 3.0, 1.0]);
        assert_eq!(line.positions[1], [4.0, 5.0, 2.0]);
        assert_eq!(line.color_values, vec![1.0, 2.0]);
    }

    #[test]
    fn xy_time_positions_preserve_epoch_timestamp_precision() {
        let mut traces = TracesCollection::default();
        let base = 1_700_000_000.0;
        add_trace(
            &mut traces,
            "x",
            &[[base + 0.001, 2.0], [base + 0.002, 4.0]],
        );
        add_trace(
            &mut traces,
            "y",
            &[[base + 0.001, 3.0], [base + 0.002, 5.0]],
        );
        let binding = XyzSeriesBinding::xy_time("x", "y");
        let line = build_line_instance(&binding, &traces, false).unwrap();
        assert_eq!(line.positions[0][2], base + 0.001);
        assert_eq!(line.positions[1][2], base + 0.002);
        assert_eq!(line.color_values[0], base + 0.001);
        assert_eq!(line.color_values[1], base + 0.002);
    }

    #[test]
    fn rolling_vector_waterfall_uses_at_elem() {
        let mut traces = TracesCollection::default();
        traces
            .vectors
            .declare("sig", crate::data::vector::VectorShape::Vector(4));
        for element in 0..4 {
            let pts: Vec<[f64; 2]> = (15..20)
                .map(|t| [t as f64, element as f64 + t as f64 * 0.1])
                .collect();
            add_trace(&mut traces, &format!("sig[{element}]"), &pts);
        }
        let def = Surface3DDef::rolling_vector_waterfall("sig", 4, 4.0);
        let surface = evaluate_surface(&def, &traces, false).unwrap().unwrap();
        assert_eq!(surface.rows, 65);
        assert_eq!(surface.cols, 4);
        // Last row is latest time and therefore fully populated.
        let base = (surface.rows - 1) * surface.cols;
        assert!(surface.positions[base..]
            .iter()
            .all(|p| p.iter().all(|v| v.is_finite())));
        assert_eq!(surface.positions[base + 3][0], 3.0);
    }

    #[test]
    fn stacked_vector_xy_snapshots_are_row_lines() {
        let mut traces = TracesCollection::default();
        traces
            .vectors
            .declare("xs", crate::data::vector::VectorShape::Vector(3));
        traces
            .vectors
            .declare("ys", crate::data::vector::VectorShape::Vector(3));
        for element in 0..3 {
            let xs: Vec<[f64; 2]> = (0..11).map(|t| [t as f64, element as f64]).collect();
            let ys: Vec<[f64; 2]> = (0..11).map(|t| [t as f64, (element + t) as f64]).collect();
            add_trace(&mut traces, &format!("xs[{element}]"), &xs);
            add_trace(&mut traces, &format!("ys[{element}]"), &ys);
        }
        let def = Surface3DDef::stacked_vector_xy_snapshots("xs", "ys", 3, 3, 2.0);
        let surface = evaluate_surface(&def, &traces, false).unwrap().unwrap();
        assert_eq!(surface.geometry, SurfaceGeometry3D::RowLines);
        assert_eq!(surface.positions.len(), 9);
        // Snapshot times are latest=10, then 8, then 6; rows are oldest→latest.
        assert_eq!(surface.positions[0][2], 6.0);
        assert_eq!(surface.positions[3][2], 8.0);
        assert_eq!(surface.positions[6][2], 10.0);
    }

    #[test]
    fn xyz_vector_groups_form_current_time_polyline() {
        let mut traces = TracesCollection::default();
        for base in ["xv", "yv", "zv"] {
            traces
                .vectors
                .declare(base, crate::data::vector::VectorShape::Vector(3));
        }
        for i in 0..3 {
            add_trace(&mut traces, &format!("xv[{i}]"), &[[0.0, i as f64], [1.0, i as f64 + 1.0]]);
            add_trace(&mut traces, &format!("yv[{i}]"), &[[0.0, 0.0], [1.0, i as f64]]);
            add_trace(&mut traces, &format!("zv[{i}]"), &[[0.0, 0.0], [1.0, 2.0 * i as f64]]);
        }
        let binding = XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef::new("xv")),
            y: Axis3DSource::Trace(TraceRef::new("yv")),
            z: Axis3DSource::Trace(TraceRef::new("zv")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &[], &traces, false);
        assert_eq!(scene.lines.len(), 1);
        assert!(scene.surfaces.is_empty());
        assert_eq!(scene.lines[0].positions.len(), 3);
        assert_eq!(scene.lines[0].positions[1], [2.0, 1.0, 2.0]);
    }

    #[test]
    fn matrix_z_group_with_empty_xy_becomes_indexed_heightfield() {
        let mut traces = TracesCollection::default();
        traces
            .vectors
            .declare("hm", crate::data::vector::VectorShape::Matrix { rows: 2, cols: 2 });
        for (r, c, v) in [(0, 0, 1.0), (0, 1, 2.0), (1, 0, 3.0), (1, 1, 4.0)] {
            add_trace(&mut traces, &format!("hm[{r},{c}]"), &[[0.0, v], [1.0, v + 10.0]]);
        }
        let binding = XyzSeriesBinding {
            z: Axis3DSource::Trace(TraceRef::new("hm")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &[], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!((surface.rows, surface.cols), (2, 2));
        assert_eq!(surface.positions[0], [0.0, 0.0, 11.0]);
        assert_eq!(surface.positions[3], [1.0, 1.0, 14.0]);
    }

    #[test]
    fn vector_z_with_index_and_time_becomes_rolling_waterfall() {
        let mut traces = TracesCollection::default();
        traces
            .vectors
            .declare("sig", crate::data::vector::VectorShape::Vector(3));
        for element in 0..3 {
            let pts: Vec<[f64; 2]> = (0..5)
                .map(|t| [t as f64, element as f64 + t as f64 * 0.1])
                .collect();
            add_trace(&mut traces, &format!("sig[{element}]"), &pts);
        }
        let binding = XyzSeriesBinding {
            x: Axis3DSource::Index,
            y: Axis3DSource::Time,
            z: Axis3DSource::Trace(TraceRef::new("sig")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &[], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!(surface.geometry, SurfaceGeometry3D::Mesh);
        assert_eq!((surface.rows, surface.cols), (5, 3));
        assert_eq!(surface.positions[0], [0.0, 0.0, 0.0]);
        assert_eq!(surface.positions[14], [2.0, 4.0, 2.4]);
    }

    #[test]
    fn xy_vectors_with_time_axis_become_snapshot_row_lines() {
        let mut traces = TracesCollection::default();
        traces
            .vectors
            .declare("xs", crate::data::vector::VectorShape::Vector(2));
        traces
            .vectors
            .declare("ys", crate::data::vector::VectorShape::Vector(2));
        for element in 0..2 {
            let xs: Vec<[f64; 2]> = (0..4).map(|t| [t as f64, element as f64]).collect();
            let ys: Vec<[f64; 2]> = (0..4)
                .map(|t| [t as f64, element as f64 + t as f64])
                .collect();
            add_trace(&mut traces, &format!("xs[{element}]"), &xs);
            add_trace(&mut traces, &format!("ys[{element}]"), &ys);
        }
        let binding = XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef::new("xs")),
            y: Axis3DSource::Trace(TraceRef::new("ys")),
            z: Axis3DSource::Time,
            ..Default::default()
        };
        let scene = build_scene(&[binding], &[], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!(surface.geometry, SurfaceGeometry3D::RowLines);
        assert_eq!((surface.rows, surface.cols), (4, 2));
        assert_eq!(surface.positions[0][2], 0.0);
        assert_eq!(surface.positions[2][2], 1.0);
    }

}
