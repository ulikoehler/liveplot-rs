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
    /// Per-point data timestamps used by scoped history fading. Empty means
    /// the geometry is static/current-time and does not fade.
    pub time_values: Vec<f64>,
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
    /// `rows * cols` data timestamps used by scoped history fading. Empty
    /// means static/current-time geometry.
    pub time_values: Vec<f64>,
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
        // In scalar streaming rows an unbound spatial cell falls back to a zero coordinate.
        // Independent-axis math surfaces are constructed before this fallback;
        // without it, a row containing only one ordinary scalar trace would
        // silently produce no geometry at all.
        Axis3DSource::None => 0.0,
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

/// Indices of samples inside an optional lower time bound, then decimated.
fn decimated_time_filtered_indices(
    points: &std::collections::VecDeque<[f64; 2]>,
    max_points: usize,
    time_min: Option<f64>,
) -> Vec<usize> {
    let eligible: Vec<usize> = (0..points.len())
        .filter(|&idx| time_min.is_none_or(|min| points.get(idx).is_some_and(|p| p[0] >= min)))
        .collect();
    if eligible.len() <= max_points {
        return eligible;
    }
    let max_points = max_points.max(2);
    let stride = (eligible.len() - 1) / (max_points - 1);
    let mut out: Vec<usize> = eligible.iter().copied().step_by(stride).collect();
    if out.last().copied() != eligible.last().copied() {
        if let Some(&last) = eligible.last() {
            out.push(last);
        }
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

fn source_global_axis(
    src: &Axis3DSource,
    traces: &TracesCollection,
) -> Option<crate::data::axis1d::GlobalAxis> {
    use crate::data::axis1d::GlobalAxis;
    match src {
        Axis3DSource::Trace(name) => traces
            .global_axis_names
            .iter()
            .find_map(|(axis, axis_name)| (axis_name == name).then_some(*axis)),
        Axis3DSource::Time if traces.global_axes.contains_key(&GlobalAxis::T) => {
            Some(GlobalAxis::T)
        }
        _ => None,
    }
}

fn global_axis_ordinal(axis: crate::data::axis1d::GlobalAxis) -> usize {
    use crate::data::axis1d::GlobalAxis;
    match axis {
        GlobalAxis::X => 0,
        GlobalAxis::Y => 1,
        GlobalAxis::Z => 2,
        GlobalAxis::T => 3,
    }
}

/// Build one streamed XYZ line. Returns `None` when no finite points exist.
pub fn build_line_instance(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
) -> Option<LineInstance3D> {
    build_line_instance_with_time_filter(binding, traces, paused, None)
}

fn build_line_instance_with_time_filter(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
    time_min: Option<f64>,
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

    let indices = decimated_time_filtered_indices(master, binding.max_render_points, time_min);
    if indices.is_empty() {
        return None;
    }
    let mut positions: Vec<[f64; 3]> = Vec::with_capacity(indices.len());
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
    let mut time_values = Vec::with_capacity(indices.len());

    let gap_axes = [
        source_global_axis(&binding.x, traces),
        source_global_axis(&binding.y, traces),
        source_global_axis(&binding.z, traces),
    ];
    let mut previous_axis_intervals = [None::<usize>; 4];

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

        let mut current_axis_intervals = [None::<usize>; 4];
        for (axis_idx, coordinate) in [x, y, z].into_iter().enumerate() {
            let Some(axis) = gap_axes[axis_idx] else {
                continue;
            };
            let Some(axis1d) = traces.global_axes.get(&axis) else {
                continue;
            };
            if let Some(sample_idx) = axis1d.sample_index_of_value(coordinate) {
                current_axis_intervals[global_axis_ordinal(axis)] =
                    axis1d.interval_of_sample(sample_idx);
            }
        }
        let crosses_axis_gap = current_axis_intervals
            .iter()
            .zip(previous_axis_intervals.iter())
            .any(|(current, previous)| {
                current.is_some() && previous.is_some() && current != previous
            });
        if crosses_axis_gap
            && positions
                .last()
                .is_some_and(|p| p.iter().all(|v| v.is_finite()))
        {
            // Insert an explicit non-finite sentinel. The CPU renderer already
            // treats non-finite vertices as polyline breaks; without this the
            // endpoints of disjoint global-axis intervals would be connected
            // across the intentionally unsampled hole.
            positions.push([f64::NAN, f64::NAN, f64::NAN]);
            if has_scalar_color {
                color_values.push(f64::NAN);
            }
            time_values.push(f64::NAN);
        }
        for (previous, current) in previous_axis_intervals
            .iter_mut()
            .zip(current_axis_intervals.iter())
        {
            if current.is_some() {
                *previous = *current;
            }
        }

        positions.push([x, y, z]);
        if has_scalar_color {
            color_values.push(c);
        }
        time_values.push(t);
    }

    if positions.is_empty() {
        return None;
    }
    let label = xyz_series_label(binding);
    Some(LineInstance3D {
        label,
        positions,
        color_values,
        time_values,
        look: binding.look.clone(),
    })
}

/// Build a line from a math trace that depends on exactly one independent
/// spatial axis. Axis-dependent math is sampled as `[axis_coordinate, value]`
/// rather than as a normal timestamped stream, so it cannot be joined with
/// ordinary time-series channels through the scalar line path.
///
/// The math value occupies the XYZ cell it was dropped into; the independent
/// coordinate occupies the matching default axis cell. Other unbound spatial
/// cells use zero rather than silently turning the curve into an extruded
/// surface.
pub fn build_axis_math_line(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
) -> Option<LineInstance3D> {
    if !binding.visible || !binding.look.visible || binding.mode == XyzRowMode::Surface {
        return None;
    }
    use crate::data::axis1d::GlobalAxis;
    let axis_cells = [&binding.x, &binding.y, &binding.z];
    let mut math: Option<(usize, &TraceRef, crate::data::math::AxisDependency)> = None;
    for (cell, source) in axis_cells.iter().enumerate() {
        let Axis3DSource::Trace(name) = source else {
            continue;
        };
        let Some(dep) = traces.axis_dependencies.get(name).copied() else {
            continue;
        };
        let spatial_count = dep.x as usize + dep.y as usize + dep.z as usize;
        if spatial_count == 1 && !dep.t && !dep.time_variable {
            if math.is_some() {
                return None;
            }
            math = Some((cell, name, dep));
        }
    }
    let (math_cell, math_name, dep) = math?;
    let independent_axis = if dep.x {
        GlobalAxis::X
    } else if dep.y {
        GlobalAxis::Y
    } else {
        GlobalAxis::Z
    };
    let independent_cell = match independent_axis {
        GlobalAxis::X => 0,
        GlobalAxis::Y => 1,
        GlobalAxis::Z => 2,
        GlobalAxis::T => return None,
    };
    if !axis_cell_matches_global(
        axis_cells[independent_cell],
        independent_axis,
        independent_axis,
        traces,
    ) {
        return None;
    }
    let pts = traces.get_points_ref(math_name, paused)?;
    if pts.len() < 2 {
        return None;
    }
    let math_offset = traces.get_trace(math_name).map_or(0.0, |tr| tr.offset);
    let latest_time = traces
        .traces_iter()
        .filter(|(name, _)| !traces.axis_trace_names.contains(*name))
        .filter_map(|(_, tr)| {
            let pts = if paused {
                tr.snap.as_ref().unwrap_or(&tr.live)
            } else {
                &tr.live
            };
            pts.back().map(|p| p[0])
        })
        .reduce(f64::max)
        .unwrap_or_else(|| pts.back().map(|p| p[0]).unwrap_or(0.0));
    let scalar_color = !matches!(binding.color, Color3DSource::Fixed);
    let axis1d = traces.global_axes.get(&independent_axis);
    let mut positions: Vec<[f64; 3]> = Vec::with_capacity(pts.len());
    let mut color_values = if scalar_color {
        Vec::with_capacity(pts.len())
    } else {
        Vec::new()
    };
    let mut previous_interval = None::<usize>;

    for (sample_idx, p) in pts.iter().enumerate() {
        let independent = p[0];
        let value = p[1] + math_offset;
        if !(independent.is_finite() && value.is_finite()) {
            continue;
        }
        if let Some(axis) = axis1d {
            if let Some(axis_sample) = axis.sample_index_of_value(independent) {
                let interval = axis.interval_of_sample(axis_sample);
                if previous_interval.is_some_and(|previous| Some(previous) != interval)
                    && positions
                        .last()
                        .is_some_and(|pos| pos.iter().all(|v| v.is_finite()))
                {
                    positions.push([f64::NAN, f64::NAN, f64::NAN]);
                    if scalar_color {
                        color_values.push(f64::NAN);
                    }
                }
                if interval.is_some() {
                    previous_interval = interval;
                }
            }
        }

        let mut position = [0.0, 0.0, 0.0];
        position[independent_cell] = independent;
        position[math_cell] = value;
        for cell in 0..3 {
            if cell == independent_cell || cell == math_cell {
                continue;
            }
            position[cell] = match axis_cells[cell] {
                Axis3DSource::None => 0.0,
                Axis3DSource::Time => latest_time,
                Axis3DSource::Index => sample_idx as f64,
                Axis3DSource::Constant(v) => *v,
                Axis3DSource::Trace(name) => {
                    sample_trace_value(traces, name, latest_time, paused).unwrap_or(f64::NAN)
                }
            };
        }
        if !position.iter().all(|v| v.is_finite()) {
            continue;
        }
        positions.push(position);
        if scalar_color {
            let c = match &binding.color {
                Color3DSource::Fixed => unreachable!(),
                Color3DSource::Z => position[2],
                Color3DSource::Time => latest_time,
                Color3DSource::Constant(v) => *v,
                Color3DSource::Trace(name) => {
                    sample_trace_value(traces, name, latest_time, paused).unwrap_or(f64::NAN)
                }
                Color3DSource::Expression(expr) => parse(expr).ok().map_or(f64::NAN, |ast| {
                    let mut ctx = SpatialEvalContext {
                        u: sample_idx as f64,
                        v: 0.0,
                        t: latest_time,
                        x: position[0],
                        y: position[1],
                        z: position[2],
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
        time_values: Vec::new(),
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

/// Match an XYZ table cell against a math-grid axis. Unlike ordinary scalar
/// line construction, an empty cell in the XYZ table denotes that column's own
/// independent axis (`X=x`, `Y=y`, `Z=z`). Explicitly dropping the published
/// axis trace is accepted as the same binding, while `Time` matches `t`.
fn axis_cell_matches_global(
    src: &Axis3DSource,
    column_axis: crate::data::axis1d::GlobalAxis,
    target_axis: crate::data::axis1d::GlobalAxis,
    traces: &TracesCollection,
) -> bool {
    match src {
        Axis3DSource::None => column_axis == target_axis,
        _ => axis_source_matches_global(src, target_axis, traces),
    }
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
    time_min: Option<f64>,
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
    if time_min.is_some_and(|min| latest < min) {
        return None;
    }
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
        time_values: Vec::new(),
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
            Self::Index => (if horizontal { col } else { row }) as f64,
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
                    crate::data::vector::VectorShape::Matrix { rows: gr, cols: gc }
                        if gr == rows && gc == cols =>
                    {
                        AxisGridValues::Matrix(values)
                    }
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
    time_min: Option<f64>,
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
    if time_min.is_some_and(|min| latest < min) {
        return None;
    }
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
        time_values: Vec::new(),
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
/// The time coordinate may occupy any one spatial axis. This is what allows
/// XY-time scopes to reserve their right-pointing X axis for time while still
/// supporting the older `(index, time, vector)` waterfall orientation:
///
/// - time + index/empty + vector → rolling waterfall mesh
/// - time + two equal-length vectors → stacked snapshot row-lines
pub fn build_vector_time_surface(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
    time_min: Option<f64>,
) -> Option<SurfaceInstance3D> {
    if !binding.visible || !binding.look.visible || binding.mode == XyzRowMode::Line {
        return None;
    }

    let axes = [&binding.x, &binding.y, &binding.z];
    let time_axes: Vec<usize> = axes
        .iter()
        .enumerate()
        .filter_map(|(idx, axis)| matches!(axis, Axis3DSource::Time).then_some(idx))
        .collect();
    if time_axes.len() != 1 {
        return None;
    }
    let time_axis = time_axes[0];

    // Rolling waterfall: exactly one non-time axis is index/empty and the
    // remaining axis is a vector group. Element index is the column coordinate
    // and time is the row coordinate, independent of which display axes they
    // are bound to.
    for index_axis in (0..3).filter(|&idx| {
        idx != time_axis && matches!(axes[idx], Axis3DSource::None | Axis3DSource::Index)
    }) {
        let vector_axis = 3 - time_axis - index_axis;
        let Some(vector_group) = axis_group(axes[vector_axis], traces) else {
            continue;
        };
        let crate::data::vector::VectorShape::Vector(n) = vector_group.shape else {
            continue;
        };
        if n < 2 {
            continue;
        }
        let master = longest_element_points(vector_group, traces, paused)?;
        let col_ids = decimated_indices(n, n.min(256));
        let row_ids = decimated_time_filtered_indices(master, 160, time_min);
        let rows = row_ids.len();
        let cols = col_ids.len();
        if rows < 2 || cols < 2 {
            continue;
        }
        let mut positions = Vec::with_capacity(rows * cols);
        let mut color_values = Vec::with_capacity(rows * cols);
        let mut time_values = Vec::with_capacity(rows * cols);
        let mut finite_count = 0usize;
        for &ri in &row_ids {
            let time = master.get(ri)?[0];
            for &element_idx in &col_ids {
                let z =
                    sample_trace_value(traces, &vector_group.elements[element_idx], time, paused)
                        .unwrap_or(f64::NAN);
                let mut p = [f64::NAN; 3];
                p[time_axis] = time;
                p[index_axis] = element_idx as f64;
                p[vector_axis] = z;
                if z.is_finite() {
                    finite_count += 1;
                    positions.push(p);
                } else {
                    positions.push([f64::NAN, f64::NAN, f64::NAN]);
                }
                color_values.push(group_surface_color(
                    binding, p[0], p[1], p[2], time, traces, paused,
                ));
                time_values.push(time);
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
                time_values,
            });
        }
    }

    // Stacked spatial snapshots: the two non-time axes are equal-length vector
    // groups. Each row is one time snapshot and remains an independent polyline
    // (`RowLines`) instead of being connected as a mesh in time.
    let spatial_axes: Vec<usize> = (0..3).filter(|&idx| idx != time_axis).collect();
    let (&axis_a, &axis_b) = (spatial_axes.first()?, spatial_axes.get(1)?);
    let group_a = axis_group(axes[axis_a], traces)?;
    let group_b = axis_group(axes[axis_b], traces)?;
    let n = match (group_a.shape, group_b.shape) {
        (
            crate::data::vector::VectorShape::Vector(na),
            crate::data::vector::VectorShape::Vector(nb),
        ) if na == nb => na,
        _ => return None,
    };
    if n < 2 {
        return None;
    }
    let master = longest_element_points(group_a, traces, paused)
        .or_else(|| longest_element_points(group_b, traces, paused))?;
    let col_ids = decimated_indices(n, n.min(256));
    let row_ids = decimated_time_filtered_indices(master, 128, time_min);
    let rows = row_ids.len();
    let cols = col_ids.len();
    if rows < 2 || cols < 2 {
        return None;
    }
    let mut positions = Vec::with_capacity(rows * cols);
    let mut color_values = Vec::with_capacity(rows * cols);
    let mut time_values = Vec::with_capacity(rows * cols);
    let mut finite_count = 0usize;
    for &ri in &row_ids {
        let time = master.get(ri)?[0];
        for &element_idx in &col_ids {
            let a = sample_trace_value(traces, &group_a.elements[element_idx], time, paused)
                .unwrap_or(f64::NAN);
            let b = sample_trace_value(traces, &group_b.elements[element_idx], time, paused)
                .unwrap_or(f64::NAN);
            let mut p = [f64::NAN; 3];
            p[time_axis] = time;
            p[axis_a] = a;
            p[axis_b] = b;
            if a.is_finite() && b.is_finite() {
                finite_count += 1;
                positions.push(p);
            } else {
                positions.push([f64::NAN, f64::NAN, f64::NAN]);
            }
            color_values.push(group_surface_color(
                binding, p[0], p[1], p[2], time, traces, paused,
            ));
            time_values.push(time);
        }
    }
    if finite_count == 0 {
        return None;
    }
    Some(SurfaceInstance3D {
        label: xyz_series_label(binding),
        rows,
        cols,
        geometry: SurfaceGeometry3D::RowLines,
        positions,
        color_values,
        time_values,
    })
}

/// Build an automatic surface from a shared two-axis math grid.
///
/// Detection is intentionally row-based: the row must place the grid's two
/// independent axes on its X/Y cells in either order and the math trace
/// producing the grid on Z. Thus `X=x`, `Y=y`, `Z=f(x,y)` becomes a static
/// spatial surface, while fixed-time XY-time scopes can use `X=t`, `Y=y`,
/// `Z=f(y,t)` without a separate surface editor or parametric definition.
pub fn build_math_grid_surface(
    binding: &XyzSeriesBinding,
    traces: &TracesCollection,
    paused: bool,
) -> Option<SurfaceInstance3D> {
    if !binding.visible || !binding.look.visible || binding.mode == XyzRowMode::Line {
        return None;
    }
    use crate::data::axis1d::GlobalAxis;
    let axis_cells = [&binding.x, &binding.y, &binding.z];
    // XY-time rows keep the shared time coordinate in the first scene cell so
    // the camera can present time as the fixed horizontal axis. Their two
    // user-visible spatial cells therefore represent global x/y in the
    // remaining Y/Z scene slots. Ordinary XYZ rows use x/y/z directly.
    let xy_time_orientation = matches!(binding.x, Axis3DSource::Time);
    let column_axes = if xy_time_orientation {
        [GlobalAxis::T, GlobalAxis::X, GlobalAxis::Y]
    } else {
        [GlobalAxis::X, GlobalAxis::Y, GlobalAxis::Z]
    };

    // The math trace may occupy any visible spatial-value cell. XYZ rows
    // normally put it in Z; fixed-time XYT rows put it in Y because their Z
    // scene axis is reserved for time. The two independent grid axes are then
    // mapped to whichever row cells represent those axes (empty cells mean
    // their own independent x/y/z axis, while Time represents t).
    let mut math_binding: Option<(usize, &TraceRef, &crate::data::math_grid::MathGrid2D)> = None;
    for (cell, source) in axis_cells.iter().enumerate() {
        let Axis3DSource::Trace(name) = source else {
            continue;
        };
        if let Some(grid) = traces.math_grids.get(name) {
            if math_binding.is_some() {
                return None;
            }
            math_binding = Some((cell, name, grid));
        }
    }
    let (value_cell, _math_name, grid) = math_binding?;

    let mut grid_columns = [usize::MAX; 2];
    for (grid_slot, grid_axis) in [grid.horizontal_axis, grid.vertical_axis]
        .iter()
        .copied()
        .enumerate()
    {
        let mut matches = Vec::new();
        for cell in 0..3 {
            if cell == value_cell {
                continue;
            }
            if axis_cell_matches_global(axis_cells[cell], column_axes[cell], grid_axis, traces) {
                matches.push(cell);
            }
        }
        if matches.len() != 1 {
            return None;
        }
        grid_columns[grid_slot] = matches[0];
    }
    if grid_columns[0] == grid_columns[1] {
        return None;
    }

    let rows = grid.height();
    let cols = grid.width();
    if rows < 2 || cols < 2 {
        return None;
    }
    let scalar_color = !matches!(binding.color, Color3DSource::Fixed);
    let mut sample_positions = Vec::with_capacity(rows * cols);
    let mut sample_color_values = if scalar_color {
        Vec::with_capacity(rows * cols)
    } else {
        Vec::new()
    };
    let mut sample_time_values = Vec::with_capacity(rows * cols);
    let mut finite_count = 0usize;

    for yi in 0..rows {
        for xi in 0..cols {
            let hv = grid.horizontal.samples[xi];
            let vv = grid.vertical.samples[yi];
            let z = grid.value(xi, yi);
            let valid = z.is_finite();
            let time = match (grid.horizontal_axis, grid.vertical_axis) {
                (crate::data::axis1d::GlobalAxis::T, _) => hv,
                (_, crate::data::axis1d::GlobalAxis::T) => vv,
                _ => grid.evaluation_time,
            };
            let pos = if valid {
                finite_count += 1;
                let mut position = [0.0, 0.0, 0.0];
                position[grid_columns[0]] = hv;
                position[grid_columns[1]] = vv;
                position[value_cell] = z;
                for cell in 0..3 {
                    if cell == value_cell || cell == grid_columns[0] || cell == grid_columns[1] {
                        continue;
                    }
                    position[cell] = match axis_cells[cell] {
                        Axis3DSource::None => 0.0,
                        Axis3DSource::Time => time,
                        Axis3DSource::Index => yi as f64,
                        Axis3DSource::Constant(v) => *v,
                        Axis3DSource::Trace(name) => {
                            sample_trace_value(traces, name, time, paused).unwrap_or(f64::NAN)
                        }
                    };
                }
                position
            } else {
                [f64::NAN, f64::NAN, f64::NAN]
            };
            let (x, y) = (pos[0], pos[1]);
            sample_positions.push(pos);
            sample_time_values.push(time);

            if scalar_color {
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
                            x,
                            y,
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
                            x,
                            y,
                            z,
                            traces,
                            paused,
                        };
                        eval_spatial(&ast, &mut ctx)
                    }),
                };
                sample_color_values.push(c);
            }
        }
    }

    if finite_count == 0 {
        return None;
    }

    // Insert explicit non-finite separator rows/columns between disjoint axis
    // intervals. Unlike invalidating boundary samples, this preserves every
    // real grid vertex while still giving the mesher a hole it cannot stitch
    // across. The rectangular surface representation therefore remains
    // topology-only: sentinel rows/columns simply have no valid triangles.
    let horizontal_break_after: Vec<bool> = (0..cols.saturating_sub(1))
        .map(|xi| !grid.horizontal.same_interval(xi, xi + 1))
        .collect();
    let vertical_break_after: Vec<bool> = (0..rows.saturating_sub(1))
        .map(|yi| !grid.vertical.same_interval(yi, yi + 1))
        .collect();
    let horizontal_breaks = horizontal_break_after.iter().filter(|b| **b).count();
    let vertical_breaks = vertical_break_after.iter().filter(|b| **b).count();

    let (out_rows, out_cols, positions, color_values, time_values) =
        if horizontal_breaks == 0 && vertical_breaks == 0 {
            (
                rows,
                cols,
                sample_positions,
                sample_color_values,
                sample_time_values,
            )
        } else {
            let out_cols = cols + horizontal_breaks;
            let out_rows = rows + vertical_breaks;
            let mut x_offsets = vec![0usize; cols];
            let mut offset = 0usize;
            for xi in 0..cols {
                x_offsets[xi] = offset;
                if xi < horizontal_break_after.len() && horizontal_break_after[xi] {
                    offset += 1;
                }
            }
            let mut y_offsets = vec![0usize; rows];
            offset = 0;
            for yi in 0..rows {
                y_offsets[yi] = offset;
                if yi < vertical_break_after.len() && vertical_break_after[yi] {
                    offset += 1;
                }
            }

            let mut positions = vec![[f64::NAN, f64::NAN, f64::NAN]; out_rows * out_cols];
            let mut color_values = if scalar_color {
                vec![f64::NAN; out_rows * out_cols]
            } else {
                Vec::new()
            };
            let mut time_values = vec![f64::NAN; out_rows * out_cols];
            for (yi, y_offset) in y_offsets.iter().copied().enumerate() {
                let out_y = yi + y_offset;
                for (xi, x_offset) in x_offsets.iter().copied().enumerate() {
                    let out_x = xi + x_offset;
                    let src = yi * cols + xi;
                    let dst = out_y * out_cols + out_x;
                    positions[dst] = sample_positions[src];
                    if scalar_color {
                        color_values[dst] = sample_color_values[src];
                    }
                    time_values[dst] = sample_time_values[src];
                }
            }
            (out_rows, out_cols, positions, color_values, time_values)
        };

    Some(SurfaceInstance3D {
        label: xyz_series_label(binding),
        rows: out_rows,
        cols: out_cols,
        geometry: SurfaceGeometry3D::Mesh,
        positions,
        color_values,
        time_values,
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

fn latest_scene_time(traces: &TracesCollection, paused: bool) -> Option<f64> {
    traces
        .traces_iter()
        // Generated axis pseudo-traces can have ranges far beyond the current
        // data time (especially spatial x/y/z axes). They must not define the
        // rolling time window of an XY-time scene.
        .filter(|(name, _)| !traces.axis_trace_names.contains(*name))
        .filter_map(|(_, tr)| {
            let pts = if paused {
                tr.snap.as_ref().unwrap_or(&tr.live)
            } else {
                &tr.live
            };
            pts.back().map(|p| p[0])
        })
        .reduce(f64::max)
}

/// Build all line and surface instances in one pass and compute scene bounds.
pub fn build_scene(
    bindings: &[XyzSeriesBinding],
    traces: &TracesCollection,
    paused: bool,
) -> Scene3D {
    build_scene_with_time_window(bindings, traces, paused, None)
}

/// Build a scene, optionally restricting time-history data to the latest
/// `time_window` seconds. This is the 3D equivalent of the fixed scrolling
/// time window used by ordinary time scopes.
pub fn build_scene_with_time_window(
    bindings: &[XyzSeriesBinding],
    traces: &TracesCollection,
    paused: bool,
    time_window: Option<f64>,
) -> Scene3D {
    let latest_time = latest_scene_time(traces, paused);
    let time_min =
        time_window.and_then(|window| latest_time.map(|latest| latest - window.max(1e-9)));
    let mut scene = Scene3D::default();
    for binding in bindings {
        if let Some(line) = build_vector_group_line(binding, traces, paused, time_min) {
            for &p in &line.positions {
                extend_bounds(&mut scene.bounds, p);
            }
            for &c in &line.color_values {
                extend_color_bounds(&mut scene.color_bounds, c);
            }
            scene.lines.push(line);
            continue;
        }
        if let Some(surface) = build_matrix_group_surface(binding, traces, paused, time_min)
            .or_else(|| build_vector_time_surface(binding, traces, paused, time_min))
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
        if let Some(line) = build_axis_math_line(binding, traces, paused) {
            for &p in &line.positions {
                extend_bounds(&mut scene.bounds, p);
            }
            for &c in &line.color_values {
                extend_color_bounds(&mut scene.color_bounds, c);
            }
            scene.lines.push(line);
            continue;
        }
        if let Some(line) = build_line_instance_with_time_filter(binding, traces, paused, time_min)
        {
            for &p in &line.positions {
                extend_bounds(&mut scene.bounds, p);
            }
            for &c in &line.color_values {
                extend_color_bounds(&mut scene.color_bounds, c);
            }
            scene.lines.push(line);
        }
    }
    scene.latest_time = latest_time;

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
    fn math_grid_surface_inserts_separator_columns_without_dropping_edge_samples() {
        use crate::data::axis1d::{Axis1D, GlobalAxis};
        let mut traces = TracesCollection::default();
        let horizontal = Axis1D::from_ranges([(0.0, 4.0), (14.0, 18.0)], 10);
        let vertical = Axis1D::from_ranges([(0.0, 2.0)], 4);
        assert_eq!(horizontal.interval_count(), 2);
        let mut values = Vec::new();
        for &y in &vertical.samples {
            for &x in &horizontal.samples {
                values.push(x + y);
            }
        }
        let grid = crate::data::math_grid::MathGrid2D::new(
            GlobalAxis::X,
            GlobalAxis::Y,
            horizontal.clone(),
            vertical.clone(),
            0.0,
            values,
        )
        .unwrap();
        traces.math_grids.insert(TraceRef::new("field"), grid);
        traces
            .global_axis_names
            .insert(GlobalAxis::X, TraceRef::new("x"));
        traces
            .global_axis_names
            .insert(GlobalAxis::Y, TraceRef::new("y"));

        let binding = XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef::new("x")),
            y: Axis3DSource::Trace(TraceRef::new("y")),
            z: Axis3DSource::Trace(TraceRef::new("field")),
            color: Color3DSource::Z,
            ..Default::default()
        };
        let surface = build_math_grid_surface(&binding, &traces, false).unwrap();
        assert_eq!(surface.rows, vertical.samples.len());
        assert_eq!(surface.cols, horizontal.samples.len() + 1);
        assert_eq!(
            surface
                .positions
                .iter()
                .filter(|p| !p.iter().all(|v| v.is_finite()))
                .count(),
            vertical.samples.len(),
            "only the inserted separator column should be non-finite"
        );
        assert!(surface.positions.iter().any(|p| p[0] == 4.0));
        assert!(surface.positions.iter().any(|p| p[0] == 14.0));
    }

    #[test]
    fn line_builder_splits_disjoint_global_axis_intervals() {
        use crate::data::axis1d::{Axis1D, GlobalAxis};
        let mut traces = TracesCollection::default();
        let axis = Axis1D::from_ranges([(0.0, 4.0), (14.0, 18.0)], 20);
        assert_eq!(axis.interval_count(), 2);
        let points = axis.identity_points();
        add_trace(&mut traces, "x", &points);
        traces.global_axes.insert(GlobalAxis::X, axis.clone());
        traces
            .global_axis_names
            .insert(GlobalAxis::X, TraceRef::new("x"));

        let binding = XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef::new("x")),
            y: Axis3DSource::Constant(0.0),
            z: Axis3DSource::Constant(0.0),
            max_render_points: 10_000,
            ..Default::default()
        };
        let line = build_line_instance(&binding, &traces, false).unwrap();
        let gap_vertices = line
            .positions
            .iter()
            .filter(|p| !p.iter().all(|v| v.is_finite()))
            .count();
        assert_eq!(gap_vertices, 1);
        assert_eq!(line.positions.len(), axis.samples.len() + 1);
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
        let scene = build_scene(&bindings, &traces, false);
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
    fn xyz_vector_groups_form_current_time_polyline() {
        let mut traces = TracesCollection::default();
        for base in ["xv", "yv", "zv"] {
            traces
                .vectors
                .declare(base, crate::data::vector::VectorShape::Vector(3));
        }
        for i in 0..3 {
            add_trace(
                &mut traces,
                &format!("xv[{i}]"),
                &[[0.0, i as f64], [1.0, i as f64 + 1.0]],
            );
            add_trace(
                &mut traces,
                &format!("yv[{i}]"),
                &[[0.0, 0.0], [1.0, i as f64]],
            );
            add_trace(
                &mut traces,
                &format!("zv[{i}]"),
                &[[0.0, 0.0], [1.0, 2.0 * i as f64]],
            );
        }
        let binding = XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef::new("xv")),
            y: Axis3DSource::Trace(TraceRef::new("yv")),
            z: Axis3DSource::Trace(TraceRef::new("zv")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &traces, false);
        assert_eq!(scene.lines.len(), 1);
        assert!(scene.surfaces.is_empty());
        assert_eq!(scene.lines[0].positions.len(), 3);
        assert_eq!(scene.lines[0].positions[1], [2.0, 1.0, 2.0]);
    }

    #[test]
    fn matrix_z_group_with_empty_xy_becomes_indexed_heightfield() {
        let mut traces = TracesCollection::default();
        traces.vectors.declare(
            "hm",
            crate::data::vector::VectorShape::Matrix { rows: 2, cols: 2 },
        );
        for (r, c, v) in [(0, 0, 1.0), (0, 1, 2.0), (1, 0, 3.0), (1, 1, 4.0)] {
            add_trace(
                &mut traces,
                &format!("hm[{r},{c}]"),
                &[[0.0, v], [1.0, v + 10.0]],
            );
        }
        let binding = XyzSeriesBinding {
            z: Axis3DSource::Trace(TraceRef::new("hm")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &traces, false);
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
        let scene = build_scene(&[binding], &traces, false);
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
        let scene = build_scene(&[binding], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!(surface.geometry, SurfaceGeometry3D::RowLines);
        assert_eq!((surface.rows, surface.cols), (4, 2));
        assert_eq!(surface.positions[0][2], 0.0);
        assert_eq!(surface.positions[2][2], 1.0);
    }

    #[test]
    fn vector_z_with_time_on_x_and_index_on_y_becomes_fixed_time_waterfall() {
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
            x: Axis3DSource::Time,
            y: Axis3DSource::Index,
            z: Axis3DSource::Trace(TraceRef::new("sig")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!(surface.geometry, SurfaceGeometry3D::Mesh);
        assert_eq!((surface.rows, surface.cols), (5, 3));
        assert_eq!(surface.positions[0], [0.0, 0.0, 0.0]);
        assert_eq!(surface.positions[14], [4.0, 2.0, 2.4]);
    }

    #[test]
    fn vectors_with_time_on_x_become_snapshot_row_lines() {
        let mut traces = TracesCollection::default();
        traces
            .vectors
            .declare("ys", crate::data::vector::VectorShape::Vector(2));
        traces
            .vectors
            .declare("zs", crate::data::vector::VectorShape::Vector(2));
        for element in 0..2 {
            let ys: Vec<[f64; 2]> = (0..4).map(|t| [t as f64, element as f64]).collect();
            let zs: Vec<[f64; 2]> = (0..4)
                .map(|t| [t as f64, element as f64 + t as f64])
                .collect();
            add_trace(&mut traces, &format!("ys[{element}]"), &ys);
            add_trace(&mut traces, &format!("zs[{element}]"), &zs);
        }
        let binding = XyzSeriesBinding {
            x: Axis3DSource::Time,
            y: Axis3DSource::Trace(TraceRef::new("ys")),
            z: Axis3DSource::Trace(TraceRef::new("zs")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!(surface.geometry, SurfaceGeometry3D::RowLines);
        assert_eq!((surface.rows, surface.cols), (4, 2));
        assert_eq!(surface.positions[0], [0.0, 0.0, 0.0]);
        assert_eq!(surface.positions[2], [1.0, 0.0, 1.0]);
    }

    #[test]
    fn xy_time_window_filters_scalar_lines_and_vector_waterfalls() {
        let mut traces = TracesCollection::default();
        let scalar: Vec<[f64; 2]> = (0..6).map(|t| [t as f64, t as f64 * 2.0]).collect();
        add_trace(&mut traces, "value", &scalar);
        traces
            .vectors
            .declare("sig", crate::data::vector::VectorShape::Vector(2));
        for element in 0..2 {
            add_trace(&mut traces, &format!("sig[{element}]"), &scalar);
        }

        let line_binding = XyzSeriesBinding {
            x: Axis3DSource::Time,
            y: Axis3DSource::Trace(TraceRef::new("value")),
            z: Axis3DSource::Constant(0.0),
            max_render_points: 10_000,
            ..Default::default()
        };
        let scene = build_scene_with_time_window(&[line_binding], &traces, false, Some(2.0));
        assert_eq!(scene.lines.len(), 1);
        assert!(scene.lines[0].positions.iter().all(|p| p[0] >= 3.0));
        assert_eq!(scene.lines[0].positions.first().unwrap()[0], 3.0);
        assert_eq!(scene.lines[0].positions.last().unwrap()[0], 5.0);

        let waterfall_binding = XyzSeriesBinding {
            x: Axis3DSource::Time,
            y: Axis3DSource::Index,
            z: Axis3DSource::Trace(TraceRef::new("sig")),
            ..Default::default()
        };
        let scene = build_scene_with_time_window(&[waterfall_binding], &traces, false, Some(2.0));
        assert_eq!(scene.surfaces.len(), 1);
        assert_eq!(scene.surfaces[0].rows, 3);
        assert!(scene.surfaces[0]
            .positions
            .iter()
            .filter(|p| p.iter().all(|v| v.is_finite()))
            .all(|p| p[0] >= 3.0));
    }

    #[test]
    fn xy_time_math_grid_accepts_time_on_fixed_x_and_spatial_axis_on_y() {
        use crate::data::axis1d::{Axis1D, GlobalAxis};
        use crate::data::math_grid::MathGrid2D;

        let mut traces = TracesCollection::default();
        traces
            .global_axis_names
            .insert(GlobalAxis::Y, TraceRef::new("y"));
        let horizontal = Axis1D::from_ranges([(10.0, 11.0)], 2);
        let vertical = Axis1D::from_ranges([(100.0, 101.0)], 2);
        // Row-major values for horizontal=y and vertical=t: z=y+t.
        let grid = MathGrid2D::new(
            GlobalAxis::Y,
            GlobalAxis::T,
            horizontal,
            vertical,
            101.0,
            vec![110.0, 111.0, 210.0, 211.0],
        )
        .unwrap();
        traces.math_grids.insert(TraceRef::new("field"), grid);

        let binding = XyzSeriesBinding {
            x: Axis3DSource::Time,
            y: Axis3DSource::Trace(TraceRef::new("y")),
            z: Axis3DSource::Trace(TraceRef::new("field")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!((surface.rows, surface.cols), (2, 2));
        assert_eq!(surface.positions[0], [100.0, 10.0, 110.0]);
        assert_eq!(surface.positions[1], [100.0, 11.0, 111.0]);
        assert_eq!(surface.positions[2], [101.0, 10.0, 210.0]);
    }

    #[test]
    fn xyz_math_grid_empty_xy_cells_default_to_independent_axes() {
        use crate::data::axis1d::{Axis1D, GlobalAxis};
        use crate::data::math_grid::MathGrid2D;

        let mut traces = TracesCollection::default();
        traces
            .global_axis_names
            .insert(GlobalAxis::X, TraceRef::new("x"));
        traces
            .global_axis_names
            .insert(GlobalAxis::Y, TraceRef::new("y"));
        let horizontal = Axis1D::from_ranges([(10.0, 11.0)], 2);
        let vertical = Axis1D::from_ranges([(20.0, 21.0)], 2);
        let grid = MathGrid2D::new(
            GlobalAxis::X,
            GlobalAxis::Y,
            horizontal,
            vertical,
            0.0,
            vec![30.0, 31.0, 40.0, 41.0],
        )
        .unwrap();
        traces.math_grids.insert(TraceRef::new("field"), grid);

        let binding = XyzSeriesBinding {
            z: Axis3DSource::Trace(TraceRef::new("field")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &traces, false);
        assert_eq!(scene.lines.len(), 0);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!(surface.positions[0], [10.0, 20.0, 30.0]);
        assert_eq!(surface.positions[1], [11.0, 20.0, 31.0]);
        assert_eq!(surface.positions[2], [10.0, 21.0, 40.0]);
    }

    #[test]
    fn xy_time_math_grid_empty_visible_x_defaults_to_global_x() {
        use crate::data::axis1d::{Axis1D, GlobalAxis};
        use crate::data::math_grid::MathGrid2D;

        let mut traces = TracesCollection::default();
        traces
            .global_axis_names
            .insert(GlobalAxis::X, TraceRef::new("x"));
        let horizontal = Axis1D::from_ranges([(10.0, 11.0)], 2);
        let vertical = Axis1D::from_ranges([(100.0, 101.0)], 2);
        let grid = MathGrid2D::new(
            GlobalAxis::X,
            GlobalAxis::T,
            horizontal,
            vertical,
            101.0,
            vec![110.0, 111.0, 210.0, 211.0],
        )
        .unwrap();
        traces.math_grids.insert(TraceRef::new("field"), grid);

        // Fixed-time XY-time rows store time in the first scene cell. The two
        // user-visible columns are x/y; an empty x cell is the independent
        // global x axis and the math value occupies the user-visible y cell
        // (internally Z).
        let binding = XyzSeriesBinding {
            x: Axis3DSource::Time,
            z: Axis3DSource::Trace(TraceRef::new("field")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        let surface = &scene.surfaces[0];
        assert_eq!(surface.positions[0], [100.0, 10.0, 110.0]);
        assert_eq!(surface.positions[1], [100.0, 11.0, 111.0]);
        assert_eq!(surface.positions[2], [101.0, 10.0, 210.0]);
    }

    #[test]
    fn scalar_z_only_row_produces_visible_zero_xy_line() {
        let mut traces = TracesCollection::default();
        add_trace(&mut traces, "z", &[[1.0, 2.0], [2.0, 4.0]]);
        let binding = XyzSeriesBinding {
            z: Axis3DSource::Trace(TraceRef::new("z")),
            ..Default::default()
        };
        let scene = build_scene(&[binding], &traces, false);
        assert_eq!(scene.lines.len(), 1);
        assert_eq!(
            scene.lines[0].positions,
            vec![[0.0, 0.0, 2.0], [0.0, 0.0, 4.0]]
        );
        assert_eq!(scene.lines[0].time_values, vec![1.0, 2.0]);
    }

    #[test]
    fn scalar_xyz_lines_and_time_surfaces_carry_fading_timestamps() {
        let mut traces = TracesCollection::default();
        add_trace(&mut traces, "x", &[[1.0, 2.0], [2.0, 4.0]]);
        add_trace(&mut traces, "y", &[[1.0, 3.0], [2.0, 5.0]]);
        add_trace(&mut traces, "z", &[[1.0, 4.0], [2.0, 6.0]]);
        let line =
            build_line_instance(&XyzSeriesBinding::xyz_traces("x", "y", "z"), &traces, false)
                .unwrap();
        assert_eq!(line.time_values, vec![1.0, 2.0]);

        traces
            .vectors
            .declare("sig", crate::data::vector::VectorShape::Vector(2));
        for element in 0..2 {
            add_trace(
                &mut traces,
                &format!("sig[{element}]"),
                &[[1.0, element as f64], [2.0, element as f64 + 1.0]],
            );
        }
        let waterfall = XyzSeriesBinding {
            x: Axis3DSource::Time,
            y: Axis3DSource::Index,
            z: Axis3DSource::Trace(TraceRef::new("sig")),
            ..Default::default()
        };
        let scene = build_scene(&[waterfall], &traces, false);
        assert_eq!(scene.surfaces.len(), 1);
        assert_eq!(scene.surfaces[0].time_values, vec![1.0, 1.0, 2.0, 2.0]);
    }
}
