//! Lightweight CPU-side 3D renderer for XYZ scopes.
//!
//! The renderer uses egui meshes directly instead of creating one `Shape` per
//! line segment. This keeps memory contiguous and avoids the worst immediate-mode
//! allocation overhead for high-rate multi-trace workloads.

use crate::data::scene3d::{
    build_scene, normalize_color_value, sample_colormap, Axis3DSource, Color3DSource, Scene3D,
    SurfaceGeometry3D,
};
use crate::data::scope::ScopeData;
use crate::data::traces::{TraceRef, TracesCollection};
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

    #[inline]
    fn project(&self, p: [f32; 3]) -> Projected {
        let x = ((p[0] as f64 - self.center[0]) / self.half_extent[0]) as f32;
        let y = ((p[1] as f64 - self.center[1]) / self.half_extent[1]) as f32;
        let z = ((p[2] as f64 - self.center[2]) / self.half_extent[2]) as f32;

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
}

fn hash_axis_source(hasher: &mut DefaultHasher, axis: &Axis3DSource) {
    match axis {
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
    data.xyz_series.len().hash(&mut h);
    let mut referenced = Vec::<TraceRef>::new();
    for series in &data.xyz_series {
        series.visible.hash(&mut h);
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
    data.surfaces3d.len().hash(&mut h);
    for surface in &data.surfaces3d {
        surface.name.hash(&mut h);
        surface.x_expr.hash(&mut h);
        surface.y_expr.hash(&mut h);
        surface.z_expr.hash(&mut h);
        surface.color_expr.hash(&mut h);
        surface.rows.hash(&mut h);
        surface.cols.hash(&mut h);
        surface.u_range.0.to_bits().hash(&mut h);
        surface.u_range.1.to_bits().hash(&mut h);
        surface.v_range.0.to_bits().hash(&mut h);
        surface.v_range.1.to_bits().hash(&mut h);
        surface.time_window.to_bits().hash(&mut h);
        surface.visible.hash(&mut h);
        std::mem::discriminant(&surface.time_mode).hash(&mut h);
        std::mem::discriminant(&surface.geometry).hash(&mut h);
        for expr in [
            &surface.x_expr,
            &surface.y_expr,
            &surface.z_expr,
            &surface.color_expr,
        ] {
            if !expr.trim().is_empty() {
                if let Ok(ast) = crate::data::expr::parse(expr) {
                    crate::data::scene3d::spatial_dependency_traces(&ast, traces, &mut referenced);
                }
            }
        }
    }
    referenced.sort();
    referenced.dedup();
    for name in referenced {
        hash_trace_state(&mut h, traces, &name, data.paused);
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

#[allow(clippy::too_many_arguments)]
fn append_projected_polyline(
    mesh: &mut Mesh,
    positions: &[[f32; 3]],
    color_values: &[f32],
    projector: &Projector,
    color_axis: &crate::data::scene3d::ColorAxisSettings,
    fixed_color: egui::Color32,
    width: f32,
    stride: usize,
) {
    let scalar_colors = !color_values.is_empty();
    let mut prev: Option<(Projected, egui::Color32)> = None;
    let stride = stride.max(1);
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
        let color = if scalar_colors {
            color_values
                .get(i)
                .and_then(|v| normalize_color_value(*v as f64, color_axis))
                .map(|x| sample_colormap(color_axis.colormap, x))
                .unwrap_or(fixed_color)
        } else {
            fixed_color
        };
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
) -> Mesh {
    let topology = mesh_index_topology(surface.rows, surface.cols);
    let mut projected = Vec::with_capacity(surface.positions.len());
    let mut vertices = Vec::with_capacity(surface.positions.len());
    for (i, p) in surface.positions.iter().copied().enumerate() {
        if p.iter().all(|v| v.is_finite()) {
            let pr = projector.project(p);
            projected.push(Some(pr));
            let scalar = surface.color_values.get(i).copied().unwrap_or(f32::NAN) as f64;
            let color = normalize_color_value(scalar, color_axis)
                .map(|x| sample_colormap(color_axis.colormap, x))
                .unwrap_or(egui::Color32::from_rgb(100, 140, 190));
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
) {
    let corners = [
        [-1.0f32, -1.0, -1.0],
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
    let projected: Vec<_> = corners.map(|p| projector.project(p)).to_vec();
    let grid_color = egui::Color32::from_gray(70);
    for (a, b) in edges {
        painter.line_segment(
            [projected[a].pos, projected[b].pos],
            egui::Stroke::new(1.0, grid_color),
        );
    }

    // Colored canonical axis directions through the cube center.
    let axes = [
        (
            [1.0f32, 0.0, 0.0],
            egui::Color32::from_rgb(230, 80, 80),
            "X",
        ),
        (
            [0.0f32, 1.0, 0.0],
            egui::Color32::from_rgb(90, 210, 100),
            "Y",
        ),
        (
            [0.0f32, 0.0, 1.0],
            egui::Color32::from_rgb(90, 145, 240),
            "Z",
        ),
    ];
    for (dir, color, label) in axes {
        let a = projector.project([-dir[0], -dir[1], -dir[2]]);
        let b = projector.project(dir);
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
    traces: &TracesCollection,
) -> egui::Response {
    let desired = egui::vec2(
        ui.available_width().max(100.0),
        ui.available_height().max(180.0),
    );
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::click_and_drag());
    data.last_plot_screen_rect = Some([rect.left(), rect.top(), rect.right(), rect.bottom()]);
    data.last_axes_screen_rect = data.last_plot_screen_rect;
    data.rendered_this_frame = true;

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
        data.camera3d = Default::default();
    }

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
        let scene = build_scene(bindings, &data.surfaces3d, traces, data.paused);
        data.scene3d_cache = Some((revision, scene));
    }
    let scene: &Scene3D = &data.scene3d_cache.as_ref().unwrap().1;

    // Mirror auto-fitted scene bounds back into the axis settings. Besides
    // making the numeric controls meaningful, this lets users disable auto-fit
    // and immediately edit from the current range instead of the 0..1 default.
    if let Some(scene_bounds) = scene.bounds {
        for axis_index in 0..3 {
            let lo = scene_bounds.0[axis_index];
            let hi = scene_bounds.1[axis_index];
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
        if let Some((mut lo, mut hi)) = scene.color_bounds {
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

    if scene.lines.is_empty() && scene.surfaces.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No 3D data — configure XYZ series or math surfaces in scope settings",
            egui::FontId::proportional(13.0),
            text_color,
        );
        return response;
    }

    let mut bounds = padded_bounds(scene.bounds);
    // Manual axis bounds are honored when auto-fit is disabled. Camera zoom
    // remains independent of this data-space clipping/normalization choice.
    for (i, axis_settings) in [&data.x_axis, &data.y_axis, &data.z_axis]
        .iter()
        .enumerate()
    {
        if !axis_settings.auto_fit
            && axis_settings.bounds.0.is_finite()
            && axis_settings.bounds.1.is_finite()
            && axis_settings.bounds.1 > axis_settings.bounds.0
        {
            bounds.0[i] = axis_settings.bounds.0;
            bounds.1[i] = axis_settings.bounds.1;
        }
    }
    let projector = Projector::new(
        bounds,
        data.camera3d.center,
        rect.shrink2(egui::vec2(18.0, 18.0)),
        data.camera3d.zoom,
        data.camera3d.yaw,
        data.camera3d.pitch,
    );

    draw_axes(&painter, &projector, font.clone(), text_color);

    // Numeric axis ranges. The cube itself is normalized per-axis, so these
    // labels are the only place where physical units/scales are shown.
    let range_text = format!(
        "X [{:.3}, {:.3}]   Y [{:.3}, {:.3}]   Z [{:.3}, {:.3}]",
        bounds.0[0], bounds.1[0], bounds.0[1], bounds.1[1], bounds.0[2], bounds.1[2]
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
                let mesh = surface_mesh(surface, &projector, &data.color_axis);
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

    // Compact legend. Kept CPU-cheap: no hit testing and no scrolling in the
    // 3D MVP; the full traces sidebar remains the primary control surface.
    if data.show_legend && !data.force_hide_legend {
        let mut y = rect.top() + 8.0;
        for line in scene.lines.iter().take(16) {
            let pos = egui::pos2(rect.left() + 10.0, y + 5.0);
            painter.line_segment(
                [pos, pos + egui::vec2(16.0, 0.0)],
                egui::Stroke::new(line.look.width.max(1.5), line.look.color),
            );
            painter.text(
                pos + egui::vec2(22.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &line.label,
                font.clone(),
                text_color,
            );
            y += 16.0;
        }
        for surface in scene.surfaces.iter().take(6) {
            painter.text(
                egui::pos2(rect.left() + 10.0, y + 5.0),
                egui::Align2::LEFT_CENTER,
                format!("mesh: {}", surface.label),
                font.clone(),
                text_color,
            );
            y += 16.0;
        }
    }

    if data.color_axis.enabled && scene.color_bounds.is_some() {
        draw_colorbar(&painter, rect, &data.color_axis, font, text_color);
    }

    // Surface expression errors are visible but non-fatal.
    if let Some((name, err)) = scene.surface_errors.first() {
        painter.text(
            egui::pos2(rect.left() + 8.0, rect.bottom() - 8.0),
            egui::Align2::LEFT_BOTTOM,
            format!("surface `{name}`: {err}"),
            egui::FontId::proportional(11.0),
            egui::Color32::from_rgb(255, 120, 100),
        );
    }

    response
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
    fn strided_polyline_mesh_preserves_endpoint() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        let projector = Projector::new(([-1.0; 3], [1.0; 3]), None, rect, 1.0, -0.7, 0.5);
        let positions: Vec<[f32; 3]> = (0..1_000)
            .map(|i| [i as f32 / 999.0 * 2.0 - 1.0, 0.0, 0.0])
            .collect();
        let mut mesh = Mesh::default();
        append_projected_polyline(
            &mut mesh,
            &positions,
            &[],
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
        let positions: Vec<[f32; 3]> = (0..1_000)
            .map(|i| {
                let t = i as f32 / 999.0;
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
}
