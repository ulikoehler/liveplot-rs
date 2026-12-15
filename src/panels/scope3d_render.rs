//! Lightweight CPU-side 3D renderer for XYZ scopes.
//!
//! The renderer uses egui meshes directly instead of creating one `Shape` per
//! line segment. This keeps memory contiguous and avoids the worst immediate-mode
//! allocation overhead for high-rate multi-trace workloads.

use crate::data::scene3d::{
    build_scene_with_time_window, normalize_color_value, sample_colormap, Axis3DSource,
    Color3DSource, Scene3D, SurfaceGeometry3D,
};
use crate::data::scope::ScopeData;
use crate::data::traces::{TraceRef, TracesCollection};
use crate::panels::plot_backend::PlotBackend;
use eframe::egui;
use egui::epaint::{Mesh, Vertex, WHITE_UV};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy)]
struct Projected {
    pos: egui::Pos2,
    depth: f32,
}

struct Projector {
    center: [f64; 3],
    half_extent: [f64; 3],
    yaw_sin: f32,
    yaw_cos: f32,
    pitch_sin: f32,
    pitch_cos: f32,
    scale: f32,
    screen_center: egui::Pos2,
}

impl Projector {
    fn new(
        bounds: ([f64; 3], [f64; 3]),
        camera_center: Option<[f64; 3]>,
        rect: egui::Rect,
        zoom: f32,
        yaw: f32,
        pitch: f32,
    ) -> Self {
        let (min, max) = bounds;
        let default_center = [
            (min[0] + max[0]) * 0.5,
            (min[1] + max[1]) * 0.5,
            (min[2] + max[2]) * 0.5,
        ];
        let center = camera_center.unwrap_or(default_center);
        // Normalize axes independently. XYZ/XY-time plots routinely mix
        // incompatible units (meters, seconds, volts); uniform numeric aspect
        // preservation would make one axis dominate the scene.
        let mut half_extent = [0.5f64; 3];
        for i in 0..3 {
            let h = (max[i] - min[i]).abs() * 0.5;
            if h.is_finite() && h > 1e-12 {
                half_extent[i] = h;
            }
        }
        Self {
            center,
            half_extent,
            yaw_sin: yaw.sin(),
            yaw_cos: yaw.cos(),
            pitch_sin: pitch.sin(),
            pitch_cos: pitch.cos(),
            scale: rect.width().min(rect.height()) * 0.34 * zoom,
            screen_center: rect.center(),
        }
    }

    /// Project an already normalized point in the unit cube `[-1,1]³`.
    /// Axis/grid geometry is authored in this space; data points use
    /// [`project`](Self::project), which normalizes physical coordinates first.
    #[inline]
    fn project_normalized(&self, p: [f64; 3]) -> Projected {
        let x = p[0] as f32;
        let y = p[1] as f32;
        let z = p[2] as f32;

        // Orbit: yaw about Z, then pitch about the rotated screen-horizontal axis.
        let x1 = x * self.yaw_cos - y * self.yaw_sin;
        let y1 = x * self.yaw_sin + y * self.yaw_cos;
        let y2 = y1 * self.pitch_cos - z * self.pitch_sin;
        let z2 = y1 * self.pitch_sin + z * self.pitch_cos;

        Projected {
            pos: egui::pos2(
                self.screen_center.x + x1 * self.scale,
                self.screen_center.y - y2 * self.scale,
            ),
            depth: z2,
        }
    }

    #[inline]
    fn project(&self, p: [f64; 3]) -> Projected {
        let x = (p[0] - self.center[0]) / self.half_extent[0];
        let y = (p[1] - self.center[1]) / self.half_extent[1];
        let z = (p[2] - self.center[2]) / self.half_extent[2];
        self.project_normalized([x, y, z])
    }

    /// Inverse-project a screen position onto the normalized z=0 plane
    /// through the camera center. A screen click has no unique 3D inverse;
    /// this plane is the fallback when no nearby scene vertex is available.
    fn unproject_xy_plane(&self, pos: egui::Pos2) -> [f64; 3] {
        let x1 = (pos.x - self.screen_center.x) / self.scale.max(1e-6);
        let y2 = -(pos.y - self.screen_center.y) / self.scale.max(1e-6);
        let cp = if self.pitch_cos.abs() > 0.2 {
            self.pitch_cos
        } else {
            0.2
        };
        let y1 = y2 / cp;
        let x = x1 * self.yaw_cos + y1 * self.yaw_sin;
        let y = -x1 * self.yaw_sin + y1 * self.yaw_cos;
        [
            self.center[0] + f64::from(x) * self.half_extent[0],
            self.center[1] + f64::from(y) * self.half_extent[1],
            self.center[2],
        ]
    }
}

/// Plot-backend adapter used by overlay panels while an XYZ scope is drawn.
///
/// The ordinary 2D `egui_plot` item methods are intentionally inert here:
/// threshold/trigger overlays are axis-specific 2D concepts. Measurement and
/// marker panels use the `*3d` extension methods below.
struct XyzPlotBackend<'a> {
    ui: &'a mut egui::Ui,
    response: &'a egui::Response,
    projector: &'a Projector,
    rect: egui::Rect,
    bounds: egui_plot::PlotBounds,
}

impl XyzPlotBackend<'_> {
    #[inline]
    fn project3d(&self, p: [f64; 3]) -> Projected {
        self.projector.project(p)
    }

    #[inline]
    fn painter(&self) -> egui::Painter {
        self.ui.painter().with_clip_rect(self.rect)
    }
}

impl PlotBackend for XyzPlotBackend<'_> {
    fn line(&mut self, _item: egui_plot::Line<'static>) {}
    fn points(&mut self, _item: egui_plot::Points<'static>) {}
    fn hline(&mut self, _item: egui_plot::HLine) {}
    fn vline(&mut self, _item: egui_plot::VLine) {}
    fn text(&mut self, _item: egui_plot::Text) {}
    fn polygon(&mut self, _item: egui_plot::Polygon<'static>) {}
    fn image(&mut self, _item: egui_plot::PlotImage) {}

    fn plot_bounds(&self) -> egui_plot::PlotBounds {
        self.bounds
    }

    fn ctx(&self) -> &egui::Context {
        self.ui.ctx()
    }

    fn response(&self) -> &egui::Response {
        self.response
    }

    fn pointer_coordinate(&self) -> Option<egui_plot::PlotPoint> {
        None
    }

    fn plot_from_screen(&self, _pos: egui::Pos2) -> egui_plot::PlotPoint {
        egui_plot::PlotPoint::new(f64::NAN, f64::NAN)
    }

    fn set_plot_bounds_x(&mut self, _range: std::ops::RangeInclusive<f64>) {}
    fn set_plot_bounds_y(&mut self, _range: std::ops::RangeInclusive<f64>) {}
    fn zoom_bounds_around_hovered(&mut self, _zoom_factor: egui::Vec2) {}

    fn transform(&self) -> egui_plot::PlotTransform {
        egui_plot::PlotTransform::new(self.rect, self.bounds, egui::Vec2b::new(false, false))
    }

    fn point3d(
        &mut self,
        position: [f64; 3],
        radius: f32,
        color: egui::Color32,
        shape: egui_plot::MarkerShape,
    ) {
        let p = self.project3d(position);
        let r = radius.max(2.0);
        let painter = self.painter();
        match shape {
            egui_plot::MarkerShape::Circle => {
                painter.circle_filled(p.pos, r, color);
                painter.circle_stroke(p.pos, r + 1.0, egui::Stroke::new(1.0, egui::Color32::BLACK));
            }
            egui_plot::MarkerShape::Square => {
                painter.rect_filled(
                    egui::Rect::from_center_size(p.pos, egui::vec2(r * 1.7, r * 1.7)),
                    1.0,
                    color,
                );
            }
            egui_plot::MarkerShape::Diamond => {
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        p.pos + egui::vec2(0.0, -r * 1.3),
                        p.pos + egui::vec2(r * 1.3, 0.0),
                        p.pos + egui::vec2(0.0, r * 1.3),
                        p.pos + egui::vec2(-r * 1.3, 0.0),
                    ],
                    color,
                    egui::Stroke::NONE,
                ));
            }
            egui_plot::MarkerShape::Cross => {
                let stroke = egui::Stroke::new(1.7, color);
                painter.line_segment(
                    [p.pos + egui::vec2(-r, -r), p.pos + egui::vec2(r, r)],
                    stroke,
                );
                painter.line_segment(
                    [p.pos + egui::vec2(-r, r), p.pos + egui::vec2(r, -r)],
                    stroke,
                );
            }
            egui_plot::MarkerShape::Plus => {
                let stroke = egui::Stroke::new(1.7, color);
                painter.line_segment(
                    [p.pos + egui::vec2(-r, 0.0), p.pos + egui::vec2(r, 0.0)],
                    stroke,
                );
                painter.line_segment(
                    [p.pos + egui::vec2(0.0, -r), p.pos + egui::vec2(0.0, r)],
                    stroke,
                );
            }
            egui_plot::MarkerShape::Asterisk => {
                let stroke = egui::Stroke::new(1.5, color);
                for angle in [
                    0.0f32,
                    std::f32::consts::PI / 3.0,
                    2.0 * std::f32::consts::PI / 3.0,
                ] {
                    let d = egui::vec2(angle.cos() * r, angle.sin() * r);
                    painter.line_segment([p.pos - d, p.pos + d], stroke);
                }
            }
            egui_plot::MarkerShape::Up
            | egui_plot::MarkerShape::Down
            | egui_plot::MarkerShape::Left
            | egui_plot::MarkerShape::Right => {
                let angle = match shape {
                    egui_plot::MarkerShape::Up => -std::f32::consts::FRAC_PI_2,
                    egui_plot::MarkerShape::Down => std::f32::consts::FRAC_PI_2,
                    egui_plot::MarkerShape::Left => std::f32::consts::PI,
                    _ => 0.0,
                };
                let rot = |x: f32, y: f32| {
                    egui::vec2(
                        x * angle.cos() - y * angle.sin(),
                        x * angle.sin() + y * angle.cos(),
                    )
                };
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        p.pos + rot(r * 1.3, 0.0),
                        p.pos + rot(-r, -r),
                        p.pos + rot(-r, r),
                    ],
                    color,
                    egui::Stroke::NONE,
                ));
            }
        }
    }

    fn line3d(&mut self, a: [f64; 3], b: [f64; 3], color: egui::Color32, width: f32) {
        let pa = self.project3d(a);
        let pb = self.project3d(b);
        self.painter()
            .line_segment([pa.pos, pb.pos], egui::Stroke::new(width.max(1.0), color));
    }

    fn text3d(
        &mut self,
        position: [f64; 3],
        align: egui::Align2,
        text: &str,
        color: egui::Color32,
    ) {
        let p = self.project3d(position);
        self.painter().text(
            p.pos + egui::vec2(7.0, -7.0),
            align,
            text,
            egui::FontId::proportional(11.5),
            color,
        );
    }
}

type OverlayDrawer<'a> = dyn FnMut(
        &mut dyn PlotBackend,
        &ScopeData,
        &TracesCollection,
        &mut Vec<crate::panels::scope_legend::LegendEntryData>,
    ) + 'a;

/// Result of rendering an XYZ scope. `pause_change` mirrors the pause/resume
/// propagation contract of the 2D scope interaction code.
pub struct XyzRenderOutput {
    pub response: egui::Response,
    pub pause_change: Option<bool>,
}

fn hash_axis_source(hasher: &mut DefaultHasher, axis: &Axis3DSource) {
    match axis {
        Axis3DSource::None => 0u8.hash(hasher),
        Axis3DSource::Trace(t) => {
            1u8.hash(hasher);
            t.as_str().hash(hasher);
        }
        Axis3DSource::Time => 2u8.hash(hasher),
        Axis3DSource::Index => 3u8.hash(hasher),
        Axis3DSource::Constant(v) => {
            4u8.hash(hasher);
            v.to_bits().hash(hasher);
        }
    }
}

fn hash_color_source(hasher: &mut DefaultHasher, color: &Color3DSource) {
    match color {
        Color3DSource::Fixed => 1u8.hash(hasher),
        Color3DSource::Z => 2u8.hash(hasher),
        Color3DSource::Time => 3u8.hash(hasher),
        Color3DSource::Trace(t) => {
            4u8.hash(hasher);
            t.as_str().hash(hasher);
        }
        Color3DSource::Constant(v) => {
            5u8.hash(hasher);
            v.to_bits().hash(hasher);
        }
        Color3DSource::Expression(expr) => {
            6u8.hash(hasher);
            expr.hash(hasher);
        }
    }
}

fn hash_trace_state(
    hasher: &mut DefaultHasher,
    traces: &TracesCollection,
    name: &TraceRef,
    paused: bool,
) {
    name.as_str().hash(hasher);
    if let Some(tr) = traces.get_trace(name) {
        if paused {
            if let Some(snap) = &tr.snap {
                snap.len().hash(hasher);
                snap.front().map(|p| p[0].to_bits()).hash(hasher);
                snap.back().map(|p| p[0].to_bits()).hash(hasher);
            } else {
                0usize.hash(hasher);
            }
        } else {
            tr.live_seq().hash(hasher);
            tr.live.len().hash(hasher);
        }
        tr.offset.to_bits().hash(hasher);
    } else {
        u64::MAX.hash(hasher);
    }
}

/// Revision key for scene inputs. Structural definitions are hashed together
/// with incremental trace sequence counters, so camera-only interaction and
/// unrelated repaints do not re-evaluate lines/surfaces.
fn scene_revision(data: &ScopeData, traces: &TracesCollection) -> u64 {
    let mut h = DefaultHasher::new();
    data.paused.hash(&mut h);
    data.scope_type.is_xy_time().hash(&mut h);
    if data.scope_type.is_xy_time() {
        data.time_window.to_bits().hash(&mut h);
    }
    traces.axis_generation.hash(&mut h);
    traces.math_grid_generation.hash(&mut h);
    data.xyz_series.len().hash(&mut h);
    let mut referenced = Vec::<TraceRef>::new();
    for series in &data.xyz_series {
        series.visible.hash(&mut h);
        match series.mode {
            crate::data::scene3d::XyzRowMode::Auto => 0u8,
            crate::data::scene3d::XyzRowMode::Line => 1u8,
            crate::data::scene3d::XyzRowMode::Surface => 2u8,
        }
        .hash(&mut h);
        series.max_render_points.hash(&mut h);
        series.label.hash(&mut h);
        series.look.visible.hash(&mut h);
        series.look.width.to_bits().hash(&mut h);
        series.look.color.to_array().hash(&mut h);
        hash_axis_source(&mut h, &series.x);
        hash_axis_source(&mut h, &series.y);
        hash_axis_source(&mut h, &series.z);
        hash_color_source(&mut h, &series.color);
        for axis in [&series.x, &series.y, &series.z] {
            if let Axis3DSource::Trace(t) = axis {
                referenced.push(t.clone());
            }
        }
        if let Color3DSource::Trace(t) = &series.color {
            referenced.push(t.clone());
        }
        if let Color3DSource::Expression(expr) = &series.color {
            if let Ok(ast) = crate::data::expr::parse(expr) {
                crate::data::scene3d::spatial_dependency_traces(&ast, traces, &mut referenced);
            }
        }
    }
    referenced.sort();
    referenced.dedup();
    for name in referenced {
        if let Some(group) = traces.vectors.group(&name) {
            // A group base usually has no scalar trace data of its own. Expand
            // it here so streaming any element invalidates the XYZ scene cache.
            match group.shape {
                crate::data::vector::VectorShape::Vector(n) => {
                    0u8.hash(&mut h);
                    n.hash(&mut h);
                }
                crate::data::vector::VectorShape::Matrix { rows, cols } => {
                    1u8.hash(&mut h);
                    rows.hash(&mut h);
                    cols.hash(&mut h);
                }
            }
            for element in &group.elements {
                hash_trace_state(&mut h, traces, element, data.paused);
            }
        } else {
            hash_trace_state(&mut h, traces, &name, data.paused);
        }
    }
    h.finish()
}

fn padded_bounds(bounds: Option<([f64; 3], [f64; 3])>) -> ([f64; 3], [f64; 3]) {
    let (mut min, mut max) = bounds.unwrap_or(([-1.0; 3], [1.0; 3]));
    for i in 0..3 {
        if !min[i].is_finite() || !max[i].is_finite() || min[i] >= max[i] {
            let c = if min[i].is_finite() { min[i] } else { 0.0 };
            min[i] = c - 0.5;
            max[i] = c + 0.5;
        }
        let pad = (max[i] - min[i]) * 0.04;
        min[i] -= pad;
        max[i] += pad;
    }
    (min, max)
}

#[inline]
fn smooth_range(prev: (f64, f64), target: (f64, f64), dt: f32) -> (f64, f64) {
    if !target.0.is_finite() || !target.1.is_finite() {
        return prev;
    }
    let target = if target.1 <= target.0 {
        let c = target.0;
        let pad = if c.abs() > 1.0 { c.abs() * 0.05 } else { 0.5 };
        (c - pad, c + pad)
    } else {
        target
    };
    if !prev.0.is_finite() || !prev.1.is_finite() || prev.1 <= prev.0 {
        return target;
    }
    let pc = (prev.0 + prev.1) * 0.5;
    let ph = (prev.1 - prev.0) * 0.5;
    let tc = (target.0 + target.1) * 0.5;
    let th = (target.1 - target.0) * 0.5;
    if th <= 1e-12 {
        return target;
    }

    // Center follows quickly enough for rolling time surfaces. Growing the
    // half-span is fast so new extrema are not clipped visually; shrinking is
    // deliberately slow because per-chunk extrema jitter is the dominant
    // source of autofit flicker in streamed XYZ plots.
    let center_alpha = 1.0 - (-6.0 * dt).exp();
    let half_alpha = if th > ph {
        1.0 - (-12.0 * dt).exp()
    } else {
        1.0 - (-1.6 * dt).exp()
    };
    let mut c = pc + (tc - pc) * center_alpha as f64;
    let mut h = ph + (th - ph) * half_alpha as f64;

    // Small deadbands avoid endless sub-pixel normalization drift.
    if (tc - c).abs() < th * 0.0008 {
        c = tc;
    }
    if (th - h).abs() < th * 0.0008 {
        h = th;
    }
    (c - h, c + h)
}

fn stabilized_xyz_bounds(
    data: &mut ScopeData,
    target: Option<([f64; 3], [f64; 3])>,
    dt: f32,
) -> Option<([f64; 3], [f64; 3])> {
    let target = target?;
    let previous = data.xyz_stable_bounds.unwrap_or(target);
    let mut out = target;
    for axis in 0..3 {
        let axis_settings = match axis {
            0 => &data.x_axis,
            1 => &data.y_axis,
            _ => &data.z_axis,
        };
        let range = if axis_settings.auto_fit {
            smooth_range(
                (previous.0[axis], previous.1[axis]),
                (target.0[axis], target.1[axis]),
                dt,
            )
        } else {
            (target.0[axis], target.1[axis])
        };
        out.0[axis] = range.0;
        out.1[axis] = range.1;
    }
    data.xyz_stable_bounds = Some(out);
    Some(out)
}

fn stabilized_color_bounds(
    data: &mut ScopeData,
    target: Option<(f64, f64)>,
    dt: f32,
) -> Option<(f64, f64)> {
    let target = target?;
    let previous = data.xyz_stable_color_bounds.unwrap_or(target);
    let out = smooth_range(previous, target, dt);
    data.xyz_stable_color_bounds = Some(out);
    Some(out)
}

fn mesh_index_topology(rows: usize, cols: usize) -> Vec<u32> {
    let mut indices = Vec::with_capacity((rows - 1) * (cols - 1) * 6);
    for r in 0..rows - 1 {
        for c in 0..cols - 1 {
            let i00 = (r * cols + c) as u32;
            let i01 = i00 + 1;
            let i10 = i00 + cols as u32;
            let i11 = i10 + 1;
            indices.extend_from_slice(&[i00, i10, i01, i01, i10, i11]);
        }
    }
    indices
}

#[inline]
fn push_vertex(mesh: &mut Mesh, pos: egui::Pos2, color: egui::Color32) -> u32 {
    let idx = mesh.vertices.len() as u32;
    mesh.vertices.push(Vertex {
        pos,
        uv: WHITE_UV,
        color,
    });
    idx
}

fn push_line_segment(
    mesh: &mut Mesh,
    a: Projected,
    b: Projected,
    ca: egui::Color32,
    cb: egui::Color32,
    width: f32,
) {
    let delta = b.pos - a.pos;
    let len2 = delta.x * delta.x + delta.y * delta.y;
    if len2 <= 1e-8 {
        return;
    }
    let inv_len = 1.0 / len2.sqrt();
    let n = egui::vec2(-delta.y * inv_len, delta.x * inv_len) * (width.max(0.5) * 0.5);
    let i0 = push_vertex(mesh, a.pos + n, ca);
    let i1 = push_vertex(mesh, a.pos - n, ca);
    let i2 = push_vertex(mesh, b.pos - n, cb);
    let i3 = push_vertex(mesh, b.pos + n, cb);
    mesh.indices.extend_from_slice(&[i0, i1, i2, i0, i2, i3]);
}

fn faded_color(
    color: egui::Color32,
    time: f64,
    latest_time: Option<f64>,
    fade_seconds: f64,
) -> egui::Color32 {
    if fade_seconds <= 0.0 || !time.is_finite() {
        return color;
    }
    let Some(latest) = latest_time else {
        return color;
    };
    let age = (latest - time).max(0.0);
    if age >= fade_seconds {
        return egui::Color32::TRANSPARENT;
    }
    let scale = (1.0 - age / fade_seconds).clamp(0.0, 1.0) as f32;
    let alpha = (f32::from(color.a()) * scale).round().clamp(0.0, 255.0) as u8;
    egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

#[allow(clippy::too_many_arguments)]
fn append_projected_polyline(
    mesh: &mut Mesh,
    positions: &[[f64; 3]],
    color_values: &[f64],
    time_values: &[f64],
    latest_time: Option<f64>,
    fade_seconds: f64,
    projector: &Projector,
    color_axis: &crate::data::scene3d::ColorAxisSettings,
    fixed_color: egui::Color32,
    width: f32,
    stride: usize,
) {
    let scalar_colors = !color_values.is_empty();
    let mut prev: Option<(Projected, egui::Color32)> = None;
    // Never stride-decimate a polyline containing explicit break sentinels:
    // skipping the sentinel would reconnect the two sides of a deliberate
    // multi-axis hole. Ordinary continuous lines keep the performance stride.
    let stride = if positions.iter().any(|p| !p.iter().all(|v| v.is_finite())) {
        1
    } else {
        stride.max(1)
    };
    let include_last = !positions.is_empty() && !(positions.len() - 1).is_multiple_of(stride);
    let indices = (0..positions.len())
        .step_by(stride)
        .chain(std::iter::once(positions.len().saturating_sub(1)).filter(move |_| include_last));
    for i in indices {
        let p = positions[i];
        if !p.iter().all(|v| v.is_finite()) {
            prev = None;
            continue;
        }
        let pr = projector.project(p);
        let base_color = if scalar_colors {
            color_values
                .get(i)
                .and_then(|v| normalize_color_value(*v, color_axis))
                .map(|x| sample_colormap(color_axis.colormap, x))
                .unwrap_or(fixed_color)
        } else {
            fixed_color
        };
        let color = time_values.get(i).copied().map_or(base_color, |time| {
            faded_color(base_color, time, latest_time, fade_seconds)
        });
        if color.a() == 0 {
            prev = None;
            continue;
        }
        if let Some((pa, ca)) = prev {
            push_line_segment(mesh, pa, pr, ca, color, width.max(0.7));
        }
        prev = Some((pr, color));
    }
}

fn surface_mesh(
    surface: &crate::data::scene3d::SurfaceInstance3D,
    projector: &Projector,
    color_axis: &crate::data::scene3d::ColorAxisSettings,
    latest_time: Option<f64>,
    fade_seconds: f64,
) -> Mesh {
    let topology = mesh_index_topology(surface.rows, surface.cols);
    let mut projected = Vec::with_capacity(surface.positions.len());
    let mut vertices = Vec::with_capacity(surface.positions.len());
    for (i, p) in surface.positions.iter().copied().enumerate() {
        if p.iter().all(|v| v.is_finite()) {
            let pr = projector.project(p);
            projected.push(Some(pr));
            let scalar = surface.color_values.get(i).copied().unwrap_or(f64::NAN);
            let base_color = normalize_color_value(scalar, color_axis)
                .map(|x| sample_colormap(color_axis.colormap, x))
                .unwrap_or(egui::Color32::from_rgb(100, 140, 190));
            let color = surface
                .time_values
                .get(i)
                .copied()
                .map_or(base_color, |time| {
                    faded_color(base_color, time, latest_time, fade_seconds)
                });
            vertices.push(Vertex {
                pos: pr.pos,
                uv: WHITE_UV,
                color,
            });
        } else {
            projected.push(None);
            vertices.push(Vertex::default());
        }
    }

    let mut tris: Vec<(f32, u32, u32, u32)> = Vec::with_capacity(topology.len() / 3);
    for tri in topology.as_chunks::<3>().0 {
        let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let (Some(pa), Some(pb), Some(pc)) = (projected[a], projected[b], projected[c]) else {
            continue;
        };
        let depth = (pa.depth + pb.depth + pc.depth) / 3.0;
        tris.push((depth, tri[0], tri[1], tri[2]));
    }
    // Painter's algorithm: far to near. This is approximate for intersecting
    // geometry but cheap and robust for height-field-like live surfaces.
    tris.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut mesh = Mesh {
        vertices,
        ..Default::default()
    };
    mesh.indices.reserve(tris.len() * 3);
    for (_, a, b, c) in tris {
        mesh.indices.extend_from_slice(&[a, b, c]);
    }
    mesh
}

fn draw_axes(
    painter: &egui::Painter,
    projector: &Projector,
    font: egui::FontId,
    text_color: egui::Color32,
    show_grid: bool,
) {
    let corners = [
        [-1.0f64, -1.0, -1.0],
        [1.0, -1.0, -1.0],
        [1.0, 1.0, -1.0],
        [-1.0, 1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, 1.0],
        [-1.0, 1.0, 1.0],
    ];
    let edges = [
        (0, 1),
        (1, 2),
        (2, 3),
        (3, 0),
        (4, 5),
        (5, 6),
        (6, 7),
        (7, 4),
        (0, 4),
        (1, 5),
        (2, 6),
        (3, 7),
    ];
    let projected: Vec<_> = corners.map(|p| projector.project_normalized(p)).to_vec();
    let edge_color = egui::Color32::from_gray(95);
    for (a, b) in edges {
        painter.line_segment(
            [projected[a].pos, projected[b].pos],
            egui::Stroke::new(1.15, edge_color),
        );
    }

    // Faint lattice on the bounding-box faces. Drawing all six faces keeps
    // the grid useful while orbiting; because this renderer is orthographic
    // and has no depth buffer, the low alpha avoids overpowering the data.
    if show_grid {
        const DIVISIONS: usize = 4;
        let grid_color = egui::Color32::from_rgba_unmultiplied(130, 130, 130, 34);
        for fixed_axis in 0..3 {
            let a_axis = (fixed_axis + 1) % 3;
            let b_axis = (fixed_axis + 2) % 3;
            for fixed_sign in [-1.0f64, 1.0] {
                for i in 1..DIVISIONS {
                    let v = -1.0 + 2.0 * i as f64 / DIVISIONS as f64;
                    for family in 0..2 {
                        let mut p0 = [0.0f64; 3];
                        let mut p1 = [0.0f64; 3];
                        p0[fixed_axis] = fixed_sign;
                        p1[fixed_axis] = fixed_sign;
                        if family == 0 {
                            // Constant a-coordinate, sweep across b.
                            p0[a_axis] = v;
                            p1[a_axis] = v;
                            p0[b_axis] = -1.0;
                            p1[b_axis] = 1.0;
                        } else {
                            // Constant b-coordinate, sweep across a.
                            p0[b_axis] = v;
                            p1[b_axis] = v;
                            p0[a_axis] = -1.0;
                            p1[a_axis] = 1.0;
                        }
                        let q0 = projector.project_normalized(p0);
                        let q1 = projector.project_normalized(p1);
                        painter.line_segment([q0.pos, q1.pos], egui::Stroke::new(0.7, grid_color));
                    }
                }
            }
        }
    }

    // Colored canonical axis directions through the cube center.
    let axes = [
        (
            [1.0f64, 0.0, 0.0],
            egui::Color32::from_rgb(230, 80, 80),
            "X",
        ),
        (
            [0.0f64, 1.0, 0.0],
            egui::Color32::from_rgb(90, 210, 100),
            "Y",
        ),
        (
            [0.0f64, 0.0, 1.0],
            egui::Color32::from_rgb(90, 145, 240),
            "Z",
        ),
    ];
    for (dir, color, label) in axes {
        let a = projector.project_normalized([-dir[0], -dir[1], -dir[2]]);
        let b = projector.project_normalized(dir);
        painter.line_segment([a.pos, b.pos], egui::Stroke::new(1.7, color));
        painter.text(
            b.pos + egui::vec2(5.0, -5.0),
            egui::Align2::LEFT_CENTER,
            label,
            font.clone(),
            color,
        );
    }
    let _ = text_color;
}

fn nearest_scene_point(
    scene: &Scene3D,
    projector: &Projector,
    screen_pos: egui::Pos2,
    max_radius_px: f32,
) -> Option<[f64; 3]> {
    let mut best = None;
    let mut best_d2 = max_radius_px * max_radius_px;
    let mut visit = |p: [f64; 3]| {
        if !p.iter().all(|v| v.is_finite()) {
            return;
        }
        let q = projector.project(p);
        let d = q.pos - screen_pos;
        let d2 = d.x * d.x + d.y * d.y;
        if d2 < best_d2 {
            best_d2 = d2;
            best = Some(p);
        }
    };
    for line in &scene.lines {
        for &p in &line.positions {
            visit(p);
        }
    }
    for surface in &scene.surfaces {
        for &p in &surface.positions {
            visit(p);
        }
    }
    best
}

fn emit_xyz_click(
    event_ctrl: Option<&crate::events::EventController>,
    data: &ScopeData,
    screen_pos: egui::Pos2,
    paused_kind: Option<crate::events::EventKind>,
) {
    let Some(ctrl) = event_ctrl else {
        return;
    };
    let mut kinds = crate::events::EventKind::CLICK;
    if let Some(kind) = paused_kind {
        kinds |= kind;
    }
    let mut evt = crate::events::PlotEvent::new(kinds);
    evt.click = Some(crate::events::ClickMeta {
        screen_pos: Some(crate::events::ScreenPos {
            x: screen_pos.x,
            y: screen_pos.y,
        }),
        plot_pos: data
            .clicked_point
            .map(|p| crate::events::PlotPos { x: p[0], y: p[1] }),
        trace: None,
        scope_id: Some(data.id),
    });
    if paused_kind.is_some() {
        evt.pause = Some(crate::events::PauseMeta {
            scope_id: Some(data.id),
        });
    }
    ctrl.emit_filtered(evt);
}

/// Apply 2D-compatible click semantics to the XYZ renderer. Geometry picking
/// uses the nearest projected scene vertex within a small screen-space radius;
/// otherwise the central XY plane is used as a well-defined inverse-projection
/// fallback. Returns a pause propagation request when pausing was caused by an
/// armed measurement/marker click.
fn handle_xyz_click(
    response: &egui::Response,
    data: &mut ScopeData,
    traces: &mut TracesCollection,
    event_ctrl: Option<&crate::events::EventController>,
    picked_point: Option<[f64; 3]>,
) -> Option<bool> {
    if response.double_clicked() {
        return None;
    }
    if !response.clicked() {
        return None;
    }
    let screen_pos = response.interact_pointer_pos()?;

    let capture = |data: &mut ScopeData| {
        if let Some(p) = picked_point {
            data.clicked_point = Some([p[0], p[1]]);
            data.clicked_point3d = Some(p);
            data.clicked_screen_pos = Some([screen_pos.x, screen_pos.y]);
        }
    };

    if data.measurement_active {
        let was_paused = data.paused;
        if !was_paused {
            data.paused = true;
            traces.take_snapshot();
        }
        capture(data);
        emit_xyz_click(
            event_ctrl,
            data,
            screen_pos,
            (!was_paused).then_some(crate::events::EventKind::PAUSE),
        );
        return (!was_paused).then_some(true);
    }

    if data.pause_on_click {
        let now_paused = !data.paused;
        data.paused = now_paused;
        if now_paused {
            traces.take_snapshot();
        }
        capture(data);
        emit_xyz_click(
            event_ctrl,
            data,
            screen_pos,
            Some(if now_paused {
                crate::events::EventKind::PAUSE
            } else {
                crate::events::EventKind::RESUME
            }),
        );
    } else {
        emit_xyz_click(event_ctrl, data, screen_pos, None);
    }
    None
}

fn draw_colorbar(
    painter: &egui::Painter,
    rect: egui::Rect,
    color_axis: &crate::data::scene3d::ColorAxisSettings,
    font: egui::FontId,
    text_color: egui::Color32,
) {
    if !color_axis.enabled {
        return;
    }
    let bar = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 28.0, rect.top() + 34.0),
        egui::vec2(10.0, (rect.height() * 0.45).clamp(70.0, 180.0)),
    );
    let steps = 48;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        // t=1 at the top.
        let y0 = bar.bottom() - t1 * bar.height();
        let y1 = bar.bottom() - t0 * bar.height();
        painter.rect_filled(
            egui::Rect::from_x_y_ranges(bar.x_range(), y0..=y1),
            0.0,
            sample_colormap(color_axis.colormap, t0),
        );
    }
    painter.rect_stroke(
        bar,
        0.0,
        egui::Stroke::new(1.0, text_color),
        egui::StrokeKind::Inside,
    );
    painter.text(
        egui::pos2(bar.left() - 4.0, bar.top()),
        egui::Align2::RIGHT_CENTER,
        format!("{:.3}", color_axis.bounds.1),
        font.clone(),
        text_color,
    );
    painter.text(
        egui::pos2(bar.left() - 4.0, bar.bottom()),
        egui::Align2::RIGHT_CENTER,
        format!("{:.3}", color_axis.bounds.0),
        font,
        text_color,
    );
}

/// Render an XYZ scope into `ui`. This is intentionally independent from
/// egui_plot: egui_plot is a 2D plot widget and its pan/zoom/data model does
/// not generalize cleanly to orbiting 3D scenes.
pub fn render_xyz_scope(
    ui: &mut egui::Ui,
    data: &mut ScopeData,
    traces: &mut TracesCollection,
    draw_overlays: &mut OverlayDrawer<'_>,
    event_ctrl: Option<&crate::events::EventController>,
) -> XyzRenderOutput {
    let desired = egui::vec2(
        ui.available_width().max(100.0),
        ui.available_height().max(180.0),
    );
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::click_and_drag());
    data.last_plot_screen_rect = Some([rect.left(), rect.top(), rect.right(), rect.bottom()]);
    data.last_axes_screen_rect = data.last_plot_screen_rect;
    data.rendered_this_frame = true;
    data.clicked_point = None;
    data.clicked_point3d = None;
    data.clicked_screen_pos = None;

    // Orbit/zoom interaction. Camera motion deliberately does not invalidate
    // the scene cache; only data or structural definitions do.
    if response.dragged_by(egui::PointerButton::Primary) {
        let d = response.drag_delta();
        data.camera3d.yaw += d.x * 0.010;
        data.camera3d.pitch = (data.camera3d.pitch + d.y * 0.010).clamp(-1.45, 1.45);
    }
    let scroll = response.ctx.input(|i| i.smooth_scroll_delta.y);
    if response.hovered() && scroll != 0.0 {
        data.camera3d.zoom = (data.camera3d.zoom * (1.0 + scroll * 0.001)).clamp(0.05, 40.0);
    }
    if response.double_clicked() {
        data.fit_xyz_view();
    }

    data.enforce_xy_time_axis();

    let revision = scene_revision(data, traces);
    let cache_valid = data
        .scene3d_cache
        .as_ref()
        .is_some_and(|(key, _)| *key == revision);
    if !cache_valid {
        // Apply the global line-point budget already at scene construction,
        // not only during tessellation. This avoids materializing hundreds of
        // thousands of XYZ triples for long windows that would later be
        // stride-decimated to sub-pixel segments anyway. At the target workload
        // (50 series × 1 kHz over a one-second window) no reduction occurs.
        const SCENE_LINE_POINT_BUDGET: usize = 60_000;
        let configured_points: usize = data
            .xyz_series
            .iter()
            .map(|series| series.max_render_points)
            .sum();
        let mut adjusted_bindings;
        let bindings = if configured_points > SCENE_LINE_POINT_BUDGET && !data.xyz_series.is_empty()
        {
            let per_series = (SCENE_LINE_POINT_BUDGET / data.xyz_series.len()).max(64);
            adjusted_bindings = data.xyz_series.clone();
            for series in &mut adjusted_bindings {
                series.max_render_points = series.max_render_points.min(per_series);
            }
            &adjusted_bindings
        } else {
            &data.xyz_series
        };
        let time_window = data.scope_type.is_xy_time().then_some(data.time_window);
        let scene = build_scene_with_time_window(bindings, traces, data.paused, time_window);
        data.scene3d_cache = Some((revision, scene));
    }
    let dt = ui.ctx().input(|i| i.stable_dt).clamp(1.0 / 240.0, 0.25);
    let (scene_bounds_target, scene_color_target, scene_latest_time) = {
        let scene: &Scene3D = &data.scene3d_cache.as_ref().unwrap().1;
        (scene.bounds, scene.color_bounds, scene.latest_time)
    };
    let mut stable_bounds = stabilized_xyz_bounds(data, scene_bounds_target, dt);
    if data.scope_type.is_xy_time() {
        if let (Some(stable), Some(latest)) = (stable_bounds.as_mut(), scene_latest_time) {
            // A time scope's horizontal axis is not a spatial quantity whose
            // noisy extrema need smoothing. Pin it exactly to the configured
            // rolling window; otherwise the exponential XYZ smoothing lags
            // behind live data and clips new samples near the right edge.
            let window = data.time_window.max(1e-9);
            stable.0[0] = latest - window;
            stable.1[0] = latest;
        }
    }

    // Mirror auto-fitted scene bounds back into the axis settings. Besides
    // making the numeric controls meaningful, this lets users disable auto-fit
    // and immediately edit from the current range instead of the 0..1 default.
    if let Some(stable) = stable_bounds {
        for axis_index in 0..3 {
            let lo = stable.0[axis_index];
            let hi = stable.1[axis_index];
            if lo.is_finite() && hi.is_finite() && hi > lo {
                let axis = match axis_index {
                    0 => &mut data.x_axis,
                    1 => &mut data.y_axis,
                    _ => &mut data.z_axis,
                };
                if axis.auto_fit {
                    axis.bounds = (lo, hi);
                }
            }
        }
    }

    if data.color_axis.auto_fit {
        if let Some((mut lo, mut hi)) = stabilized_color_bounds(data, scene_color_target, dt) {
            if (hi - lo).abs() <= 1e-12 {
                let pad = if lo.abs() > 1.0 { lo.abs() * 0.05 } else { 0.5 };
                lo -= pad;
                hi += pad;
            }
            if hi > lo {
                data.color_axis.bounds = (lo, hi);
            }
        }
    }

    let scene: &Scene3D = &data.scene3d_cache.as_ref().unwrap().1;
    let painter = ui.painter().with_clip_rect(rect);
    let bg = ui.visuals().extreme_bg_color;
    painter.rect_filled(rect, 4.0, bg);
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );

    let font = egui::FontId::proportional(11.0);
    let text_color = ui.visuals().text_color();

    let scene_empty = scene.lines.is_empty() && scene.surfaces.is_empty();

    let mut raw_bounds = scene_bounds_target.unwrap_or(([-1.0; 3], [1.0; 3]));
    if let Some(stable) = stable_bounds {
        raw_bounds = stable;
    }
    // Manual axis bounds are honored when auto-fit is disabled. Camera zoom
    // remains independent of this data-space normalization choice.
    for (i, axis_settings) in [&data.x_axis, &data.y_axis, &data.z_axis]
        .iter()
        .enumerate()
    {
        if !axis_settings.auto_fit
            && axis_settings.bounds.0.is_finite()
            && axis_settings.bounds.1.is_finite()
            && axis_settings.bounds.1 > axis_settings.bounds.0
        {
            raw_bounds.0[i] = axis_settings.bounds.0;
            raw_bounds.1[i] = axis_settings.bounds.1;
        }
    }
    let mut bounds = padded_bounds(Some(raw_bounds));
    if data.scope_type.is_xy_time() {
        // Spatial axes receive a small visual margin, but the fixed time axis
        // is semantic: its displayed normalized range must remain exactly the
        // configured/manual time window rather than an implicitly widened one.
        bounds.0[0] = raw_bounds.0[0];
        bounds.1[0] = raw_bounds.1[0];
    }
    let projector = Projector::new(
        bounds,
        data.camera3d.center,
        rect.shrink2(egui::vec2(18.0, 18.0)),
        data.camera3d.zoom,
        data.camera3d.yaw,
        data.camera3d.pitch,
    );

    let click_pick = if response.clicked() {
        response.interact_pointer_pos().map(|pos| {
            nearest_scene_point(scene, &projector, pos, 28.0)
                .unwrap_or_else(|| projector.unproject_xy_plane(pos))
        })
    } else {
        None
    };

    draw_axes(
        &painter,
        &projector,
        font.clone(),
        text_color,
        data.show_grid,
    );

    // Numeric axis ranges. The cube itself is normalized per-axis, so these
    // labels are the only place where physical units/scales are shown.
    let x_range = (bounds.1[0] - bounds.0[0]).abs();
    let y_range = (bounds.1[1] - bounds.0[1]).abs();
    let z_range = (bounds.1[2] - bounds.0[2]).abs();
    let range_text = format!(
        "X [{}, {}]   Y [{}, {}]   Z [{}, {}]",
        data.x_axis.format_value(bounds.0[0], Some(x_range)),
        data.x_axis.format_value(bounds.1[0], Some(x_range)),
        data.y_axis.format_value(bounds.0[1], Some(y_range)),
        data.y_axis.format_value(bounds.1[1], Some(y_range)),
        data.z_axis.format_value(bounds.0[2], Some(z_range)),
        data.z_axis.format_value(bounds.1[2], Some(z_range)),
    );
    painter.text(
        egui::pos2(rect.right() - 8.0, rect.top() + 8.0),
        egui::Align2::RIGHT_TOP,
        range_text,
        font.clone(),
        text_color,
    );

    // Surfaces first, then lines. A full depth buffer is outside the scope of
    // the epaint MVP; surface triangles are internally depth-sorted.
    for surface in &scene.surfaces {
        match surface.geometry {
            SurfaceGeometry3D::Mesh => {
                let mesh = surface_mesh(
                    surface,
                    &projector,
                    &data.color_axis,
                    scene.latest_time,
                    data.x_axis.fade_seconds,
                );
                if !mesh.indices.is_empty() {
                    painter.add(egui::Shape::mesh(mesh));
                }
            }
            SurfaceGeometry3D::RowLines => {
                let mut mesh = Mesh::default();
                mesh.vertices
                    .reserve(surface.positions.len().saturating_sub(surface.rows) * 4);
                mesh.indices
                    .reserve(surface.positions.len().saturating_sub(surface.rows) * 6);
                for row in 0..surface.rows {
                    let start = row * surface.cols;
                    let end = (start + surface.cols).min(surface.positions.len());
                    append_projected_polyline(
                        &mut mesh,
                        &surface.positions[start..end],
                        &surface.color_values[start..end],
                        if surface.time_values.len() == surface.positions.len() {
                            &surface.time_values[start..end]
                        } else {
                            &[]
                        },
                        scene.latest_time,
                        data.x_axis.fade_seconds,
                        &projector,
                        &data.color_axis,
                        egui::Color32::from_rgb(100, 170, 240),
                        1.5,
                        1,
                    );
                }
                if !mesh.indices.is_empty() {
                    painter.add(egui::Shape::mesh(mesh));
                }
            }
        }
    }

    // Global tessellation budget. Fifty 1 kHz traces over a one-second window
    // need exactly 50k segments and therefore pass through un-decimated; much
    // longer windows are stride-decimated in screen space instead of producing
    // hundreds of thousands of sub-pixel triangles every repaint.
    let total_line_points: usize = scene.lines.iter().map(|l| l.positions.len()).sum();
    const LINE_VERTEX_SEGMENT_BUDGET: usize = 60_000;
    let line_stride = if total_line_points > LINE_VERTEX_SEGMENT_BUDGET {
        total_line_points.div_ceil(LINE_VERTEX_SEGMENT_BUDGET)
    } else {
        1
    };

    for line in &scene.lines {
        let mut mesh = Mesh::default();
        let n = line.positions.len();
        mesh.vertices.reserve(n.saturating_sub(1) * 4);
        mesh.indices.reserve(n.saturating_sub(1) * 6);
        append_projected_polyline(
            &mut mesh,
            &line.positions,
            &line.color_values,
            &line.time_values,
            scene.latest_time,
            data.x_axis.fade_seconds,
            &projector,
            &data.color_axis,
            line.look.color,
            line.look.width,
            line_stride,
        );
        if !mesh.indices.is_empty() {
            painter.add(egui::Shape::mesh(mesh));
        }
    }

    // Panel overlays. Measurement/marker panels use the PlotBackend `*3d`
    // extension points; unrelated 2D overlay items are deliberately inert in
    // this backend because they have no well-defined 3D meaning.
    let mut overlay_entries = Vec::new();
    {
        let mut backend = XyzPlotBackend {
            ui,
            response: &response,
            projector: &projector,
            rect,
            bounds: egui_plot::PlotBounds::from_min_max(
                [raw_bounds.0[0], raw_bounds.0[1]],
                [raw_bounds.1[0], raw_bounds.1[1]],
            ),
        };
        draw_overlays(&mut backend, data, traces, &mut overlay_entries);
    }

    let scene_has_color_bounds = scene.color_bounds.is_some();

    // Interactive legend. This reuses the normal scope legend overlay so XYZ
    // rows behave like XY rows: click toggles visibility and Alt-click
    // isolates. Series/surface visibility is authoritative on their
    // definitions; measurement/marker overlay ids use `legend_hidden_items`.
    if data.show_legend && !data.force_hide_legend {
        let mut legend_entries = Vec::new();
        for (idx, series) in data.xyz_series.iter().enumerate() {
            legend_entries.push(crate::panels::scope_legend::LegendEntryData {
                id: crate::panels::scope_legend::xyz_series_item_id(idx),
                label: crate::data::scene3d::xyz_series_label(series),
                color: series.look.color,
                member_ids: Vec::new(),
                parent: None,
            });
        }
        legend_entries.extend(overlay_entries.iter().cloned());

        let entry_count = legend_entries.len();
        let legend_result =
            crate::panels::scope_legend::render_scope_legend(
                ui,
                rect,
                data.legend_position,
                &legend_entries,
                data.id,
                |id| {
                    if let Some((idx, _)) = data.xyz_series.iter().enumerate().find(|(idx, _)| {
                        crate::panels::scope_legend::xyz_series_item_id(*idx) == *id
                    }) {
                        return !data.xyz_series[idx].visible;
                    }
                    data.legend_hidden_items.contains(id)
                },
            );

        if let Some(mut result) = legend_result {
            if let Some(hovered_id) = result.hovered_item {
                let secondary = ui.input(|i| i.pointer.secondary_clicked());
                let pointer_pos = ui.input(|i| {
                    i.pointer
                        .latest_pos()
                        .or_else(|| i.pointer.hover_pos())
                        .or_else(|| i.pointer.interact_pos())
                });
                let inside_legend = result
                    .rect
                    .zip(pointer_pos)
                    .is_some_and(|(rect, pos)| rect.contains(pos));
                if secondary && inside_legend {
                    let mut hidden: std::collections::HashSet<_> =
                        result.hidden_items.iter().copied().collect();
                    crate::panels::scope_legend::isolate_legend_entry(
                        &legend_entries,
                        hovered_id,
                        &mut hidden,
                    );
                    result.hidden_items = hidden.into_iter().collect();
                }
            }
            let mut changed = false;
            for (idx, series) in data.xyz_series.iter_mut().enumerate() {
                let visible = !result
                    .hidden_items
                    .contains(&crate::panels::scope_legend::xyz_series_item_id(idx));
                if series.visible != visible {
                    series.visible = visible;
                    changed = true;
                }
            }
            if changed {
                data.scene3d_cache = None;
                ui.ctx().request_repaint();
            }
            data.legend_hidden_items = result.hidden_items.iter().copied().collect();
            data.legend_overlay_rect = result
                .rect
                .map(|r| [r.left(), r.top(), r.right(), r.bottom()]);
            data.legend_entry_count = entry_count;
        } else {
            data.legend_overlay_rect = None;
            data.legend_entry_count = 0;
        }
    } else {
        data.legend_overlay_rect = None;
        data.legend_entry_count = 0;
    }

    if scene_empty {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No visible 3D data — enable a row in the legend or configure XYZ rows in scope settings",
            egui::FontId::proportional(13.0),
            text_color,
        );
    }

    if data.color_axis.enabled && scene_has_color_bounds {
        draw_colorbar(&painter, rect, &data.color_axis, font, text_color);
    }

    data.last_plot_bounds = Some((
        [raw_bounds.0[0], raw_bounds.1[0]],
        [raw_bounds.0[1], raw_bounds.1[1]],
    ));
    let pause_change = handle_xyz_click(&response, data, traces, event_ctrl, click_pick);
    XyzRenderOutput {
        response,
        pause_change,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_has_expected_triangle_count() {
        let idx = mesh_index_topology(4, 5);
        assert_eq!(idx.len(), 3 * 2 * 3 * 4);
        assert!(idx.iter().all(|i| (*i as usize) < 20));
    }

    #[test]
    fn projector_is_finite_for_unit_cube() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        let p = Projector::new(([-1.0; 3], [1.0; 3]), None, rect, 1.0, -0.7, 0.5);
        let q = p.project([0.3, -0.2, 0.8]);
        assert!(q.pos.x.is_finite() && q.pos.y.is_finite() && q.depth.is_finite());
    }

    #[test]
    fn normalized_cube_matches_data_bounds_away_from_origin() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        let projector = Projector::new(
            ([10.0, 100.0, -5.0], [20.0, 200.0, 5.0]),
            None,
            rect,
            1.0,
            -0.7,
            0.5,
        );
        let data_corner = projector.project([10.0, 100.0, -5.0]);
        let cube_corner = projector.project_normalized([-1.0, -1.0, -1.0]);
        assert!((data_corner.pos.x - cube_corner.pos.x).abs() < 1e-4);
        assert!((data_corner.pos.y - cube_corner.pos.y).abs() < 1e-4);
    }

    #[test]
    fn strided_polyline_mesh_preserves_endpoint() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        let projector = Projector::new(([-1.0; 3], [1.0; 3]), None, rect, 1.0, -0.7, 0.5);
        let positions: Vec<[f64; 3]> = (0..1_000)
            .map(|i| [i as f64 / 999.0 * 2.0 - 1.0, 0.0, 0.0])
            .collect();
        let mut mesh = Mesh::default();
        append_projected_polyline(
            &mut mesh,
            &positions,
            &[],
            &[],
            None,
            0.0,
            &projector,
            &crate::data::scene3d::ColorAxisSettings::default(),
            egui::Color32::WHITE,
            1.0,
            10,
        );
        // 0..990 plus endpoint 999 → 101 rendered points → 100 segments.
        assert_eq!(mesh.vertices.len(), 400);
        assert_eq!(mesh.indices.len(), 600);
    }

    #[test]
    fn tessellates_fifty_1khz_lines_within_cpu_budget() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 700.0));
        let projector = Projector::new(([-1.0; 3], [1.0; 3]), None, rect, 1.0, -0.7, 0.5);
        let color_axis = crate::data::scene3d::ColorAxisSettings::default();
        let positions: Vec<[f64; 3]> = (0..1_000)
            .map(|i| {
                let t = i as f64 / 999.0;
                [t * 2.0 - 1.0, (t * 20.0).sin(), (t * 20.0).cos()]
            })
            .collect();
        let start = std::time::Instant::now();
        let mut vertex_count = 0usize;
        for _series in 0..50 {
            let mut mesh = Mesh::default();
            mesh.vertices.reserve(999 * 4);
            mesh.indices.reserve(999 * 6);
            append_projected_polyline(
                &mut mesh,
                &positions,
                &[],
                &[],
                None,
                0.0,
                &projector,
                &color_axis,
                egui::Color32::WHITE,
                1.5,
                1,
            );
            vertex_count += mesh.vertices.len();
        }
        let elapsed = start.elapsed();
        assert_eq!(vertex_count, 50 * 999 * 4);
        // Generous debug-build regression guard. This is 49,950 segments /
        // 199,800 vertices, the exact one-second 50×1kHz workload.
        assert!(
            elapsed.as_secs_f64() < 2.0,
            "50×1kHz mesh tessellation too slow: {elapsed:?}"
        );
    }
    #[test]
    fn inverse_xy_plane_roundtrips_center_point() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 200.0));
        let projector = Projector::new(([-2.0; 3], [4.0; 3]), None, rect, 1.2, -0.7, 0.5);
        let center = [1.0, 1.0, 1.0];
        let projected = projector.project([1.0, 1.0, 1.0]);
        let unprojected = projector.unproject_xy_plane(projected.pos);
        assert!((unprojected[0] - center[0]).abs() < 1e-9);
        assert!((unprojected[1] - center[1]).abs() < 1e-9);
        assert!((unprojected[2] - center[2]).abs() < 1e-9);
    }

    #[test]
    fn smooth_range_expands_fast_and_shrinks_slowly() {
        let initial = (0.0, 1.0);
        let expanded = smooth_range(initial, (-1.0, 2.0), 1.0 / 60.0);
        assert!(
            expanded.0 < -0.05,
            "expansion should respond quickly: {expanded:?}"
        );
        assert!(expanded.1 > 1.05);

        let shrunk = smooth_range((-1.0, 2.0), (0.0, 1.0), 1.0 / 60.0);
        assert!(
            shrunk.0 < -0.95,
            "shrink should be heavily damped: {shrunk:?}"
        );
        assert!(shrunk.1 > 1.95);
    }

    #[test]
    fn nearest_scene_point_picks_projected_line_vertex() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 200.0));
        let projector = Projector::new(([-1.0; 3], [1.0; 3]), None, rect, 1.0, -0.7, 0.5);
        let target = [0.25f64, -0.5, 0.75];
        let scene = Scene3D {
            lines: vec![crate::data::scene3d::LineInstance3D {
                label: "line".to_string(),
                positions: vec![[-1.0, 0.0, 0.0], target, [1.0, 0.0, 0.0]],
                color_values: Vec::new(),
                time_values: Vec::new(),
                look: Default::default(),
            }],
            ..Default::default()
        };
        let screen = projector.project(target).pos;
        let picked = nearest_scene_point(&scene, &projector, screen, 5.0).unwrap();
        assert!((picked[0] - target[0]).abs() < 1e-9);
        assert!((picked[1] - target[1]).abs() < 1e-9);
        assert!((picked[2] - target[2]).abs() < 1e-9);
    }
}
