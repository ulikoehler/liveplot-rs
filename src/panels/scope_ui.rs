use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::{Color32, Ui};
use egui_plot::{Line, Plot, PlotMemory, Points};
use serde::{Deserialize, Serialize};

use crate::data::density_render::paint_density;
use crate::data::scene3d::{normalize_color_value, sample_colormap, Color3DSource};
use crate::data::scope::compose_spatial_temporal_points;
use crate::data::scope::AxisType;
use crate::data::scope::LegendPosition;
use crate::data::scope::ScopeData;
use crate::data::scope::ScopeType;
use crate::data::trace_look::RenderMode;
use crate::data::trace_look::TraceLook;
use crate::data::traces::TraceRef;
use crate::data::traces::TracesCollection;
use crate::events::EventController;
use crate::icons::{
    ICON_IMAGE, ICON_PAUSE, ICON_PLAY_ARROW, ICON_SEARCH, ICON_SWAP_HORIZ, ICON_SWAP_VERT,
};

fn scalar_color_value(
    source: &Color3DSource,
    traces: &TracesCollection,
    time: f64,
    z: f64,
) -> Option<f64> {
    match source {
        Color3DSource::Fixed => None,
        Color3DSource::Z => Some(z),
        Color3DSource::Time => Some(time),
        Color3DSource::Constant(v) => Some(*v),
        Color3DSource::Trace(name) => {
            let pts = traces.get_points_ref(name, false)?;
            if pts.is_empty() {
                return None;
            }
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
                pts.get(lo - 1).map(|p| p[1])
            }
        }
        Color3DSource::Expression(_) => None,
    }
}

fn color_with_alpha(color: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (color.a() as f32 * alpha.clamp(0.0, 1.0)) as u8,
    )
}

/// Paint a polyline with per-vertex scalar colors and optional age fading.
/// `egui_plot::Line` supports only one color per item, so scalar-mapped rows
/// are emitted as one mesh while keeping the fixed-color fast path unchanged.
#[allow(clippy::too_many_arguments)]
fn paint_scalar_polyline(
    plot_ui: &mut egui_plot::PlotUi<'_>,
    pts: &[[f64; 2]],
    raw_times: &[f64],
    scalar_values: &[f64],
    data: &ScopeData,
    fixed_color: Color32,
    width: f32,
) {
    if pts.len() < 2 {
        return;
    }
    let newest = raw_times.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let transform = plot_ui.transform();
    let response = plot_ui.response();
    let painter = response
        .ctx
        .layer_painter(response.layer_id)
        .with_clip_rect(*transform.frame());
    let mut mesh = Mesh::default();
    let push_vertex = |mesh: &mut Mesh, pos: egui::Pos2, color: Color32| -> u32 {
        let idx = mesh.vertices.len() as u32;
        mesh.vertices.push(Vertex {
            pos,
            uv: WHITE_UV,
            color,
        });
        idx
    };
    let mut prev: Option<(egui::Pos2, Color32)> = None;
    for (i, p) in pts.iter().copied().enumerate() {
        if !p[0].is_finite() || !p[1].is_finite() {
            prev = None;
            continue;
        }
        let pos = transform.position_from_point(&egui_plot::PlotPoint::new(p[0], p[1]));
        let mut color = scalar_values
            .get(i)
            .and_then(|v| normalize_color_value(*v, &data.color_axis))
            .map(|x| sample_colormap(data.color_axis.colormap, x))
            .unwrap_or(fixed_color);
        if data.x_axis.fade_seconds > 0.0 {
            let age = newest - raw_times.get(i).copied().unwrap_or(newest);
            color = color_with_alpha(
                color,
                (1.0 - age / data.x_axis.fade_seconds).clamp(0.0, 1.0) as f32,
            );
        }
        if let Some((pa, ca)) = prev {
            let delta = pos - pa;
            let len2 = delta.x * delta.x + delta.y * delta.y;
            if len2 > 1e-8 {
                let inv_len = 1.0 / len2.sqrt();
                let n = egui::vec2(-delta.y * inv_len, delta.x * inv_len) * (width.max(0.5) * 0.5);
                let i0 = push_vertex(&mut mesh, pa + n, ca);
                let i1 = push_vertex(&mut mesh, pa - n, ca);
                let i2 = push_vertex(&mut mesh, pos - n, color);
                let i3 = push_vertex(&mut mesh, pos + n, color);
                mesh.indices.extend_from_slice(&[i0, i1, i2, i0, i2, i3]);
            }
        }
        prev = Some((pos, color));
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

/// Lightweight snapshot of scope settings for change detection (undo tracking).
/// Bounds are only included when auto-fit is OFF, so auto-fit axis changes
/// don't trigger false undo entries.  For time scopes, x-axis bounds are
/// excluded when the scope is running (not paused) since they scroll continuously.
#[derive(Clone, PartialEq)]
struct ScopeSettingsSnapshot {
    show_grid: bool,
    show_legend: bool,
    show_info_in_legend: bool,
    legend_position: LegendPosition,
    x_auto_fit: bool,
    x_keep_max_fit: bool,
    x_log_scale: bool,
    x_show_label: bool,
    x_name: Option<String>,
    x_value_decimals: usize,
    x_axis_type: AxisType,
    x_unit: Option<String>,
    y_auto_fit: bool,
    y_keep_max_fit: bool,
    y_log_scale: bool,
    y_show_label: bool,
    y_name: Option<String>,
    y_value_decimals: usize,
    y_axis_type: AxisType,
    y_unit: Option<String>,
    zoom_mode: ZoomMode,
    paused: bool,
    time_window: f64,
    scope_type: ScopeType,
    /// Only set when x-axis auto-fit is OFF and (for time scopes) the scope is paused.
    x_bounds: Option<(f64, f64)>,
    /// Only set when y-axis auto-fit is OFF.
    y_bounds: Option<(f64, f64)>,
}

impl ScopePanel {
    fn snapshot_settings(&self) -> ScopeSettingsSnapshot {
        // Exclude x-axis bounds from snapshot when auto-fit is on, or when
        // a time scope is running (not paused) — the x-axis scrolls continuously.
        let x_bounds = if !self.data.x_axis.auto_fit
            && (self.data.scope_type != ScopeType::TimeScope || self.data.paused)
        {
            Some(self.data.x_axis.bounds)
        } else {
            None
        };
        // Exclude y-axis bounds when auto-fit is on.
        let y_bounds = if !self.data.y_axis.auto_fit {
            Some(self.data.y_axis.bounds)
        } else {
            None
        };
        ScopeSettingsSnapshot {
            show_grid: self.data.show_grid,
            show_legend: self.data.show_legend,
            show_info_in_legend: self.data.show_info_in_legend,
            legend_position: self.data.legend_position,
            x_auto_fit: self.data.x_axis.auto_fit,
            x_keep_max_fit: self.data.x_axis.keep_max_fit,
            x_log_scale: self.data.x_axis.log_scale,
            x_show_label: self.data.x_axis.show_label,
            x_name: self.data.x_axis.name.clone(),
            x_value_decimals: self.data.x_axis.value_decimals,
            x_axis_type: self.data.x_axis.axis_type.clone(),
            x_unit: self.data.x_axis.get_unit().map(|u| u.to_string()),
            y_auto_fit: self.data.y_axis.auto_fit,
            y_keep_max_fit: self.data.y_axis.keep_max_fit,
            y_log_scale: self.data.y_axis.log_scale,
            y_show_label: self.data.y_axis.show_label,
            y_name: self.data.y_axis.name.clone(),
            y_value_decimals: self.data.y_axis.value_decimals,
            y_axis_type: self.data.y_axis.axis_type.clone(),
            y_unit: self.data.y_axis.get_unit().map(|u| u.to_string()),
            zoom_mode: self.zoom_mode,
            paused: self.data.paused,
            time_window: self.data.time_window,
            scope_type: self.data.scope_type,
            x_bounds,
            y_bounds,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ZoomMode {
    Off,
    #[default]
    X,
    Y,
    Both,
}

pub struct ScopePanel {
    data: ScopeData,

    // UI state
    controlls_in_toolbar: bool,
    zoom_mode: ZoomMode,
    time_slider_dragging: bool,
    request_screenshot: bool,
    time_window_bounds: (f64, f64),

    // Event controller reference for emitting events
    pub(crate) event_ctrl: Option<EventController>,

    // Responsive tick-label thresholds
    /// Hide Y-axis tick labels when the plot width (px) falls below this value.
    pub min_width_for_y_ticklabels: f32,
    /// Hide X-axis tick labels when the plot height (px) falls below this value.
    pub min_height_for_x_ticklabels: f32,
    /// Hide the legend when the total widget width (px) falls below this value. `0.0` = always show.
    pub min_width_for_legend: f32,
    /// Hide the legend when the total widget height (px) falls below this value. `0.0` = always show.
    pub min_height_for_legend: f32,

    /// Total size of the entire plot widget (including top bar, side panels, etc.).
    /// Set by the parent before rendering; used for responsive tick-label decisions.
    pub total_widget_size: egui::Vec2,

    // Cached widths for responsive control bar sizing
    last_x_axis_width: f32,
    last_x_fit_width: f32,
    last_y_axis_width: f32,
    last_y_fit_width: f32,
    last_zoom_width: f32,

    /// Pending view change (zoom/pan/slider/fit) to be collected by the parent.
    pub(crate) pending_view_change: Option<crate::events::ViewChangeMeta>,

    /// Pending pause request raised when a click pauses this scope while a
    /// measurement/marker is active.  Collected by the parent so hosts can
    /// propagate the pause to other plots.
    pub(crate) pending_pause: Option<bool>,

    /// Set to true when a user-initiated setting change occurs during rendering.
    /// Collected by the parent for undo tracking.
    pub(crate) settings_changed: bool,

    /// Traces dropped onto this scope's plot that must be removed from their
    /// origin scope: (source scope id, moved trace refs).  Collected by the
    /// parent (`LiveplotPanel::collect_trace_moves`).
    pub(crate) pending_trace_moves: Vec<(usize, Vec<crate::data::traces::TraceRef>)>,

    /// Screen-space start position for custom box zoom (right-click drag).
    box_zoom_start: Option<egui::Pos2>,

    /// Rect covered by the scrollable legend overlay last frame — used to keep
    /// the plot from consuming wheel/pointer input that lands on the legend.
    legend_overlay_rect: Option<egui::Rect>,
    /// Volcano-path legend hover slot — PlotMemory only exists once
    /// the egui plot.show path has run, so the volcano path tracks the
    /// hovered legend item here (drives right-click isolate).
    #[cfg(feature = "volcano")]
    legend_hovered_item: Option<egui_plot::ItemId>,
}

impl Default for ScopePanel {
    fn default() -> Self {
        Self {
            data: ScopeData::default(),
            controlls_in_toolbar: false,
            zoom_mode: ZoomMode::X,
            time_slider_dragging: false,
            request_screenshot: false,
            time_window_bounds: (0.1, 100.0),
            event_ctrl: None,
            min_width_for_y_ticklabels: 250.0,
            min_height_for_x_ticklabels: 200.0,
            min_width_for_legend: 0.0,
            min_height_for_legend: 0.0,
            total_widget_size: egui::Vec2::new(10_000.0, 10_000.0),
            last_x_axis_width: 332.3,
            last_x_fit_width: 133.1,
            last_y_axis_width: 218.4,
            last_y_fit_width: 132.1,
            last_zoom_width: 164.0,
            pending_view_change: None,
            pending_pause: None,
            settings_changed: false,
            pending_trace_moves: Vec::new(),
            box_zoom_start: None,
            legend_overlay_rect: None,
            #[cfg(feature = "volcano")]
            legend_hovered_item: None,
        }
    }
}

/// Power-of-10 step sizes for `egui_plot::uniform_grid_spacer`, matching the
/// step selection of `egui_plot::log_grid_spacer(10)` without its
/// `base_step_size < f64::EPSILON` early-out (which drops all marks — and thus
/// tick labels — once the visible axis span falls below ~1e-14).
pub fn grid_step_sizes(input: egui_plot::GridInput) -> [f64; 3] {
    if !input.base_step_size.is_finite() || input.base_step_size <= 0.0 {
        // Degenerate span: infinite steps produce no marks (and avoid the
        // huge `i64::MIN..i64::MAX` iteration a zero step would cause).
        return [f64::INFINITY; 3];
    }
    let smallest = 10f64.powi(input.base_step_size.abs().log10().ceil() as i32);
    [smallest, smallest * 10.0, smallest * 100.0]
}

impl ScopePanel {
    pub fn new(id: usize) -> Self {
        let mut pane = Self::default();
        let name = format!("Scope {}", id + 1);
        let data = pane.get_data_mut();
        data.id = id;
        data.name = name;
        pane
    }

    pub fn name(&self) -> &str {
        &self.data.name
    }

    pub fn id(&self) -> usize {
        self.data.id
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        let n = name.into();
        self.data.name = n.clone();
        self.data.name = n;
    }

    /// Return whether the controls toolbar is currently visible for this scope.
    pub fn controls_in_toolbar(&self) -> bool {
        self.controlls_in_toolbar
    }

    /// Set whether the controls toolbar is visible for this scope.
    pub fn set_controls_in_toolbar(&mut self, visible: bool) {
        self.controlls_in_toolbar = visible;
    }

    pub fn zoom_mode(&self) -> ZoomMode {
        self.zoom_mode
    }

    pub fn set_zoom_mode(&mut self, mode: ZoomMode) {
        self.zoom_mode = mode;
    }

    fn record_plot_geometry(&mut self, plot_response: &egui_plot::PlotResponse<bool>) {
        let bounds = plot_response.transform.bounds();
        let xr = bounds.range_x();
        let yr = bounds.range_y();
        self.data.last_plot_bounds = Some(([*xr.start(), *xr.end()], [*yr.start(), *yr.end()]));

        let rect = plot_response.response.rect;
        self.data.last_plot_screen_rect =
            Some([rect.left(), rect.top(), rect.right(), rect.bottom()]);
        let frame = *plot_response.transform.frame();
        self.data.last_axes_screen_rect =
            Some([frame.left(), frame.top(), frame.right(), frame.bottom()]);
        self.data.rendered_this_frame = true;
    }

    fn capture_clicked_plot_point(
        &mut self,
        response: &egui::Response,
        transform: &egui_plot::PlotTransform,
    ) {
        let Some(screen_pos) = response.interact_pointer_pos() else {
            return;
        };

        let plot_pos = transform.value_from_position(screen_pos);
        let x_plot = if self.data.x_axis.log_scale {
            if plot_pos.x > 0.0 {
                plot_pos.x.log10()
            } else {
                plot_pos.x
            }
        } else {
            plot_pos.x
        };
        let y_plot = if self.data.y_axis.log_scale {
            if plot_pos.y > 0.0 {
                plot_pos.y.log10()
            } else {
                plot_pos.y
            }
        } else {
            plot_pos.y
        };

        self.data.clicked_point = Some([x_plot, y_plot]);
        self.data.clicked_screen_pos = Some([screen_pos.x, screen_pos.y]);
    }

    pub fn update_data(&mut self, traces: &TracesCollection) {
        self.data.update(traces);
    }

    pub fn get_data_mut(&mut self) -> &mut ScopeData {
        &mut self.data
    }

    pub fn get_data(&self) -> &ScopeData {
        &self.data
    }

    /// Rect of the custom legend overlay from the last rendered frame, if any.
    ///
    /// Exposed for tests and for callers that want to know whether the legend
    /// currently occludes part of the plot.
    pub fn legend_overlay_rect(&self) -> Option<egui::Rect> {
        self.legend_overlay_rect
    }

    /// Consume and return any pending view change (zoom/pan/slider/fit).
    pub fn take_view_change(&mut self) -> Option<crate::events::ViewChangeMeta> {
        self.pending_view_change.take()
    }

    /// Consume and return any pending pause request raised by a
    /// measurement/marker click.
    pub fn take_pause_change(&mut self) -> Option<bool> {
        self.pending_pause.take()
    }

    /// Returns current value of the `pause_on_click` flag.
    pub fn pause_on_click(&self) -> bool {
        self.data.pause_on_click
    }

    /// Enable or disable the left-click pause/resume behaviour for this scope.
    pub fn set_pause_on_click(&mut self, enabled: bool) {
        self.data.pause_on_click = enabled;
    }

    pub fn take_screenshot_request(&mut self) -> bool {
        std::mem::take(&mut self.request_screenshot)
    }

    pub fn render_menu(&mut self, ui: &mut Ui, traces: &mut TracesCollection) {
        let menu_snapshot = self.snapshot_settings();

        if ui
            .checkbox(&mut self.controlls_in_toolbar, "Controls in Toolbar")
            .changed()
        {
            ui.close();
        };

        ui.separator();

        self.render_controls(ui, traces, true);

        ui.separator();

        if ui
            .checkbox(&mut self.data.show_grid, "Show Grid")
            .on_hover_text("Show or hide the plot background grid")
            .changed()
        {
            ui.close();
        };
        if ui
            .checkbox(&mut self.data.show_legend, "Show Legend")
            .on_hover_text("Show or hide the plot legend")
            .changed()
        {
            ui.close();
        };
        if !self.data.show_legend {
            self.data.show_info_in_legend = false;
        }
        ui.add_enabled_ui(self.data.show_legend, |ui| {
            if ui
                .checkbox(&mut self.data.show_info_in_legend, "Show Info")
                .on_hover_text("Append each trace's info text to its legend label")
                .changed()
            {
                ui.close();
            };

            ui.menu_button("Legend Position", |ui| {
                let positions = [
                    (LegendPosition::LeftTop, "Left Top"),
                    (LegendPosition::RightTop, "Right Top"),
                    (LegendPosition::LeftBottom, "Left Bottom"),
                    (LegendPosition::RightBottom, "Right Bottom"),
                ];
                for (pos, label) in positions {
                    if ui
                        .selectable_label(self.data.legend_position == pos, label)
                        .clicked()
                    {
                        self.data.legend_position = pos;
                        ui.close();
                    }
                }
            });
        });

        if menu_snapshot != self.snapshot_settings() {
            self.settings_changed = true;
        }
    }

    pub fn render_panel<F>(
        &mut self,
        ui: &mut Ui,
        mut draw_overlays: F,
        traces: &mut TracesCollection,
    ) where
        F: FnMut(
            &mut dyn crate::panels::plot_backend::PlotBackend,
            &ScopeData,
            &TracesCollection,
            &mut Vec<crate::panels::scope_legend::LegendEntryData>,
        ),
    {
        if self.controlls_in_toolbar {
            ui.horizontal_wrapped(|ui| {
                self.render_controls(ui, traces, false);
            });
            ui.separator();
        }
        self.render_plot(ui, &mut draw_overlays, traces);
    }

    // Extended controls with injectable prefix/suffix sections
    fn render_controls(
        &mut self,
        ui: &mut Ui,
        traces: &mut TracesCollection,
        show_menu_only_options: bool,
    ) {
        // Check if control bar should be visible based on available width
        let available_width = ui.available_width();
        let min_control_bar_width = self
            .last_x_axis_width
            .max(self.last_x_fit_width)
            .max(self.last_y_axis_width)
            .max(self.last_y_fit_width)
            .max(self.last_zoom_width)
            .max(150.0);
        if available_width < min_control_bar_width {
            return;
        }

        // Snapshot key settings before rendering controls to detect user-initiated changes.
        let settings_snapshot = self.snapshot_settings();

        if !self.data.paused {
            if ui
                .button(format!("{} Scope", ICON_PAUSE.codepoint))
                .clicked()
            {
                self.data.paused = true;
                traces.take_snapshot();
            }
        } else if ui
            .button(format!("{} Scope", ICON_PLAY_ARROW.codepoint))
            .clicked()
        {
            self.data.paused = false;
        }

        ui.separator();
        // X controls
        let desired_size = egui::vec2(self.last_x_axis_width, ui.spacing().interact_size.y);
        let (rect, _) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            let response = ui.horizontal(|ui| {
                ui.strong("X-Axis");
                if matches!(
                    self.data.scope_type,
                    ScopeType::TimeScope | ScopeType::XYTimeScope
                ) {
                    ui.label("Time Window:");
                    let mut tw = self.data.time_window.max(1e-9);
                    if !self.time_slider_dragging {
                        if tw <= self.time_window_bounds.0 {
                            self.time_window_bounds.0 /= 10.0;
                            self.time_window_bounds.1 /= 10.0;
                        } else if tw >= self.time_window_bounds.1 {
                            self.time_window_bounds.0 *= 10.0;
                            self.time_window_bounds.1 *= 10.0;
                        }
                    }

                    let slider = egui::Slider::new(
                        &mut tw,
                        self.time_window_bounds.0..=self.time_window_bounds.1,
                    )
                    .logarithmic(true)
                    .smart_aim(true)
                    .show_value(true)
                    .clamping(egui::SliderClamping::Edits)
                    .custom_formatter(|n, _| self.data.x_axis.format_value(n, None));

                    let sresp = ui.add(slider);
                    if sresp.changed() {
                        self.data.time_window = tw;
                        self.pending_view_change = Some(crate::events::ViewChangeMeta {
                            x_range: Some(self.data.x_axis.bounds),
                            y_range: None,
                            scope_id: Some(self.data.id),
                            scope_type: Some(self.data.scope_type),
                        });
                    }

                    self.time_slider_dragging = sresp.is_pointer_button_down_on();
                } else {
                    let mut x_min_tmp = self.data.x_axis.bounds.0;
                    let mut x_max_tmp = self.data.x_axis.bounds.1;
                    let x_range = x_max_tmp - x_min_tmp;
                    ui.label("Min:");
                    let r1 = ui.add(
                        egui::DragValue::new(&mut x_min_tmp)
                            .speed(0.1)
                            .custom_formatter(|n, _| {
                                self.data.x_axis.format_value(n, Some(x_range))
                            }),
                    );
                    ui.label("Max:");
                    let r2 = ui.add(
                        egui::DragValue::new(&mut x_max_tmp)
                            .speed(0.1)
                            .custom_formatter(|n, _| {
                                self.data.x_axis.format_value(n, Some(x_range))
                            }),
                    );
                    if (r1.changed() || r2.changed()) && x_min_tmp < x_max_tmp {
                        self.data.x_axis.bounds.0 = x_min_tmp;
                        self.data.x_axis.bounds.1 = x_max_tmp;
                        self.data.time_window = x_max_tmp - x_min_tmp;
                        self.pending_view_change = Some(crate::events::ViewChangeMeta {
                            x_range: Some(self.data.x_axis.bounds),
                            y_range: None,
                            scope_id: Some(self.data.id),
                            scope_type: Some(self.data.scope_type),
                        });
                    }
                }
            });
            self.last_x_axis_width = response.response.rect.width();
        });

        let desired_size = egui::vec2(self.last_x_fit_width, ui.spacing().interact_size.y);
        let (rect, _) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            let response = ui.horizontal(|ui| {
                if ui
                    .button(format!("{} Fit X", ICON_SWAP_HORIZ.codepoint))
                    .on_hover_text("Fit X to visible data")
                    .clicked()
                {
                    if self.data.scope_type.is_xy_time() {
                        self.data.fit_xy_time_axis_once(traces);
                    } else if self.data.scope_type.is_3d() {
                        self.data.fit_xyz_axis_once(traces, 0);
                    } else {
                        self.data.fit_x_bounds(traces, false);
                    }
                    ui.close();
                }

                if ui
                    .checkbox(&mut self.data.x_axis.auto_fit, "Auto Fit X")
                    .changed()
                {
                    ui.close();
                }
                if show_menu_only_options {
                    ui.add_enabled_ui(self.data.x_axis.auto_fit, |ui| {
                        if ui
                            .checkbox(&mut self.data.x_axis.keep_max_fit, "Only expand")
                            .changed()
                        {
                            ui.close();
                        }
                    });
                }
            });
            self.last_x_fit_width = response.response.rect.width();
        });

        if show_menu_only_options {
            if self.data.scope_type == ScopeType::XYScope {
                if ui
                    .checkbox(&mut self.data.x_axis.log_scale, "Log scale")
                    .on_hover_text(
                        "Use base-10 log of (value + offset). Non-positive values are omitted.",
                    )
                    .changed()
                {
                    ui.close();
                };

                ui.horizontal(|ui| {
                    ui.label("Unit:");
                    let mut unit = self.data.x_axis.get_unit().unwrap_or_default();
                    if ui
                        .add(egui::TextEdit::singleline(&mut unit).desired_width(80.0))
                        .changed()
                    {
                        self.data.x_axis.set_unit(if unit.trim().is_empty() {
                            None
                        } else {
                            Some(unit)
                        });
                    }
                });
            }

            ui.menu_button("Label", |ui| {
                ui.checkbox(&mut self.data.x_axis.show_label, "Show Label");
                let mut use_custom = self.data.x_axis.name.is_some();
                ui.add_enabled_ui(self.data.x_axis.show_label, |ui| {
                    if ui.checkbox(&mut use_custom, "Use custom label").changed()
                        && use_custom
                        && self.data.x_axis.name.is_none()
                    {
                        self.data.x_axis.name = if matches!(
                            self.data.scope_type,
                            ScopeType::TimeScope | ScopeType::XYTimeScope
                        ) {
                            Some("Time".to_string())
                        } else {
                            Some("X".to_string())
                        };
                    }
                });
                if !use_custom {
                    self.data.x_axis.name = None;
                }
                let mut label = self.data.x_axis.name.clone().unwrap_or_default();
                ui.add_enabled_ui(use_custom && self.data.x_axis.show_label, |ui| {
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut label)
                                .desired_width(160.0)
                                .hint_text("auto"),
                        )
                        .on_hover_text(
                            "Disable custom label to auto-generate from visible scope traces",
                        )
                        .changed()
                    {
                        let trimmed = label.trim();
                        self.data.x_axis.name = if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed.to_string())
                        };
                    }
                });
            });

            ui.menu_button("Format", |ui| match &mut self.data.x_axis.axis_type {
                crate::data::scope::AxisType::Time(fmt) => {
                    ui.selectable_value(
                        fmt,
                        crate::data::scope::TimeFormat::Iso8601Time,
                        "HH:MM:SS.mmm",
                    );
                    ui.selectable_value(
                        fmt,
                        crate::data::scope::TimeFormat::Iso8601WithDate,
                        "YYYY-MM-DD HH:MM:SS.mmm",
                    );
                    ui.selectable_value(
                        fmt,
                        crate::data::scope::TimeFormat::MinuteSecondMillis,
                        "MM:SS.mmm",
                    );
                    ui.selectable_value(
                        fmt,
                        crate::data::scope::TimeFormat::SecondMillis,
                        "SS.mmm",
                    );
                    ui.selectable_value(fmt, crate::data::scope::TimeFormat::MillisOnly, "mmm");
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Decimals:");
                        ui.add(
                            egui::DragValue::new(&mut self.data.x_axis.value_decimals)
                                .range(0..=12),
                        );
                    });
                }
                crate::data::scope::AxisType::Value(fmt) => {
                    ui.horizontal(|ui| {
                        ui.label("Decimals:");
                        ui.add(
                            egui::DragValue::new(&mut self.data.x_axis.value_decimals)
                                .range(0..=12),
                        );
                    });
                    ui.checkbox(&mut fmt.always_scientific, "Always scientific");
                    ui.add_enabled_ui(!fmt.always_scientific, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Sci min exp:");
                            ui.add(egui::DragValue::new(&mut fmt.scientific_min_exp));
                        });
                        ui.horizontal(|ui| {
                            ui.label("max exp:");
                            ui.add(egui::DragValue::new(&mut fmt.scientific_max_exp));
                        });
                    });
                }
            });
        }

        ui.horizontal(|ui| {
            ui.label("Fade s:");
            if ui
                .add(
                    egui::DragValue::new(&mut self.data.x_axis.fade_seconds)
                        .range(0.0..=3600.0)
                        .speed(0.1),
                )
                .on_hover_text(
                    "Fade time-dependent history over this many seconds; 0 disables fading",
                )
                .changed()
            {
                self.data.x_axis.fade_seconds = self.data.x_axis.fade_seconds.max(0.0);
            }
        });

        ui.separator();

        // Y controls
        let desired_size = egui::vec2(self.last_y_axis_width, ui.spacing().interact_size.y);
        let (rect, _) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            let response = ui.horizontal(|ui| {
                let mut y_min_tmp = self.data.y_axis.bounds.0;
                let mut y_max_tmp = self.data.y_axis.bounds.1;
                let y_range = y_max_tmp - y_min_tmp;
                ui.strong("Y-Axis");
                ui.label("Min:");
                let r1 = ui.add(
                    egui::DragValue::new(&mut y_min_tmp)
                        .speed(0.1)
                        .custom_formatter(|n, _| self.data.y_axis.format_value(n, Some(y_range))),
                );
                ui.label("Max:");
                let r2 = ui.add(
                    egui::DragValue::new(&mut y_max_tmp)
                        .speed(0.1)
                        .custom_formatter(|n, _| self.data.y_axis.format_value(n, Some(y_range))),
                );
                if (r1.changed() || r2.changed()) && y_min_tmp < y_max_tmp {
                    self.data.y_axis.bounds.0 = y_min_tmp;
                    self.data.y_axis.bounds.1 = y_max_tmp;
                    self.pending_view_change = Some(crate::events::ViewChangeMeta {
                        x_range: None,
                        y_range: Some(self.data.y_axis.bounds),
                        scope_id: Some(self.data.id),
                        scope_type: Some(self.data.scope_type),
                    });
                }
            });
            self.last_y_axis_width = response.response.rect.width();
        });

        let desired_size = egui::vec2(self.last_y_fit_width, ui.spacing().interact_size.y);
        let (rect, _) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            let response = ui.horizontal(|ui| {
                if ui
                    .button(format!("{} Fit Y", ICON_SWAP_VERT.codepoint))
                    .on_hover_text("Fit Y to visible data")
                    .clicked()
                {
                    if self.data.scope_type.is_3d() {
                        self.data.fit_xyz_axis_once(traces, 1);
                    } else {
                        self.data.fit_y_bounds(traces, false);
                    }
                    ui.close();
                }

                if ui
                    .checkbox(&mut self.data.y_axis.auto_fit, "Auto Fit Y")
                    .changed()
                {
                    ui.close();
                }

                if show_menu_only_options {
                    ui.add_enabled_ui(self.data.y_axis.auto_fit, |ui| {
                        if ui
                            .checkbox(&mut self.data.y_axis.keep_max_fit, "Only expand")
                            .changed()
                        {
                            ui.close();
                        }
                    });
                }
            });
            self.last_y_fit_width = response.response.rect.width();
        });

        // XYZ scopes use a third independent data axis. Keep the controls
        // compact: the renderer mirrors auto-fitted scene bounds into these
        // fields, so disabling auto-fit starts from the current range.
        if self.data.scope_type.is_3d() {
            ui.separator();
            ui.horizontal(|ui| {
                let mut z_min_tmp = self.data.z_axis.bounds.0;
                let mut z_max_tmp = self.data.z_axis.bounds.1;
                let z_range = z_max_tmp - z_min_tmp;
                ui.strong("Z-Axis");
                ui.label("Min:");
                let r1 = ui.add(
                    egui::DragValue::new(&mut z_min_tmp)
                        .speed(0.1)
                        .custom_formatter(|n, _| self.data.z_axis.format_value(n, Some(z_range))),
                );
                ui.label("Max:");
                let r2 = ui.add(
                    egui::DragValue::new(&mut z_max_tmp)
                        .speed(0.1)
                        .custom_formatter(|n, _| self.data.z_axis.format_value(n, Some(z_range))),
                );
                if (r1.changed() || r2.changed()) && z_min_tmp < z_max_tmp {
                    self.data.z_axis.bounds.0 = z_min_tmp;
                    self.data.z_axis.bounds.1 = z_max_tmp;
                }
                if ui
                    .button("Fit Z")
                    .on_hover_text("Fit Z to the visible 3D scene")
                    .clicked()
                {
                    self.data.fit_xyz_axis_once(traces, 2);
                    ui.close();
                }
                if ui
                    .checkbox(&mut self.data.z_axis.auto_fit, "Auto Fit Z")
                    .changed()
                {
                    ui.close();
                }
            });

            // The scalar color axis follows the same fit contract as the
            // spatial axes: manual bounds are authoritative while auto-fit is
            // off; Fit Color re-enables auto-fit and drops the smoothed bounds
            // so the next scene frame snaps to the visible scalar range.
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong("Color");
                ui.label("Min:");
                let r1 =
                    ui.add(egui::DragValue::new(&mut self.data.color_axis.bounds.0).speed(0.1));
                ui.label("Max:");
                let r2 =
                    ui.add(egui::DragValue::new(&mut self.data.color_axis.bounds.1).speed(0.1));
                if r1.changed() || r2.changed() {
                    self.data.color_axis.auto_fit = false;
                }
                if ui
                    .button("Fit Color")
                    .on_hover_text("Fit the color axis to visible scalar data")
                    .clicked()
                {
                    self.data.fit_xyz_color_once(traces);
                    ui.close();
                }
                if ui
                    .checkbox(&mut self.data.color_axis.auto_fit, "Auto Fit Color")
                    .changed()
                {
                    ui.close();
                }
            });

            ui.separator();
            ui.horizontal(|ui| {
                ui.strong("Surface");
                if ui
                    .checkbox(&mut self.data.surface_resolution_auto, "Auto resolution")
                    .on_hover_text("Use the adaptive shared math-grid resolution")
                    .changed()
                {
                    self.data.scene3d_cache = None;
                    ui.close();
                }
                if !self.data.surface_resolution_auto
                    && ui
                        .add(
                            egui::DragValue::new(&mut self.data.surface_resolution)
                                .range(8..=256)
                                .speed(1.0),
                        )
                        .on_hover_text("Manual samples per axis for shared math surfaces")
                        .changed()
                {
                    self.data.scene3d_cache = None;
                }
            });
        }

        if matches!(
            self.data.scope_type,
            ScopeType::TimeScope | ScopeType::XYScope
        ) {
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong("Color");
                ui.label("Min:");
                let r1 =
                    ui.add(egui::DragValue::new(&mut self.data.color_axis.bounds.0).speed(0.1));
                ui.label("Max:");
                let r2 =
                    ui.add(egui::DragValue::new(&mut self.data.color_axis.bounds.1).speed(0.1));
                if r1.changed() || r2.changed() {
                    self.data.color_axis.auto_fit = false;
                }
                if ui
                    .button("Fit Color")
                    .on_hover_text("Fit scalar colors for time/XY rows")
                    .clicked()
                {
                    self.data.fit_color_axis_once_2d(traces);
                    ui.close();
                }
                if ui
                    .checkbox(&mut self.data.color_axis.auto_fit, "Auto Fit Color")
                    .changed()
                {
                    ui.close();
                }
            });
        }

        if show_menu_only_options {
            if ui
                .checkbox(&mut self.data.y_axis.log_scale, "Log scale")
                .on_hover_text(
                    "Use base-10 log of (value + offset). Non-positive values are omitted.",
                )
                .changed()
            {
                ui.close();
            };

            ui.horizontal(|ui| {
                ui.label("Unit:");
                let mut unit = self.data.y_axis.get_unit().unwrap_or_default();
                if ui
                    .add(egui::TextEdit::singleline(&mut unit).desired_width(80.0))
                    .changed()
                {
                    self.data.y_axis.set_unit(if unit.trim().is_empty() {
                        None
                    } else {
                        Some(unit)
                    });
                }
            });

            ui.menu_button("Label", |ui| {
                ui.checkbox(&mut self.data.y_axis.show_label, "Show Label");
                let mut use_custom = self.data.y_axis.name.is_some();
                ui.add_enabled_ui(self.data.y_axis.show_label, |ui| {
                    if ui.checkbox(&mut use_custom, "Use custom label").changed() {
                        if use_custom {
                            self.data.y_axis.name = Some("Y".to_string())
                        } else {
                            self.data.y_axis.name = None;
                        }
                    }
                });
                if !use_custom {
                    self.data.y_axis.name = None;
                }
                let mut label = self.data.y_axis.name.clone().unwrap_or_default();
                ui.add_enabled_ui(self.data.y_axis.show_label && use_custom, |ui| {
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut label)
                                .desired_width(160.0)
                                .hint_text("auto"),
                        )
                        .on_hover_text(
                            "Disable custom label to auto-generate from visible scope traces",
                        )
                        .changed()
                    {
                        let trimmed = label.trim();
                        self.data.y_axis.name = if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed.to_string())
                        };
                    }
                });
            });

            ui.menu_button("Format", |ui| match &mut self.data.y_axis.axis_type {
                crate::data::scope::AxisType::Time(fmt) => {
                    ui.selectable_value(
                        fmt,
                        crate::data::scope::TimeFormat::Iso8601Time,
                        "HH:MM:SS.mmm",
                    );
                    ui.selectable_value(
                        fmt,
                        crate::data::scope::TimeFormat::Iso8601WithDate,
                        "YYYY-MM-DD HH:MM:SS.mmm",
                    );
                    ui.selectable_value(
                        fmt,
                        crate::data::scope::TimeFormat::MinuteSecondMillis,
                        "MM:SS.mmm",
                    );
                    ui.selectable_value(
                        fmt,
                        crate::data::scope::TimeFormat::SecondMillis,
                        "SS.mmm",
                    );
                    ui.selectable_value(fmt, crate::data::scope::TimeFormat::MillisOnly, "mmm");
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Decimals:");
                        ui.add(
                            egui::DragValue::new(&mut self.data.y_axis.value_decimals)
                                .range(0..=12),
                        );
                    });
                }
                crate::data::scope::AxisType::Value(fmt) => {
                    ui.horizontal(|ui| {
                        ui.label("Decimals:");
                        ui.add(
                            egui::DragValue::new(&mut self.data.y_axis.value_decimals)
                                .range(0..=12),
                        );
                    });
                    ui.checkbox(&mut fmt.always_scientific, "Always scientific");
                    ui.add_enabled_ui(!fmt.always_scientific, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Sci min exp:");
                            ui.add(egui::DragValue::new(&mut fmt.scientific_min_exp));
                        });
                        ui.horizontal(|ui| {
                            ui.label("max exp:");
                            ui.add(egui::DragValue::new(&mut fmt.scientific_max_exp));
                        });
                    });
                }
            });
        }

        ui.separator();

        let desired_size = egui::vec2(self.last_zoom_width, ui.spacing().interact_size.y);
        let (rect, _) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            let response = ui.horizontal(|ui| {
                ui.strong("Zoom:");
                ui.selectable_value(&mut self.zoom_mode, ZoomMode::Off, "Off");
                ui.selectable_value(&mut self.zoom_mode, ZoomMode::X, "X");
                ui.selectable_value(&mut self.zoom_mode, ZoomMode::Y, "Y");
                ui.selectable_value(&mut self.zoom_mode, ZoomMode::Both, "Both");
            });
            self.last_zoom_width = response.response.rect.width();
        });

        ui.separator();

        if ui
            .button(format!("{} Fit to View", ICON_SEARCH.codepoint))
            .on_hover_text("Fit both axes to visible data")
            .clicked()
        {
            if self.data.scope_type.is_3d() {
                self.data.fit_xyz_view();
            } else {
                self.data.fit_bounds(traces, false);
            }
            // Emit fit-to-view event
            if let Some(ctrl) = &self.event_ctrl {
                let mut evt = crate::events::PlotEvent::new(
                    crate::events::EventKind::FIT_TO_VIEW | crate::events::EventKind::ZOOM,
                );
                evt.view_change = Some(crate::events::ViewChangeMeta {
                    x_range: Some(self.data.x_axis.bounds),
                    y_range: Some(self.data.y_axis.bounds),
                    scope_id: Some(self.data.id),
                    scope_type: Some(self.data.scope_type),
                });
                ctrl.emit_filtered(evt);
            }
            self.pending_view_change = Some(crate::events::ViewChangeMeta {
                x_range: Some(self.data.x_axis.bounds),
                y_range: Some(self.data.y_axis.bounds),
                scope_id: Some(self.data.id),
                scope_type: Some(self.data.scope_type),
            });
        }

        ui.separator();

        // Screenshot button kept in core controls
        if ui
            .button(format!("{} Save Screenshot", ICON_IMAGE.codepoint))
            .on_hover_text("Take a screenshot of this scope")
            .clicked()
        {
            self.request_screenshot = true;
        }

        // Detect user-initiated setting changes by comparing the snapshot.
        if settings_snapshot != self.snapshot_settings() {
            self.settings_changed = true;
        }
    }

    /// Pixel margins `(left, right, bottom, top)` of the VolcanoPlot
    /// axes inside its canvas — the SINGLE source feeding both
    /// `vp_set_margins` (via `sync_and_render`) and the overlay
    /// axes-rect. Short strips (FFT) get the reduced table.
    #[cfg(feature = "volcano")]
    fn volcano_margins_px(h: u32) -> (f32, f32, f32, f32) {
        if (h as f32) < 160.0 {
            (52.0, 10.0, 34.0, 6.0)
        } else {
            (60.0, 12.0, 56.0, 8.0)
        }
    }

    /// VolcanoPlot render path — replaces `egui_plot::Plot` entirely:
    /// series come from the Vulkan-rendered texture, interaction and
    /// overlays are handled here (egui widgets on top, painter for
    /// overlay items via `VolcanoPainterBackend`).
    ///
    /// Parity model (see docs/volcano-parity-verification-plan.md):
    /// `data.*_axis.bounds` holds the unpadded "inner" bounds exactly
    /// like the egui path's read-back; the VIEW shown to the user is
    /// `pad_axis_bounds(inner)` — the same 5 %-per-side pad the egui
    /// transform applies. `live_update`/`fit_*`/`update` run upstream
    /// and keep `data.*_bounds` current on both paths, so the volcano
    /// path never needs a parallel user-bounds store.
    #[cfg(feature = "volcano")]
    fn render_volcano_plot<F>(
        &mut self,
        ui: &mut Ui,
        draw_overlays: &mut F,
        traces: &mut TracesCollection,
    ) -> bool
    where
        F: FnMut(
            &mut dyn crate::panels::plot_backend::PlotBackend,
            &ScopeData,
            &TracesCollection,
            &mut Vec<crate::panels::scope_legend::LegendEntryData>,
        ),
    {
        use crate::panels::plot_backend::{
            pad_axis_bounds, unpad_axis_bounds, PlotBackend as _, VolcanoPainterBackend,
        };
        use egui::epaint::RectShape;

        let desired = ui.available_size();
        let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click_and_drag());
        let plot_id = ui.make_persistent_id(format!("scope_plot_{}", self.data.name));
        self.data.plot_id = Some(plot_id);

        let (w, h) = (rect.width() as u32, rect.height() as u32);
        let dark = ui.visuals().dark_mode;
        let mut surf = self.data.volcano_surface.take().unwrap_or_default();
        // The viewport is `pad(data.bounds)` — identical to what the
        // egui path writes into its transform each frame
        // (`x_space`/`y_space` block). `live_update` keeps
        // `data.x_axis.bounds` on the trailing window when live, so
        // a zoomed span (recorded into `time_window` below) keeps
        // scrolling exactly like the egui path.
        let (ix0, ix1) = self.data.x_axis.bounds;
        let (iy0, iy1) = self.data.y_axis.bounds;
        if ix0.is_finite()
            && ix1.is_finite()
            && ix1 > ix0
            && iy0.is_finite()
            && iy1.is_finite()
            && iy1 > iy0
        {
            surf.bounds = (pad_axis_bounds([ix0, ix1]), pad_axis_bounds([iy0, iy1]));
            surf.bounds_external = true;
        }
        // Same tiny-widget label suppression the egui path applies.
        let hide_labels = (
            self.total_widget_size.y < self.min_height_for_x_ticklabels,
            self.total_widget_size.x < self.min_width_for_y_ticklabels,
        );
        let ok = surf.sync_and_render(
            ui.ctx(),
            &self.data,
            traces,
            w,
            h,
            dark,
            ui.visuals().panel_fill,
            Self::volcano_margins_px(h),
            hide_labels,
        );
        if !ok {
            // Vulkan unavailable — permanently fall back to egui_plot.
            self.data.volcano_enabled = false;
            self.data.volcano_surface = Some(surf);
            return false;
        }
        // Trace hover inside the scope. Uses margins_used (the surface
        // may have widened the left margin for long "-X.XXXX" labels)
        // so the overlay axes-rect stays aligned with the figure's.
        let (ml, mr, mb, mt) = if surf.margins_used.2 > 0.0 {
            surf.margins_used
        } else {
            Self::volcano_margins_px(h)
        };
        let axes = egui::Rect::from_min_max(
            egui::pos2(rect.left() + ml, rect.top() + mt),
            egui::pos2(rect.right() - mr, rect.bottom() - mb),
        );
        // One hit-test feeds both the hover-emphasis set and the
        // tooltip below — a second volcano_nearest only runs when the
        // view changed in between (active pan/zoom).
        let near_initial = resp
            .hover_pos()
            .filter(|pos| axes.contains(*pos))
            .map(|pos| volcano_nearest(surf.bounds, axes, pos, &self.data, traces));
        self.data.volcano_scope_hover = near_initial
            .as_ref()
            .map(|n| n.names.clone())
            .unwrap_or_default();
        if let Some(tex) = surf.texture_id() {
            ui.painter().image(
                tex,
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        // The surface may have fitted the first frame — read back the
        // VIEW bounds it actually used (padded).
        let view_initial = surf.bounds;
        self.data.volcano_dropped_frames = surf.dropped_frames;
        self.data.volcano_surface = Some(surf);

        // Input handling: everything happens in VIEW space (the padded
        // bounds) — the same space egui_plot's transform exposes. On a
        // change we store `unpad(view)` back into `data.*_axis.bounds`
        // plus `time_window` — identical to the egui read-back block.
        let mut view = view_initial;
        let mut bounds_changed = false;
        let (mut changed_x, mut changed_y) = (false, false);
        let to_view = |v: ([f64; 2], [f64; 2]), p: egui::Pos2| -> [f64; 2] {
            [
                v.0[0] + (p.x - axes.left()) as f64 / axes.width() as f64 * (v.0[1] - v.0[0]),
                v.1[0] + (axes.bottom() - p.y) as f64 / axes.height() as f64 * (v.1[1] - v.1[0]),
            ]
        };

        // Primary-drag pan (both axes — same as egui_plot).
        if resp.dragged_by(egui::PointerButton::Primary) {
            let d = resp.drag_delta();
            let dx = -(d.x as f64) / axes.width() as f64 * (view.0[1] - view.0[0]);
            let dy = (d.y as f64) / axes.height() as f64 * (view.1[1] - view.1[0]);
            view.0 = [view.0[0] + dx, view.0[1] + dx];
            view.1 = [view.1[0] + dy, view.1[1] + dy];
            bounds_changed = true;
            changed_x = true;
            changed_y = true;
        }

        // Wheel zoom around the hovered point — same factor math as
        // the egui path (`1 ± scroll·0.001`, new = c + (old−c)/f), incl.
        // horizontal-scroll → x zoom and the over-legend guard so the
        // wheel scrolls the legend instead of zooming the plot.
        let scroll = ui.input(|i| i.smooth_scroll_delta);
        let hover_pos = resp.hover_pos();
        let over_legend = self
            .legend_overlay_rect
            .is_some_and(|r| hover_pos.is_some_and(|p| r.contains(p)));
        if (scroll.x != 0.0 || scroll.y != 0.0) && resp.hovered() && !over_legend {
            let mut f = egui::vec2(1.0, 1.0);
            if scroll.y != 0.0 && matches!(self.zoom_mode, ZoomMode::X | ZoomMode::Both) {
                f.x = 1.0 + scroll.y * 0.001;
            } else if scroll.x != 0.0 {
                f.x = 1.0 - scroll.x * 0.001;
            }
            if matches!(self.zoom_mode, ZoomMode::Y | ZoomMode::Both) {
                f.y = 1.0 + scroll.y * 0.001;
            }
            if (f.x != 1.0 || f.y != 1.0)
                && matches!(self.zoom_mode, ZoomMode::X | ZoomMode::Y | ZoomMode::Both)
            {
                if let Some(pos) = hover_pos {
                    let c = to_view(view, pos);
                    view.0 = [
                        c[0] + (view.0[0] - c[0]) / f.x as f64,
                        c[0] + (view.0[1] - c[0]) / f.x as f64,
                    ];
                    view.1 = [
                        c[1] + (view.1[0] - c[1]) / f.y as f64,
                        c[1] + (view.1[1] - c[1]) / f.y as f64,
                    ];
                    bounds_changed = true;
                    changed_x |= f.x != 1.0;
                    changed_y |= f.y != 1.0;
                }
            }
        }

        // Box zoom: secondary drag, honoring ZoomMode (X → full-height
        // band + x-only bounds, Y → transposed, Off → cancelled), with
        // the same clipped band strokes the egui path draws.
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if self.zoom_mode == ZoomMode::Off {
            self.box_zoom_start = None;
        } else if resp.drag_started_by(egui::PointerButton::Secondary) {
            self.box_zoom_start = resp.interact_pointer_pos();
        }
        if self.box_zoom_start.is_some() && escape {
            self.box_zoom_start = None;
        }
        let box_pos = resp.interact_pointer_pos().or(hover_pos);
        if let (Some(a), Some(b)) = (self.box_zoom_start, box_pos) {
            if resp.dragged_by(egui::PointerButton::Secondary) {
                let band = match self.zoom_mode {
                    ZoomMode::X => {
                        egui::Rect::from_x_y_ranges(a.x.min(b.x)..=a.x.max(b.x), axes.y_range())
                    }
                    ZoomMode::Y => {
                        egui::Rect::from_x_y_ranges(axes.x_range(), a.y.min(b.y)..=a.y.max(b.y))
                    }
                    _ => egui::Rect::from_two_pos(a, b),
                };
                let painter = ui.painter().with_clip_rect(axes);
                painter.add(RectShape::stroke(
                    band,
                    0.0,
                    egui::Stroke::new(4.0, egui::Color32::DARK_BLUE),
                    egui::StrokeKind::Middle,
                ));
                painter.add(RectShape::stroke(
                    band,
                    0.0,
                    egui::Stroke::new(2.0, egui::Color32::WHITE),
                    egui::StrokeKind::Middle,
                ));
            }
            if resp.drag_stopped_by(egui::PointerButton::Secondary) {
                // Min/max in DATA space per axis — screen-y is inverted,
                // so `a.min(b)`/`a.max(b)` in screen space would flip y.
                let p0 = to_view(view, a);
                let p1 = to_view(view, b);
                let (lox, hix) = (p0[0].min(p1[0]), p0[0].max(p1[0]));
                let (loy, hiy) = (p0[1].min(p1[1]), p0[1].max(p1[1]));
                match self.zoom_mode {
                    ZoomMode::X => {
                        if hix - lox > 1e-12 {
                            view.0 = [lox, hix];
                            changed_x = true;
                        }
                    }
                    ZoomMode::Y => {
                        if hiy - loy > 1e-12 {
                            view.1 = [loy, hiy];
                            changed_y = true;
                        }
                    }
                    ZoomMode::Both => {
                        if hix - lox > 1e-12 {
                            view.0 = [lox, hix];
                            changed_x = true;
                        }
                        if hiy - loy > 1e-12 {
                            view.1 = [loy, hiy];
                            changed_y = true;
                        }
                    }
                    ZoomMode::Off => {}
                }
                bounds_changed |= changed_x || changed_y;
                self.box_zoom_start = None;
            }
        }

        if bounds_changed {
            // Identical to the egui read-back block (~2196): store the
            // INNER bounds, update `time_window` on x changes (this is
            // what keeps autoscroll running at the zoomed span), and
            // clear auto_fit on the changed axes.
            let (nx0, nx1) = {
                let r = unpad_axis_bounds(view.0);
                (r[0], r[1])
            };
            let (ny0, ny1) = {
                let r = unpad_axis_bounds(view.1);
                (r[0], r[1])
            };
            self.data.x_axis.bounds = (nx0, nx1);
            self.data.y_axis.bounds = (ny0, ny1);
            if changed_x {
                self.data.x_axis.auto_fit = false;
                self.data.time_window = nx1 - nx0;
            }
            if changed_y {
                self.data.y_axis.auto_fit = false;
            }
            if let Some(ctrl) = &self.event_ctrl {
                let mut evt = crate::events::PlotEvent::new(
                    crate::events::EventKind::ZOOM | crate::events::EventKind::PAN,
                );
                evt.view_change = Some(crate::events::ViewChangeMeta {
                    x_range: Some(self.data.x_axis.bounds),
                    y_range: Some(self.data.y_axis.bounds),
                    scope_id: Some(self.data.id),
                    scope_type: Some(self.data.scope_type),
                });
                ctrl.emit_filtered(evt);
            }
            self.pending_view_change = Some(crate::events::ViewChangeMeta {
                x_range: Some(self.data.x_axis.bounds),
                y_range: Some(self.data.y_axis.bounds),
                scope_id: Some(self.data.id),
                scope_type: Some(self.data.scope_type),
            });
        }

        // Legend entries — identical labels/ids/order to the egui
        // path: XY scopes list pairs only; time scopes list traces.
        // The newest-point highlight shares its owner's item id so it
        // merges into the same legend entry instead of adding a
        // separate "(last)" row.
        let mut legend_entries: Vec<crate::panels::scope_legend::LegendEntryData> = Vec::new();
        let mut last_marks: Vec<(
            egui_plot::ItemId,
            String,
            [f64; 2],
            crate::data::trace_look::TraceLook,
        )> = Vec::new();
        if self.data.scope_type == ScopeType::XYScope && !self.data.xy_pairs.is_empty() {
            const TOL: f64 = 1e-9;
            for (x_name, y_name, pair_look, _pair_color) in self.data.xy_pairs.iter() {
                let (Some(x_name), Some(y_name)) = (x_name, y_name) else {
                    continue;
                };
                let (Some(x_tr), Some(y_tr)) = (traces.get_trace(x_name), traces.get_trace(y_name))
                else {
                    continue;
                };
                let (Some(x_pts), Some(y_pts)) = (
                    traces.get_points_ref(x_name, self.data.paused),
                    traces.get_points_ref(y_name, self.data.paused),
                ) else {
                    continue;
                };
                let joined = TracesCollection::join_xy_points(x_pts, y_pts, TOL);
                if joined.is_empty() {
                    continue;
                }
                let pair_id = crate::panels::scope_legend::xy_pair_item_id(x_name, y_name);
                let legend_label = xy_pair_legend_label(
                    self.data.show_info_in_legend,
                    traces,
                    x_name,
                    y_name,
                    &y_tr.info,
                );
                legend_entries.push(crate::panels::scope_legend::LegendEntryData {
                    id: pair_id,
                    label: legend_label.clone(),
                    color: pair_look.color,
                    member_ids: Vec::new(),
                    parent: None,
                });
                if pair_look.highlight_newest_point && pair_look.visible {
                    let last = *joined.last().unwrap();
                    // last-point in *linear* space — the overlay painter
                    // applies log like the egui path does on push.
                    last_marks.push((
                        pair_id,
                        legend_label.clone(),
                        [last[0] + x_tr.offset, last[1] + y_tr.offset],
                        pair_look.clone(),
                    ));
                }
            }
        } else {
            for name in self.data.trace_order.iter() {
                let Some(tr) = traces.get_trace(name) else {
                    continue;
                };
                let legend_label =
                    trace_legend_label(self.data.show_info_in_legend, traces, name, &tr.info);
                legend_entries.push(crate::panels::scope_legend::LegendEntryData {
                    id: crate::panels::scope_legend::trace_item_id(name),
                    label: legend_label.clone(),
                    color: tr.look.color,
                    member_ids: Vec::new(),
                    parent: None,
                });
                if tr.look.highlight_newest_point && tr.look.visible {
                    if let Some(p) = traces
                        .get_points_ref(name, self.data.paused)
                        .and_then(|b| b.back())
                    {
                        last_marks.push((
                            crate::panels::scope_legend::trace_item_id(name),
                            legend_label.clone(),
                            [p[0], p[1] + tr.offset],
                            tr.look.clone(),
                        ));
                    }
                }
            }
        }

        // Overlay items (thresholds, triggers, measurement markers and
        // the XY last-point markers) render through the painter backend
        // with the VIEW bounds — the same transform egui_plot exposes.
        let mut vpb_transform = egui_plot::PlotTransform::new(
            axes,
            egui_plot::PlotBounds::from_min_max([view.0[0], view.1[0]], [view.0[1], view.1[1]]),
            egui::Vec2b::new(false, false),
        );
        {
            let bounds =
                egui_plot::PlotBounds::from_min_max([view.0[0], view.1[0]], [view.0[1], view.1[1]]);
            let mut vpb = VolcanoPainterBackend::new(ui, &resp, axes, bounds);
            // Newest-point markers — same `Points` item the egui path
            // draws; the owner's item id keeps it under the same
            // legend entry (hover/hide follow the trace or pair).
            for (id, label, p, pl) in last_marks.iter() {
                let (lx, ly) = {
                    let x = if self.data.x_axis.log_scale && p[0] > 0.0 {
                        p[0].log10()
                    } else {
                        p[0]
                    };
                    let y = if self.data.y_axis.log_scale && p[1] > 0.0 {
                        p[1].log10()
                    } else {
                        p[1]
                    };
                    (x, y)
                };
                if lx.is_finite() && ly.is_finite() {
                    let radius = (pl.point_size.max(0.5) * 2.0).max(2.0);
                    vpb.points(
                        egui_plot::Points::new(label.clone(), vec![[lx, ly]])
                            .id(*id)
                            .radius(radius)
                            .shape(pl.marker)
                            .color(pl.color),
                    );
                }
            }
            draw_overlays(&mut vpb, &self.data, traces, &mut legend_entries);
            // Overlays may mutate bounds (set_plot_bounds_x/y) — write
            // the new VIEW back as inner bounds, like the egui
            // read-back.
            let vb = vpb.plot_bounds();
            let (nx0, nx1) = (vb.min()[0], vb.max()[0]);
            let (ny0, ny1) = (vb.min()[1], vb.max()[1]);
            if (nx0, nx1) != (view.0[0], view.0[1]) || (ny0, ny1) != (view.1[0], view.1[1]) {
                view.0 = [nx0, nx1];
                view.1 = [ny0, ny1];
                let ix = unpad_axis_bounds(view.0);
                let iy = unpad_axis_bounds(view.1);
                if ix != [self.data.x_axis.bounds.0, self.data.x_axis.bounds.1] {
                    self.data.x_axis.bounds = (ix[0], ix[1]);
                    self.data.x_axis.auto_fit = false;
                    self.data.time_window = ix[1] - ix[0];
                }
                if iy != [self.data.y_axis.bounds.0, self.data.y_axis.bounds.1] {
                    self.data.y_axis.bounds = (iy[0], iy[1]);
                    self.data.y_axis.auto_fit = false;
                }
                vpb_transform = egui_plot::PlotTransform::new(
                    axes,
                    egui_plot::PlotBounds::from_min_max(
                        [view.0[0], view.1[0]],
                        [view.0[1], view.1[1]],
                    ),
                    egui::Vec2b::new(false, false),
                );
            }
        }

        // Fold declared vector/matrix elements into group header rows.
        crate::panels::scope_legend::group_vector_legend_entries(
            &mut legend_entries,
            &traces.vectors,
        );
        self.data.legend_entry_count = legend_entries.len();
        // Legend overlay (same Area + PlotMemory channel as egui path).
        // Suppression mirrors the egui path: force-hide + thresholds
        // against the TOTAL widget size (not the plot rect).
        let hide_legend = self.data.force_hide_legend
            || (self.min_width_for_legend > 0.0
                && self.total_widget_size.x < self.min_width_for_legend)
            || (self.min_height_for_legend > 0.0
                && self.total_widget_size.y < self.min_height_for_legend);
        self.legend_overlay_rect = None;
        self.data.legend_overlay_rect = None;
        if self.data.show_legend && !hide_legend && !legend_entries.is_empty() {
            // Volcano path: `data.legend_hidden_items` is the source of
            // truth — PlotMemory only exists once the egui plot.show
            // path ran, which on a volcano-only machine is never, and
            // used to skip the legend block entirely (legend never shown).
            let mut hidden = std::mem::take(&mut self.data.legend_hidden_items);
            // Union in PlotMemory's set when it exists — externally
            // injected hidden items (or a prior egui-path render) must
            // not be wiped by the mirror-back below.
            if let Some(mem) = egui_plot::PlotMemory::load(ui.ctx(), plot_id) {
                hidden.extend(mem.hidden_items.iter().copied());
            }
            if let Some(res) = crate::panels::scope_legend::render_scope_legend(
                ui,
                axes,
                self.data.legend_position,
                &legend_entries,
                self.data.id,
                |id| hidden.contains(id),
            ) {
                self.legend_overlay_rect = res.rect;
                self.data.legend_overlay_rect =
                    res.rect.map(|r| [r.left(), r.top(), r.right(), r.bottom()]);
                hidden.clear();
                hidden.extend(res.hidden_items.iter().copied());
                self.legend_hovered_item = res.hovered_item;
                // Keep PlotMemory in sync when it exists (hybrid use).
                if let Some(mut mem) = egui_plot::PlotMemory::load(ui.ctx(), plot_id) {
                    mem.hidden_items.clear();
                    mem.hidden_items.extend(res.hidden_items.iter().copied());
                    mem.hovered_legend_item = res.hovered_item;
                    mem.store(ui.ctx(), plot_id);
                }
            }
            self.data.legend_hidden_items = hidden;
            // Right-click on the hovered legend item: isolate it, or
            // re-show everything when already isolated (same as egui).
            if let Some(hovered_id) = self.legend_hovered_item {
                if ui.input(|i| i.pointer.secondary_clicked()) && resp.contains_pointer() {
                    let hidden = &mut self.data.legend_hidden_items;
                    crate::panels::scope_legend::isolate_legend_entry(
                        &legend_entries,
                        hovered_id,
                        hidden,
                    );
                    // Mirror into PlotMemory when present (hybrid use).
                    if let Some(mut mem) = egui_plot::PlotMemory::load(ui.ctx(), plot_id) {
                        mem.hidden_items.clear();
                        mem.hidden_items.extend(hidden.iter().copied());
                        mem.store(ui.ctx(), plot_id);
                    }
                }
            }
        }

        // Hidden items → look.visible + published set — the same
        // post-legend sync the egui path runs (shared helper).
        self.sync_legend_hidden_to_looks(ui.ctx(), plot_id, traces, hide_legend);

        // Click / double-click semantics — identical to the egui path
        // via the shared handler (fit-on-double-click, clicked_point,
        // pause-on-click, measurement capture, CLICK/PAUSE events).
        self.handle_plot_click(&resp, &vpb_transform, traces);

        // Hover coordinate tooltip — mirrors egui_plot's
        // label_formatter: nearest visible data point within ~10pt
        // shows its label + coords; elsewhere just the hovered coords.
        // Only inside the axes rect — hovering the tick-label / axis
        // margins must not show a popup (egui_plot gates on the plot
        // area too).
        if resp.hovered() {
            if let Some(pos) = hover_pos.filter(|p| axes.contains(*p)) {
                let near = if view == view_initial {
                    near_initial.clone().unwrap_or(VolcanoNear {
                        tip: None,
                        names: Vec::new(),
                    })
                } else {
                    volcano_nearest(view, axes, pos, &self.data, traces)
                };
                let ([px, py], name) = near.tip.unwrap_or((to_view(view, pos), String::new()));
                let x = if self.data.x_axis.log_scale {
                    10f64.powf(px)
                } else {
                    px
                };
                let y = if self.data.y_axis.log_scale {
                    10f64.powf(py)
                } else {
                    py
                };
                let x_str = self.data.x_axis.format_value(x, None);
                let y_str = self.data.y_axis.format_value(y, None);
                let text = if name.is_empty() {
                    format!("x = {x_str}\ny = {y_str}")
                } else {
                    format!("{name}\nx = {x_str}\ny = {y_str}")
                };
                // `resp.show_tooltip_ui` anchors to the whole widget
                // rect (top-left). Position an explicit Area at the
                // pointer instead — egui_plot's tooltip follows it.
                egui::Area::new(egui::Id::unique("vol_hover_tip"))
                    .order(egui::Order::Tooltip)
                    .pivot(egui::Align2::LEFT_BOTTOM)
                    .fixed_pos(pos + egui::vec2(14.0, -8.0))
                    .interactable(false)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            ui.label(text);
                        });
                    });
            }
        }

        // Drag-and-drop of traces from the traces panel — same as egui.
        self.handle_trace_drop(ui, &resp);

        // Geometry for tests/debug — `[l,t,r,b]` like the egui path;
        // `last_plot_bounds` reports the VIEW (padded) bounds like the
        // egui transform does.
        self.data.last_plot_screen_rect =
            Some([rect.left(), rect.top(), rect.right(), rect.bottom()]);
        self.data.last_axes_screen_rect =
            Some([axes.left(), axes.top(), axes.right(), axes.bottom()]);
        self.data.last_plot_bounds = Some((view.0, view.1));
        self.data.rendered_this_frame = true;
        true
    }

    fn render_plot<F>(&mut self, ui: &mut Ui, mut draw_overlays: F, traces: &mut TracesCollection)
    where
        F: FnMut(
            &mut dyn crate::panels::plot_backend::PlotBackend,
            &ScopeData,
            &TracesCollection,
            &mut Vec<crate::panels::scope_legend::LegendEntryData>,
        ),
    {
        // Determine whether tick labels should be suppressed based on the TOTAL
        // widget size (including top bar, sidebars, etc.) so the decision is
        // stable and doesn't jump as sub-panels are toggled.
        let hide_y_labels = self.total_widget_size.x < self.min_width_for_y_ticklabels;
        let hide_x_labels = self.total_widget_size.y < self.min_height_for_x_ticklabels;
        let hide_legend = self.data.force_hide_legend
            || (self.min_width_for_legend > 0.0
                && self.total_widget_size.x < self.min_width_for_legend)
            || (self.min_height_for_legend > 0.0
                && self.total_widget_size.y < self.min_height_for_legend);

        let y_log = self.data.y_axis.log_scale;
        let x_log = self.data.x_axis.log_scale;
        let show_grid = self.data.show_grid;
        // The id under which egui_plot stores this plot's `PlotMemory`. It is
        // pinned explicitly via `.id()` so that `PlotMemory::load`/`store`
        // calls below always hit the same entry — deriving it a second time
        // risks producing a different id whenever egui_plot changes how it
        // turns `Plot::new`'s salt into an id.
        let plot_id = ui.make_persistent_id(format!("scope_plot_{}", self.data.name));
        self.data.plot_id = Some(plot_id);

        if self.data.scope_type.is_3d() {
            let event_ctrl = self.event_ctrl.clone();
            let output = crate::panels::scope3d_render::render_xyz_scope(
                ui,
                &mut self.data,
                traces,
                &mut draw_overlays,
                event_ctrl.as_ref(),
            );
            if let Some(paused) = output.pause_change {
                self.pending_pause = Some(paused);
            }
            return;
        }

        #[cfg(feature = "volcano")]
        let volcano = self.data.volcano_enabled;
        let mut plot = Plot::new(format!("scope_plot_{}", self.data.name))
            .id(plot_id)
            .allow_scroll(false)
            .allow_zoom(false)
            .allow_boxed_zoom(false)
            // egui_plot's default `log_grid_spacer(10)` returns no marks once
            // `base_step_size` (axis_span / frame_px * grid_spacing.min) drops
            // below `f64::EPSILON` — i.e. a visible span of ~1e-14 at typical
            // plot heights — which makes all tick labels and grid lines
            // disappear at deep zoom. `uniform_grid_spacer` runs the same mark
            // generation without that early-out; `grid_step_sizes` mirrors the
            // built-in power-of-10 step selection.
            .x_grid_spacer(egui_plot::uniform_grid_spacer(grid_step_sizes))
            .y_grid_spacer(egui_plot::uniform_grid_spacer(grid_step_sizes))
            .show_grid(egui::Vec2b::new(show_grid, show_grid))
            // When tick labels are hidden (thresholds set above available size), also
            // suppress the egui_plot axis space reservation so the plot fills the full
            // widget width without a black gutter on the left (Y axis) or bottom (X axis).
            .show_axes(egui::Vec2b::new(!hide_x_labels, !hide_y_labels));
        // VolcanoPlot mode: the whole egui_plot path is skipped —
        // `render_volcano_plot` draws series through the VolcanoPlot
        // texture and handles interaction itself.
        #[allow(unused_mut)]
        let mut volcano_ok = false;
        #[cfg(feature = "volcano")]
        if volcano && self.render_volcano_plot(ui, &mut draw_overlays, traces) {
            return;
        }
        if !hide_x_labels {
            if let Some(label) = self.data.axis_label_text(traces, true) {
                plot = plot.x_axis_label(label);
            }
        }
        if !hide_y_labels {
            if let Some(label) = self.data.axis_label_text(traces, false) {
                plot = plot.y_axis_label(label);
            }
        }
        // No `.legend(...)` — liveplot renders its own scrollable legend
        // overlay after `plot.show` (see `scope_legend` module).
        let plot = plot
            .x_axis_formatter(|x, _range| {
                if hide_x_labels {
                    return String::new();
                }
                let x_value = if x_log { 10f64.powf(x.value) } else { x.value };
                self.data
                    .x_axis
                    .format_value(x_value, Some(x.step_size.abs()))
            })
            .y_axis_formatter(|y, _range| {
                if hide_y_labels {
                    return String::new();
                }
                // Scientific ticks with optional unit, apply inverse log mapping for display
                let y_value = if y_log { 10f64.powf(y.value) } else { y.value };
                self.data
                    .y_axis
                    .format_value(y_value, Some(y.step_size.abs()))
            })
            .label_formatter(|pos| {
                use egui_plot::HoverPosition;
                let (name, value) = match pos {
                    HoverPosition::NearDataPoint {
                        plot_name,
                        position,
                        ..
                    } => (*plot_name, *position),
                    HoverPosition::Elsewhere { position } => ("", *position),
                };
                let x = if x_log { 10f64.powf(value.x) } else { value.x };
                let y = if y_log { 10f64.powf(value.y) } else { value.y };
                // For time axes this routes through TimeFormatter; for value axes numeric.
                // For XY scopes both axes are value-typed, so both format numerically.
                let x_str = self.data.x_axis.format_value(x, None);
                let y_str = self.data.y_axis.format_value(y, None);
                if name.is_empty() {
                    Some(format!("x = {}\ny = {}", x_str, y_str))
                } else {
                    Some(format!("{}\nx = {}\ny = {}", name, x_str, y_str))
                }
            });

        // Legend entries for the custom scrollable overlay — populated by the
        // trace loops below and by `draw_overlays` (panel overlays).
        let mut legend_entries: Vec<crate::panels::scope_legend::LegendEntryData> = Vec::new();

        let plot_resp = plot.show(ui, |plot_ui| {
            // Handle wheel zoom around hovered point
            let resp = plot_ui.response();

            let is_box_zoom_dragging =
                resp.dragged_by(egui::PointerButton::Secondary) && resp.is_pointer_button_down_on();
            let is_box_zoom_finished = resp.drag_stopped_by(egui::PointerButton::Secondary);
            let is_panning =
                resp.dragged_by(egui::PointerButton::Primary) && resp.is_pointer_button_down_on();

            let scroll_data = resp.ctx.input(|i| i.smooth_scroll_delta);
            // Capture hover_pos before mutable plot_ui calls to avoid borrow conflict
            let hover_pos = resp.hover_pos();
            // Don't zoom the plot when the pointer is over the scrollable
            // legend overlay — the wheel scrolls the legend instead.
            let over_legend = self
                .legend_overlay_rect
                .is_some_and(|r| hover_pos.is_some_and(|p| r.contains(p)));
            let is_zooming_with_wheel =
                (scroll_data.x != 0.0 || scroll_data.y != 0.0) && resp.hovered() && !over_legend;
            // Tracks the pointer even when it leaves the plot area during a drag,
            // so releasing outside the scope still zooms to the larger rectangle.
            let box_zoom_pos = resp.interact_pointer_pos().or(hover_pos);
            // Escape cancels an in-progress box-zoom drag: egui stops the drag
            // without emitting `drag_stopped_by`, so we must clear the start
            // state ourselves, otherwise the selection rectangle would remain
            // drawn indefinitely. Captured here (before mutable plot_ui calls)
            // to avoid borrow conflicts.
            let escape_pressed = resp.ctx.input(|i| i.key_pressed(egui::Key::Escape));

            let bounds_changed =
                is_box_zoom_dragging || is_box_zoom_finished || is_panning || is_zooming_with_wheel;

            // Capture screen width for envelope bucket sizing
            let screen_width = resp.rect.width().max(1.0) as usize;

            if is_zooming_with_wheel {
                let mut zoom_factor = egui::Vec2::new(1.0, 1.0);
                if scroll_data.y != 0.0
                    && (self.zoom_mode == ZoomMode::X || self.zoom_mode == ZoomMode::Both)
                {
                    zoom_factor.x = 1.0 + scroll_data.y * 0.001;
                } else if scroll_data.x != 0.0 {
                    zoom_factor.x = 1.0 - scroll_data.x * 0.001;
                }
                if self.zoom_mode == ZoomMode::Y || self.zoom_mode == ZoomMode::Both {
                    zoom_factor.y = 1.0 + scroll_data.y * 0.001;
                }

                plot_ui.zoom_bounds_around_hovered(zoom_factor);
            }

            // Custom box zoom that respects ZoomMode
            if self.zoom_mode != ZoomMode::Off {
                if is_box_zoom_dragging && self.box_zoom_start.is_none() {
                    self.box_zoom_start = box_zoom_pos;
                }
                if is_box_zoom_finished {
                    if let (Some(start), Some(end)) = (self.box_zoom_start, box_zoom_pos) {
                        let p0 = plot_ui.plot_from_screen(start);
                        let p1 = plot_ui.plot_from_screen(end);
                        let (x_min, x_max) = (p0.x.min(p1.x), p0.x.max(p1.x));
                        let (y_min, y_max) = (p0.y.min(p1.y), p0.y.max(p1.y));
                        match self.zoom_mode {
                            ZoomMode::X => {
                                if x_max > x_min {
                                    plot_ui.set_plot_bounds_x(x_min..=x_max);
                                }
                            }
                            ZoomMode::Y => {
                                if y_max > y_min {
                                    plot_ui.set_plot_bounds_y(y_min..=y_max);
                                }
                            }
                            ZoomMode::Both => {
                                if x_max > x_min && y_max > y_min {
                                    plot_ui.set_plot_bounds_x(x_min..=x_max);
                                    plot_ui.set_plot_bounds_y(y_min..=y_max);
                                }
                            }
                            ZoomMode::Off => {}
                        }
                    }
                    self.box_zoom_start = None;
                }
            } else {
                self.box_zoom_start = None;
            }

            // Escape cancels an in-progress box-zoom drag: egui stops the drag
            // without emitting `drag_stopped_by`, so we must clear the start
            // state ourselves, otherwise the selection rectangle would remain
            // drawn indefinitely.
            if self.box_zoom_start.is_some() && escape_pressed {
                self.box_zoom_start = None;
            }

            // Apply bounds: X follows latest time using time_window; Y respects manual limits if valid
            if !bounds_changed {
                let (x_min, x_max) = self.data.x_axis.bounds;
                let x_space = (x_max - x_min) * 0.05;
                plot_ui.set_plot_bounds_x(x_min - x_space..=x_max + x_space);

                let (y_min, y_max) = self.data.y_axis.bounds;
                let y_space = (y_max - y_min) * 0.05;
                plot_ui.set_plot_bounds_y(y_min - y_space..=y_max + y_space);
            }

            // Draw traces
            if self.data.scope_type == ScopeType::XYScope && !self.data.xy_pairs.is_empty() {
                let tol = 1e-9_f64;
                let pairs = self.data.xy_pairs.clone();
                for (x_name, y_name, pair_look, pair_color) in pairs.into_iter() {
                    let x_axis_name = TraceRef::new("x");
                    let y_axis_name = TraceRef::new("y");
                    let x_key = x_name.as_ref().unwrap_or(&x_axis_name);
                    let y_key = y_name.as_ref().unwrap_or(&y_axis_name);
                    let label_info = y_name
                        .as_ref()
                        .and_then(|name| traces.get_trace(name))
                        .or_else(|| x_name.as_ref().and_then(|name| traces.get_trace(name)))
                        .map(|tr| tr.info.as_str())
                        .unwrap_or("");
                    let legend_label = xy_pair_legend_label(
                        self.data.show_info_in_legend,
                        traces,
                        x_key,
                        y_key,
                        label_info,
                    );
                    let pair_id = crate::panels::scope_legend::xy_pair_item_id(x_key, y_key);
                    legend_entries.push(crate::panels::scope_legend::LegendEntryData {
                        id: pair_id,
                        label: legend_label.clone(),
                        color: pair_look.color,
                        member_ids: Vec::new(),
                        parent: None,
                    });
                    let member_visible = |name: &Option<TraceRef>| {
                        name.as_ref().is_none_or(|name| {
                            traces.get_trace(name).is_none_or(|tr| tr.look.visible)
                        })
                    };
                    if !pair_look.visible || !member_visible(&x_name) || !member_visible(&y_name) {
                        continue;
                    }
                    let mut derived: Vec<[f64; 2]> = Vec::new();
                    let mut raw_times: Vec<f64> = Vec::new();
                    let mut raw_values: Vec<f64> = Vec::new();

                    let x_transform = |x_lin: f64| {
                        if self.data.x_axis.log_scale {
                            if x_lin > 0.0 {
                                x_lin.log10()
                            } else {
                                f64::NAN
                            }
                        } else {
                            x_lin
                        }
                    };
                    let y_transform = |y_lin: f64| {
                        if self.data.y_axis.log_scale {
                            if y_lin > 0.0 {
                                y_lin.log10()
                            } else {
                                f64::NAN
                            }
                        } else {
                            y_lin
                        }
                    };
                    let push_point = |derived: &mut Vec<[f64; 2]>,
                                      raw_times: &mut Vec<f64>,
                                      raw_values: &mut Vec<f64>,
                                      x_lin: f64,
                                      y_lin: f64,
                                      time: f64| {
                        derived.push([x_transform(x_lin), y_transform(y_lin)]);
                        raw_times.push(time);
                        raw_values.push(y_lin);
                    };
                    let push_break =
                        |derived: &mut Vec<[f64; 2]>,
                         raw_times: &mut Vec<f64>,
                         raw_values: &mut Vec<f64>| {
                            derived.push([f64::NAN, f64::NAN]);
                            raw_times.push(f64::NAN);
                            raw_values.push(f64::NAN);
                        };
                    let x_intervals: Vec<(f64, f64)> = traces
                        .global_axes
                        .get(&crate::data::axis1d::GlobalAxis::X)
                        .map(|axis| {
                            axis.intervals
                                .iter()
                                .map(|interval| (interval.min, interval.max))
                                .collect()
                        })
                        .filter(|intervals: &Vec<(f64, f64)>| !intervals.is_empty())
                        .unwrap_or_else(|| vec![self.data.x_axis.bounds]);
                    let y_intervals: Vec<(f64, f64)> = traces
                        .global_axes
                        .get(&crate::data::axis1d::GlobalAxis::Y)
                        .map(|axis| {
                            axis.intervals
                                .iter()
                                .map(|interval| (interval.min, interval.max))
                                .collect()
                        })
                        .filter(|intervals: &Vec<(f64, f64)>| !intervals.is_empty())
                        .unwrap_or_else(|| vec![self.data.y_axis.bounds]);

                    match (&x_name, &y_name) {
                        (Some(x_name), Some(y_name)) => {
                            let (Some(x_tr), Some(y_tr)) =
                                (traces.get_trace(x_name), traces.get_trace(y_name))
                            else {
                                continue;
                            };
                            let x_pts = traces.get_points_ref(x_name, self.data.paused);
                            let y_pts = traces.get_points_ref(y_name, self.data.paused);
                            let (Some(x_pts), Some(y_pts)) = (x_pts, y_pts) else {
                                continue;
                            };
                            let x_dep = traces
                                .axis_dependencies
                                .get(x_name)
                                .copied()
                                .unwrap_or_default();
                            let y_dep = traces
                                .axis_dependencies
                                .get(y_name)
                                .copied()
                                .unwrap_or_default();
                            let x_spatial = crate::data::scope::spatial_only_axis_dependency(x_dep);
                            let y_spatial = crate::data::scope::spatial_only_axis_dependency(y_dep);
                            if x_spatial != y_spatial {
                                // Compose a spatial-axis lookup curve with the current value
                                // of the time-dependent channel. This makes rows such as
                                // X=f(x), Y=g(t) produce the moving point (f(g(t)), g(t))
                                // instead of attempting to join an axis coordinate with a
                                // timestamp (which almost never overlaps numerically).
                                let (
                                    function_pts,
                                    temporal_pts,
                                    function_offset,
                                    temporal_offset,
                                    function_is_x,
                                ) = if x_spatial {
                                    (x_pts, y_pts, x_tr.offset, y_tr.offset, true)
                                } else {
                                    (y_pts, x_pts, y_tr.offset, x_tr.offset, false)
                                };
                                for ([x, y], time) in compose_spatial_temporal_points(
                                    function_pts,
                                    temporal_pts,
                                    function_offset,
                                    temporal_offset,
                                    function_is_x,
                                ) {
                                    push_point(
                                        &mut derived,
                                        &mut raw_times,
                                        &mut raw_values,
                                        x,
                                        y,
                                        time,
                                    );
                                }
                            } else {
                                let mut i = 0usize;
                                let mut j = 0usize;
                                while i < x_pts.len() && j < y_pts.len() {
                                    let tx = x_pts[i][0];
                                    let ty = y_pts[j][0];
                                    let dt = tx - ty;
                                    if dt.abs() <= tol {
                                        push_point(
                                            &mut derived,
                                            &mut raw_times,
                                            &mut raw_values,
                                            x_pts[i][1] + x_tr.offset,
                                            y_pts[j][1] + y_tr.offset,
                                            tx,
                                        );
                                        i += 1;
                                        j += 1;
                                    } else if dt < 0.0 {
                                        i += 1;
                                    } else {
                                        j += 1;
                                    }
                                }
                            }
                        }
                        (None, Some(y_name)) => {
                            let Some(y_tr) = traces.get_trace(y_name) else {
                                continue;
                            };
                            let Some(y_pts) = traces.get_points_ref(y_name, self.data.paused)
                            else {
                                continue;
                            };
                            if y_pts.is_empty() {
                                continue;
                            }
                            let dep = traces
                                .axis_dependencies
                                .get(y_name)
                                .copied()
                                .unwrap_or_default();
                            let newest = y_pts.back().map(|p| p[0]).unwrap_or(0.0);
                            if dep.x {
                                // Axis-dependent math outputs are already sampled on the
                                // independent x coordinate: their point x-coordinate is x,
                                // not a timestamp. Split disjoint multi-interval ranges.
                                let axis =
                                    traces.global_axes.get(&crate::data::axis1d::GlobalAxis::X);
                                for (idx, p) in y_pts.iter().enumerate() {
                                    if idx > 0
                                        && axis.is_some_and(|axis| {
                                            idx < axis.samples.len()
                                                && !axis.same_interval(idx - 1, idx)
                                        })
                                    {
                                        push_break(&mut derived, &mut raw_times, &mut raw_values);
                                    }
                                    push_point(
                                        &mut derived,
                                        &mut raw_times,
                                        &mut raw_values,
                                        p[0],
                                        p[1] + y_tr.offset,
                                        newest,
                                    );
                                }
                            } else {
                                // A time-only row on the independent x axis is a horizontal
                                // line. Retain samples from the configured fade window and
                                // draw newer lines over the older ghosts.
                                let fade = self.data.x_axis.fade_seconds;
                                let cutoff = if fade > 0.0 { newest - fade } else { newest };
                                let mut selected: Vec<(f64, f64)> = y_pts
                                    .iter()
                                    .filter(|p| p[0] >= cutoff - 1e-12)
                                    .map(|p| (p[0], p[1] + y_tr.offset))
                                    .collect();
                                if selected.is_empty() {
                                    if let Some(p) = y_pts.back() {
                                        selected.push((p[0], p[1] + y_tr.offset));
                                    }
                                }
                                let stride = (selected.len() / 160).max(1);
                                for (idx, (time, value)) in selected.iter().copied().enumerate() {
                                    if !idx.is_multiple_of(stride) && idx + 1 != selected.len() {
                                        continue;
                                    }
                                    for (lo, hi) in &x_intervals {
                                        push_point(
                                            &mut derived,
                                            &mut raw_times,
                                            &mut raw_values,
                                            *lo,
                                            value,
                                            time,
                                        );
                                        push_point(
                                            &mut derived,
                                            &mut raw_times,
                                            &mut raw_values,
                                            *hi,
                                            value,
                                            time,
                                        );
                                        push_break(&mut derived, &mut raw_times, &mut raw_values);
                                    }
                                }
                            }
                        }
                        (Some(x_name), None) => {
                            let Some(x_tr) = traces.get_trace(x_name) else {
                                continue;
                            };
                            let Some(x_pts) = traces.get_points_ref(x_name, self.data.paused)
                            else {
                                continue;
                            };
                            if x_pts.is_empty() {
                                continue;
                            }
                            let dep = traces
                                .axis_dependencies
                                .get(x_name)
                                .copied()
                                .unwrap_or_default();
                            let newest = x_pts.back().map(|p| p[0]).unwrap_or(0.0);
                            if dep.y {
                                let axis =
                                    traces.global_axes.get(&crate::data::axis1d::GlobalAxis::Y);
                                for (idx, p) in x_pts.iter().enumerate() {
                                    if idx > 0
                                        && axis.is_some_and(|axis| {
                                            idx < axis.samples.len()
                                                && !axis.same_interval(idx - 1, idx)
                                        })
                                    {
                                        push_break(&mut derived, &mut raw_times, &mut raw_values);
                                    }
                                    push_point(
                                        &mut derived,
                                        &mut raw_times,
                                        &mut raw_values,
                                        p[1] + x_tr.offset,
                                        p[0],
                                        newest,
                                    );
                                }
                            } else {
                                let fade = self
                                    .data
                                    .y_axis
                                    .fade_seconds
                                    .max(self.data.x_axis.fade_seconds);
                                let cutoff = if fade > 0.0 { newest - fade } else { newest };
                                let selected: Vec<(f64, f64)> = x_pts
                                    .iter()
                                    .filter(|p| p[0] >= cutoff - 1e-12)
                                    .map(|p| (p[0], p[1] + x_tr.offset))
                                    .collect();
                                let stride = (selected.len() / 160).max(1);
                                for (idx, (time, value)) in selected.iter().copied().enumerate() {
                                    if !idx.is_multiple_of(stride) && idx + 1 != selected.len() {
                                        continue;
                                    }
                                    for (lo, hi) in &y_intervals {
                                        push_point(
                                            &mut derived,
                                            &mut raw_times,
                                            &mut raw_values,
                                            value,
                                            *lo,
                                            time,
                                        );
                                        push_point(
                                            &mut derived,
                                            &mut raw_times,
                                            &mut raw_values,
                                            value,
                                            *hi,
                                            time,
                                        );
                                        push_break(&mut derived, &mut raw_times, &mut raw_values);
                                    }
                                }
                            }
                        }
                        (None, None) => {
                            // Explicitly show the axis identity row as y=x. In practice
                            // rows are normally created by dropping a dependent trace,
                            // but this makes the default visible and editable.
                            for (lo, hi) in &x_intervals {
                                push_point(
                                    &mut derived,
                                    &mut raw_times,
                                    &mut raw_values,
                                    *lo,
                                    *lo,
                                    0.0,
                                );
                                push_point(
                                    &mut derived,
                                    &mut raw_times,
                                    &mut raw_values,
                                    *hi,
                                    *hi,
                                    0.0,
                                );
                                push_break(&mut derived, &mut raw_times, &mut raw_values);
                            }
                        }
                    }

                    if derived.is_empty() {
                        continue;
                    }
                    let scalar_values: Vec<f64> = if matches!(pair_color, Color3DSource::Fixed) {
                        Vec::new()
                    } else {
                        raw_times
                            .iter()
                            .zip(raw_values.iter())
                            .map(|(time, value)| {
                                scalar_color_value(&pair_color, traces, *time, *value)
                                    .unwrap_or(f64::NAN)
                            })
                            .collect()
                    };

                    // Use per-pair style.
                    let mut color = pair_look.color;
                    let mut width: f32 = pair_look.width.max(0.1);
                    let style = pair_look.style;

                    // Canonical item id and legend entry were emitted before
                    // geometry generation so hidden/empty rows remain reactivatable.
                    if let Some(hov) = &traces.hover_trace {
                        // Hover on either trace highlights this pair.
                        let is_pair_hover = x_name.as_ref().is_some_and(|name| hov.contains(name))
                            || y_name.as_ref().is_some_and(|name| hov.contains(name));
                        if !is_pair_hover {
                            color = Color32::from_rgba_unmultiplied(
                                color.r(),
                                color.g(),
                                color.b(),
                                40,
                            );
                        } else {
                            width = (width * 1.6).max(width + 1.0);
                        }
                    }

                    if !volcano_ok {
                        if !scalar_values.is_empty() || self.data.x_axis.fade_seconds > 0.0 {
                            // Scalar/age-colored rows are painted as a custom mesh,
                            // but egui_plot only auto-fits and hit-tests real plot
                            // items. Add the same geometry as a transparent item so
                            // the row does not vanish or collapse the axes.
                            plot_ui.line(
                                Line::new(legend_label.clone(), derived.clone())
                                    .id(pair_id)
                                    .name(legend_label.clone())
                                    .color(Color32::TRANSPARENT)
                                    .width(width)
                                    .style(style),
                            );
                            paint_scalar_polyline(
                                plot_ui,
                                &derived,
                                &raw_times,
                                &scalar_values,
                                &self.data,
                                color,
                                width,
                            );
                        } else {
                            plot_ui.line(
                                Line::new(legend_label.clone(), derived.clone())
                                    .id(pair_id)
                                    .name(legend_label.clone())
                                    .color(color)
                                    .width(width)
                                    .style(style),
                            );
                        }
                    }

                    let highlight_newest = pair_look.highlight_newest_point;

                    if pair_look.show_points {
                        let radius = pair_look.point_size.max(0.5);
                        if !volcano_ok {
                            plot_ui.points(
                                Points::new(legend_label.clone(), derived.clone())
                                    // Same id as the pair line so they merge into
                                    // one legend entry (as before via shared name).
                                    .id(pair_id)
                                    .radius(radius)
                                    .shape(pair_look.marker)
                                    .color(color),
                            );
                        }
                    }

                    if highlight_newest {
                        // Add a second pass for the newest point with increased size.
                        // Same item id as the pair so it stays under the
                        // single pair legend entry (no extra "(last)" row).
                        let last = *derived.last().unwrap();
                        let radius = (pair_look.point_size.max(0.5) * 2.0).max(2.0);
                        if !volcano_ok {
                            plot_ui.points(
                                Points::new(legend_label.clone(), vec![last])
                                    .id(pair_id)
                                    .radius(radius)
                                    .shape(pair_look.marker)
                                    .color(color),
                            );
                        }
                    }
                }
            } else {
                let ordered: Vec<TraceRef> = self.data.trace_order.clone();
                for name in ordered.iter() {
                    // Get all needed trace fields upfront (immutable borrow released before mutable use)
                    let trace_info = match traces.get_trace(name) {
                        Some(tr) => (
                            tr.look.render_mode,
                            tr.offset,
                            tr.look.color,
                            tr.look.width,
                            tr.look.style,
                            tr.look.show_points,
                            tr.look.point_size,
                            tr.look.marker,
                            tr.info.clone(),
                            tr.look.brightness_gain,
                            tr.look.highlight_newest_point,
                            tr.look.visible,
                        ),
                        None => continue,
                    };
                    let (
                        render_mode,
                        offset,
                        base_color,
                        base_width,
                        style,
                        show_points,
                        point_size,
                        marker,
                        info,
                        brightness_gain,
                        highlight_newest,
                        trace_visible,
                    ) = trace_info;

                    if !trace_visible {
                        legend_entries.push(crate::panels::scope_legend::LegendEntryData {
                            id: crate::panels::scope_legend::trace_item_id(name),
                            label: trace_legend_label(
                                self.data.show_info_in_legend,
                                traces,
                                name,
                                &info,
                            ),
                            color: base_color,
                            member_ids: Vec::new(),
                            parent: None,
                        });
                        continue;
                    }

                    // Density splatting: paint density grid directly, skip line drawing
                    if render_mode == RenderMode::DensitySplatting {
                        // Check hover state before mutable borrow for density cache
                        let is_dimmed = traces
                            .hover_trace
                            .as_ref()
                            .is_some_and(|hov| !hov.contains(name));
                        let mut color = base_color;
                        if is_dimmed {
                            color = Color32::from_rgba_unmultiplied(
                                color.r(),
                                color.g(),
                                color.b(),
                                40,
                            );
                        }
                        if let Some(dcache) = traces.get_density_cache(
                            name,
                            self.data.paused,
                            self.data.x_axis.bounds,
                            self.data.time_window,
                            screen_width,
                        ) {
                            let transform = plot_ui.transform();
                            let resp = plot_ui.response();
                            let painter = resp.ctx.layer_painter(resp.layer_id);
                            if !volcano_ok {
                                paint_density(
                                    &painter,
                                    transform,
                                    dcache,
                                    color,
                                    brightness_gain,
                                    self.data.x_axis.bounds,
                                );
                            }
                        }
                        // Still draw a thin outline line for context
                        let shown_pts = match traces.get_drawn_points_envelope(
                            name,
                            self.data.paused,
                            self.data.x_axis.bounds,
                            self.data.time_window,
                            screen_width,
                        ) {
                            Some(pts) => pts,
                            None => continue,
                        };
                        let pts_vec: Vec<[f64; 2]> = shown_pts
                            .into_iter()
                            .map(|p| {
                                let y_lin = p[1] + offset;
                                let y = if self.data.y_axis.log_scale {
                                    if y_lin > 0.0 {
                                        y_lin.log10()
                                    } else {
                                        f64::NAN
                                    }
                                } else {
                                    y_lin
                                };
                                let x = if self.data.x_axis.log_scale {
                                    if p[0] > 0.0 {
                                        p[0].log10()
                                    } else {
                                        f64::NAN
                                    }
                                } else {
                                    p[0]
                                };
                                [x, y]
                            })
                            .collect();
                        let legend_label =
                            trace_legend_label(self.data.show_info_in_legend, traces, name, &info);
                        legend_entries.push(crate::panels::scope_legend::LegendEntryData {
                            id: crate::panels::scope_legend::trace_item_id(name),
                            label: legend_label.clone(),
                            color: base_color,
                            member_ids: Vec::new(),
                            parent: None,
                        });
                        let line = Line::new(name.clone(), pts_vec)
                            .color(Color32::from_rgba_unmultiplied(
                                base_color.r(),
                                base_color.g(),
                                base_color.b(),
                                80,
                            ))
                            .width(0.5)
                            .style(style)
                            .name(legend_label);
                        if !volcano_ok {
                            plot_ui.line(line);
                        }
                        continue;
                    }

                    let shown_pts = match render_mode {
                        RenderMode::Downsampled => {
                            match traces.get_drawn_points_envelope(
                                name,
                                self.data.paused,
                                self.data.x_axis.bounds,
                                self.data.time_window,
                                screen_width,
                            ) {
                                Some(pts) => pts,
                                None => continue,
                            }
                        }
                        RenderMode::MinMaxEnvelope => {
                            match traces.get_drawn_points_minmax_envelope(
                                name,
                                self.data.paused,
                                self.data.x_axis.bounds,
                                self.data.time_window,
                                screen_width,
                            ) {
                                Some(pts) => pts,
                                None => continue,
                            }
                        }
                        RenderMode::Line => {
                            match traces.get_drawn_points_decimated(
                                name,
                                self.data.paused,
                                self.data.x_axis.bounds,
                                2000,
                            ) {
                                Some(pts) => pts,
                                None => continue,
                            }
                        }
                        RenderMode::DensitySplatting => {
                            continue; // handled above
                        }
                    };
                    let raw_times: Vec<f64> = shown_pts.iter().map(|p| p[0]).collect();
                    let raw_values: Vec<f64> = shown_pts.iter().map(|p| p[1] + offset).collect();
                    let pts_vec: Vec<[f64; 2]> = shown_pts
                        .iter()
                        .map(|p| {
                            let y_lin = p[1] + offset;
                            let y = if self.data.y_axis.log_scale {
                                if y_lin > 0.0 {
                                    y_lin.log10()
                                } else {
                                    f64::NAN
                                }
                            } else {
                                y_lin
                            };
                            let x = if self.data.x_axis.log_scale {
                                if p[0] > 0.0 {
                                    p[0].log10()
                                } else {
                                    f64::NAN
                                }
                            } else {
                                p[0]
                            };
                            [x, y]
                        })
                        .collect();
                    let color_source = self.data.time_colors.get(name).cloned().unwrap_or_default();
                    let scalar_values: Vec<f64> = if matches!(color_source, Color3DSource::Fixed) {
                        Vec::new()
                    } else {
                        raw_times
                            .iter()
                            .zip(raw_values.iter())
                            .map(|(time, value)| {
                                scalar_color_value(&color_source, traces, *time, *value)
                                    .unwrap_or(f64::NAN)
                            })
                            .collect()
                    };
                    let mut color = base_color;
                    let mut width: f32 = base_width.max(0.1);
                    if let Some(hov) = &traces.hover_trace {
                        if !hov.contains(name) {
                            // Strongly dim non-hovered traces
                            color = Color32::from_rgba_unmultiplied(
                                color.r(),
                                color.g(),
                                color.b(),
                                40,
                            );
                        } else {
                            // Emphasize hovered trace
                            width = (width * 1.6).max(width + 1.0);
                        }
                    }
                    let mut line = Line::new(name.clone(), pts_vec.clone())
                        .color(color)
                        .width(width)
                        .style(style);
                    let legend_label =
                        trace_legend_label(self.data.show_info_in_legend, traces, name, &info);
                    line = line.name(legend_label.clone());
                    legend_entries.push(crate::panels::scope_legend::LegendEntryData {
                        id: crate::panels::scope_legend::trace_item_id(name),
                        label: legend_label.clone(),
                        color: base_color,
                        member_ids: Vec::new(),
                        parent: None,
                    });
                    if !volcano_ok {
                        if !scalar_values.is_empty() || self.data.x_axis.fade_seconds > 0.0 {
                            // Keep an invisible real plot item for egui_plot's
                            // auto-fit/input machinery; the visible per-point
                            // colors are supplied by the mesh below.
                            plot_ui.line(line.color(Color32::TRANSPARENT));
                            paint_scalar_polyline(
                                plot_ui,
                                &pts_vec,
                                &raw_times,
                                &scalar_values,
                                &self.data,
                                color,
                                width,
                            );
                        } else {
                            plot_ui.line(line);
                        }
                    }

                    // Optional point markers for each datapoint
                    if show_points && !pts_vec.is_empty() {
                        let mut radius = point_size.max(0.5);
                        if let Some(hov) = &traces.hover_trace {
                            if hov.contains(name) {
                                radius = (radius * 1.25).max(radius + 0.5);
                            }
                        }
                        let points = Points::new(legend_label.clone(), pts_vec.clone())
                            // Same canonical id as the line so both hide/merge
                            // under a single legend entry.
                            .id(crate::panels::scope_legend::trace_item_id(name))
                            .radius(radius)
                            .shape(marker)
                            .color(color);
                        if !volcano_ok {
                            plot_ui.points(points);
                        }
                    }

                    // Optional highlight of the newest datapoint — same
                    // item id as the line so it merges into the trace's
                    // legend entry (XY pairs do the same for `(last)`).
                    if highlight_newest {
                        if let Some(last_raw) = traces
                            .get_points_ref(name, self.data.paused)
                            .and_then(|b| b.back())
                        {
                            let y_lin = last_raw[1] + offset;
                            let y = if self.data.y_axis.log_scale {
                                if y_lin > 0.0 {
                                    y_lin.log10()
                                } else {
                                    f64::NAN
                                }
                            } else {
                                y_lin
                            };
                            let x = if self.data.x_axis.log_scale {
                                if last_raw[0] > 0.0 {
                                    last_raw[0].log10()
                                } else {
                                    f64::NAN
                                }
                            } else {
                                last_raw[0]
                            };
                            if x.is_finite() && y.is_finite() {
                                let radius = (point_size.max(0.5) * 2.0).max(2.0);
                                let points = Points::new(legend_label.clone(), vec![[x, y]])
                                    .id(crate::panels::scope_legend::trace_item_id(name))
                                    .radius(radius)
                                    .shape(marker)
                                    .color(color);
                                if !volcano_ok {
                                    plot_ui.points(points);
                                }
                            }
                        }
                    }
                }
            }

            // Additional overlays provided by caller (e.g., thresholds, markers)
            draw_overlays(
                &mut crate::panels::plot_backend::EguiBackend(plot_ui),
                &self.data,
                traces,
                &mut legend_entries,
            );

            // Detect bounds changes via zoom box
            bounds_changed
        });

        #[cfg(feature = "volcano")]
        if volcano_ok {
            if let Some(surf) = &mut self.data.volcano_surface {
                let b = plot_resp.transform.bounds();
                surf.bounds = ([b.min()[0], b.max()[0]], [b.min()[1], b.max()[1]]);
            }
        }
        self.record_plot_geometry(&plot_resp);
        // Fold declared vector/matrix elements into group header rows.
        crate::panels::scope_legend::group_vector_legend_entries(
            &mut legend_entries,
            &traces.vectors,
        );
        self.data.legend_entry_count = legend_entries.len();

        // Custom scrollable legend overlay — egui_plot's built-in legend has no
        // scrolling, so entries collected while drawing are rendered here and
        // their state is written back through `PlotMemory`.
        if self.data.show_legend && !hide_legend && !legend_entries.is_empty() {
            if let Some(mut mem) = PlotMemory::load(ui.ctx(), plot_id) {
                let frame = *plot_resp.transform.frame();
                if let Some(res) = crate::panels::scope_legend::render_scope_legend(
                    ui,
                    frame,
                    self.data.legend_position,
                    &legend_entries,
                    self.data.id,
                    |id| mem.hidden_items.contains(id),
                ) {
                    self.legend_overlay_rect = res.rect;
                    self.data.legend_overlay_rect =
                        res.rect.map(|r| [r.left(), r.top(), r.right(), r.bottom()]);
                    mem.hidden_items.clear();
                    mem.hidden_items.extend(res.hidden_items.iter().copied());
                    mem.hovered_legend_item = res.hovered_item;
                    mem.store(ui.ctx(), plot_id);
                }
            }
        } else {
            self.legend_overlay_rect = None;
        }

        // Handle right-click on legend items: isolate one trace or re-enable all
        if self.data.show_legend && !hide_legend {
            if let Some(mut mem) = PlotMemory::load(ui.ctx(), plot_id) {
                if let Some(hovered_id) = mem.hovered_legend_item {
                    if ui.input(|i| i.pointer.secondary_clicked())
                        && plot_resp.response.contains_pointer()
                    {
                        crate::panels::scope_legend::isolate_legend_entry(
                            &legend_entries,
                            hovered_id,
                            &mut mem.hidden_items,
                        );
                        mem.store(ui.ctx(), plot_id);
                    }
                }
            }
        }

        // Hidden items → look.visible + published set (shared with the
        // volcano path).
        self.sync_legend_hidden_to_looks(ui.ctx(), plot_id, traces, hide_legend);

        // Draw box zoom selection rectangle if active
        if let Some(start) = self.box_zoom_start {
            // Prefer the interact pointer position so the rectangle keeps tracking
            // the pointer even when it leaves the plot area during the drag.
            if let Some(hover_pos) = plot_resp
                .response
                .interact_pointer_pos()
                .or_else(|| ui.input(|i| i.pointer.hover_pos()))
            {
                let frame = *plot_resp.transform.frame();
                let rect = match self.zoom_mode {
                    ZoomMode::X => {
                        // Full-height band: X range from drag, full Y of plot frame
                        egui::Rect::from_x_y_ranges(
                            start.x.min(hover_pos.x)..=start.x.max(hover_pos.x),
                            frame.y_range(),
                        )
                    }
                    ZoomMode::Y => {
                        // Full-width band: Y range from drag, full X of plot frame
                        egui::Rect::from_x_y_ranges(
                            frame.x_range(),
                            start.y.min(hover_pos.y)..=start.y.max(hover_pos.y),
                        )
                    }
                    ZoomMode::Both => egui::Rect::from_two_pos(start, hover_pos),
                    ZoomMode::Off => unreachable!(),
                };
                let painter = ui.painter().with_clip_rect(frame);
                painter.add(egui::epaint::RectShape::stroke(
                    rect,
                    0.0,
                    egui::Stroke::new(4.0_f32, egui::Color32::DARK_BLUE),
                    egui::StrokeKind::Middle,
                ));
                painter.add(egui::epaint::RectShape::stroke(
                    rect,
                    0.0,
                    egui::Stroke::new(2.0_f32, egui::Color32::WHITE),
                    egui::StrokeKind::Middle,
                ));
            }
        }

        let old_x_bounds = self.data.x_axis.bounds;
        let old_y_bounds = self.data.y_axis.bounds;

        // After plot: if bounds changed, sync time_window and Y limits from actual plot bounds
        if plot_resp.inner {
            let b = plot_resp.transform.bounds();
            let xr = b.range_x();
            let (x_min, x_max) = (xr.start(), xr.end());
            let space_x = (0.05 / 1.1) * (x_max - x_min);
            if x_min.is_finite() && x_max.is_finite() && x_max > x_min {
                self.data.x_axis.bounds = (x_min + space_x, x_max - space_x);
                self.data.time_window = x_max - x_min - 2.0 * space_x;
            }
            let yr = b.range_y();
            let (y_min, y_max) = (yr.start(), yr.end());
            let space_y = (0.05 / 1.1) * (y_max - y_min);
            if y_min.is_finite() && y_max.is_finite() && y_max > y_min {
                self.data.y_axis.bounds = (y_min + space_y, y_max - space_y);
            }

            let new_x_bounds = self.data.x_axis.bounds;
            let new_y_bounds = self.data.y_axis.bounds;

            let x_changed = (new_x_bounds.0 - old_x_bounds.0).abs() > 1e-12
                || (new_x_bounds.1 - old_x_bounds.1).abs() > 1e-12;
            let y_changed = (new_y_bounds.0 - old_y_bounds.0).abs() > 1e-12
                || (new_y_bounds.1 - old_y_bounds.1).abs() > 1e-12;

            if x_changed {
                self.data.x_axis.auto_fit = false;
            }
            if y_changed {
                self.data.y_axis.auto_fit = false;
            }

            // Emit zoom/pan event
            if let Some(ctrl) = &self.event_ctrl {
                let mut evt = crate::events::PlotEvent::new(
                    crate::events::EventKind::ZOOM | crate::events::EventKind::PAN,
                );
                evt.view_change = Some(crate::events::ViewChangeMeta {
                    x_range: Some(self.data.x_axis.bounds),
                    y_range: Some(self.data.y_axis.bounds),
                    scope_id: Some(self.data.id),
                    scope_type: Some(self.data.scope_type),
                });
                ctrl.emit_filtered(evt);
            }
            self.pending_view_change = Some(crate::events::ViewChangeMeta {
                x_range: Some(self.data.x_axis.bounds),
                y_range: Some(self.data.y_axis.bounds),
                scope_id: Some(self.data.id),
                scope_type: Some(self.data.scope_type),
            });
        }

        self.handle_plot_click(&plot_resp.response, &plot_resp.transform, traces);

        // Handle drag-drop of traces from the traces list onto the scope plot.
        self.handle_trace_drop(ui, &plot_resp.response, traces);
    }

    /// Accept trace drops from the main traces table drag.
    fn handle_trace_drop(
        &mut self,
        ui: &mut Ui,
        plot_response: &egui::Response,
        traces: &crate::data::traces::TracesCollection,
    ) {
        use super::scope_settings_ui::DragPayload;

        let drag_payload: Option<DragPayload> = ui
            .ctx()
            .data(|d| d.get_temp(egui::Id::unique("liveplot_active_trace_drag")));

        if let Some(payload) = drag_payload {
            // Check if the pointer was released over this plot area
            let released = ui.ctx().input(|i| i.pointer.any_released());
            let hovered = plot_response.rect.contains(
                ui.ctx()
                    .pointer_latest_pos()
                    .unwrap_or(egui::Pos2::new(-1.0, -1.0)),
            );

            if released && hovered {
                let is_xy = self.data.scope_type == ScopeType::XYScope;
                for item in payload.items.iter() {
                    match item {
                        super::scope_settings_ui::DragItem::XyPair { x, y, look, color } => {
                            let members: Vec<_> =
                                [x.clone(), y.clone()].into_iter().flatten().collect();
                            if self.data.scope_type.is_3d() {
                                for member in members.iter().cloned() {
                                    self.data.assign_new_traces(vec![member], traces);
                                }
                            }
                            if is_xy {
                                // Skip pairs whose members are already present.
                                let exists = self.data.xy_pairs.iter().any(|(px, py, _, _)| {
                                    members
                                        .iter()
                                        .any(|m| px.as_ref() == Some(m) || py.as_ref() == Some(m))
                                });
                                if !exists {
                                    self.data.xy_pairs.push((
                                        x.clone(),
                                        y.clone(),
                                        look.clone(),
                                        color.clone(),
                                    ));
                                }
                            }
                            for m in members {
                                if !self.data.trace_order.iter().any(|t| t == &m) {
                                    self.data.trace_order.push(m);
                                }
                            }
                        }
                        super::scope_settings_ui::DragItem::TraceGroup {
                            base, elements, ..
                        } => {
                            if self.data.scope_type.is_3d() {
                                // XYZ rows understand declared groups through
                                // the vector registry. Keep the semantic base
                                // name here so vector/matrix surface detection
                                // can see the group instead of many unrelated
                                // scalar element assignments.
                                self.data.assign_new_traces(vec![base.clone()], traces);
                            } else {
                                // Time and XY scopes remain element-oriented:
                                // dropping a group preserves the previous
                                // expanded-drag behavior.
                                self.data.assign_new_traces(elements.clone(), traces);
                            }
                        }
                        super::scope_settings_ui::DragItem::Trace(trace) => {
                            if is_xy {
                                // Complete the last incomplete pair if there is
                                // one, else append a new half-empty pair row.
                                let mut placed = false;
                                if let Some((px, py, _, _)) = self.data.xy_pairs.iter_mut().last() {
                                    if px.is_some() ^ py.is_some() {
                                        if px.is_none() {
                                            *px = Some(trace.clone());
                                        } else {
                                            *py = Some(trace.clone());
                                        }
                                        placed = true;
                                    }
                                }
                                if !placed {
                                    let look = TraceLook::default();
                                    self.data.xy_pairs.push((
                                        Some(trace.clone()),
                                        None,
                                        look,
                                        crate::data::scene3d::Color3DSource::Fixed,
                                    ));
                                }
                            } else if self.data.scope_type.is_3d() {
                                // Use the same automatic XYZ row filling as external
                                // trace assignment.
                                self.data.assign_new_traces(vec![trace.clone()], traces);
                            }
                            if !self.data.trace_order.iter().any(|t| t == trace) {
                                self.data.trace_order.push(trace.clone());
                            }
                        }
                    }
                }
                self.settings_changed = true;
                // Remember this scope as the default target for new traces.
                self.data.wants_default_target = true;
                // If dragged from another scope, queue removal there — the
                // parent applies it (it owns all scopes).
                if let Some(origin_id) = payload.origin_scope_id {
                    if origin_id != self.data.id {
                        self.pending_trace_moves
                            .push((origin_id, payload.trace_refs()));
                    }
                }
                // Clear the drag payload so other scopes don't also consume it
                ui.ctx().data_mut(|d| {
                    d.remove::<DragPayload>(egui::Id::unique("liveplot_active_trace_drag"));
                });
            } else if hovered && !released {
                // Visual feedback: highlight the plot border while dragging over it
                ui.painter().rect_stroke(
                    plot_response.rect,
                    4.0,
                    egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(80, 160, 255)),
                    egui::StrokeKind::Outside,
                );
            }
        }
    }

    /// Handle click selection on the plot using nearest point logic.
    /// Sync `PlotMemory::hidden_items` back to `TraceLook::visible` /
    /// `pair_look.visible` so auto-fit and the renderers respect legend
    /// toggling, and publish `legend_hidden_items` for overlay bounds.
    /// Shared by the egui_plot path and the VolcanoPlot path.
    fn sync_legend_hidden_to_looks(
        &mut self,
        ctx: &egui::Context,
        plot_id: egui::Id,
        traces: &mut TracesCollection,
        hide_legend: bool,
    ) {
        if self.data.show_legend && !hide_legend {
            // PlotMemory when it exists (egui path), else the volcano
            // path's own persistent set on ScopeData.
            let hidden: std::collections::HashSet<egui_plot::ItemId> =
                PlotMemory::load(ctx, plot_id)
                    .map(|m| m.hidden_items.iter().copied().collect())
                    .unwrap_or_else(|| self.data.legend_hidden_items.clone());
            if self.data.scope_type == ScopeType::XYScope && !self.data.xy_pairs.is_empty() {
                for (x_name, y_name, pair_look, _pair_color) in self.data.xy_pairs.iter_mut() {
                    let x_axis_name = TraceRef::new("x");
                    let y_axis_name = TraceRef::new("y");
                    let x_key = x_name.as_ref().unwrap_or(&x_axis_name);
                    let y_key = y_name.as_ref().unwrap_or(&y_axis_name);
                    let member_visible = |name: &Option<TraceRef>| {
                        name.as_ref().is_none_or(|name| {
                            traces.get_trace(name).is_none_or(|tr| tr.look.visible)
                        })
                    };
                    let id = crate::panels::scope_legend::xy_pair_item_id(x_key, y_key);
                    let was_visible =
                        pair_look.visible && member_visible(x_name) && member_visible(y_name);
                    let now_visible = !hidden.contains(&id);
                    if was_visible != now_visible {
                        pair_look.visible = now_visible;
                    }
                }
            } else {
                for name in self.data.trace_order.iter() {
                    let Some(tr) = traces.get_trace_mut(name) else {
                        continue;
                    };
                    let id = crate::panels::scope_legend::trace_item_id(name);
                    let now_visible = !hidden.contains(&id);
                    if tr.look.visible != now_visible {
                        tr.look.visible = now_visible;
                    }
                }
            }
        }

        // Publish the set of legend-hidden item ids so other systems
        // (measurements, markers) can exclude hidden overlays from bounds.
        // Kept in sync even when the legend is off so hidden items still
        // match what is actually drawn.
        if let Some(mem) = PlotMemory::load(ctx, plot_id) {
            self.data.legend_hidden_items = mem.hidden_items.iter().copied().collect();
        }
    }

    fn handle_plot_click(
        &mut self,
        response: &egui::Response,
        transform: &egui_plot::PlotTransform,
        traces: &mut TracesCollection,
    ) {
        self.data.clicked_point = None;
        self.data.clicked_screen_pos = None;
        if response.double_clicked() {
            self.data.fit_bounds(traces, false);
            let (xmin, xmax) = self.data.x_axis.bounds;
            let (ymin, ymax) = self.data.y_axis.bounds;
            // Emit double-click + fit-to-view events
            if let Some(ctrl) = &self.event_ctrl {
                let kinds =
                    crate::events::EventKind::DOUBLE_CLICK | crate::events::EventKind::FIT_TO_VIEW;
                let mut evt = crate::events::PlotEvent::new(kinds);
                // Try to get click position for metadata
                if let Some(screen_pos) = response.interact_pointer_pos() {
                    let plot_pos = transform.value_from_position(screen_pos);
                    evt.click = Some(crate::events::ClickMeta {
                        screen_pos: Some(crate::events::ScreenPos {
                            x: screen_pos.x,
                            y: screen_pos.y,
                        }),
                        plot_pos: Some(crate::events::PlotPos {
                            x: plot_pos.x,
                            y: plot_pos.y,
                        }),
                        trace: None,
                        scope_id: Some(self.data.id),
                    });
                }
                evt.view_change = Some(crate::events::ViewChangeMeta {
                    x_range: Some((xmin, xmax)),
                    y_range: Some((ymin, ymax)),
                    scope_id: Some(self.data.id),
                    scope_type: Some(self.data.scope_type),
                });
                ctrl.emit_filtered(evt);
            }
            self.pending_view_change = Some(crate::events::ViewChangeMeta {
                x_range: Some(self.data.x_axis.bounds),
                y_range: Some(self.data.y_axis.bounds),
                scope_id: Some(self.data.id),
                scope_type: Some(self.data.scope_type),
            });
        } else if response.clicked() {
            // optional feature flag – allow callers to turn off pause/resume-on-click
            if !self.data.pause_on_click {
                if self.data.measurement_active {
                    // Measurement is active – capture the clicked point and pause
                    // the scope (if not already paused) so the measurement panel
                    // can pick up the new point. This works even when
                    // pause_on_click is disabled.
                    if !self.data.paused {
                        self.data.paused = true;
                        traces.take_snapshot();
                        // Propagate the pause so hosts can sync it to other plots.
                        self.pending_pause = Some(true);
                    }
                    self.capture_clicked_plot_point(response, transform);
                    if let Some(ctrl) = &self.event_ctrl {
                        let mut evt = crate::events::PlotEvent::new(
                            crate::events::EventKind::CLICK
                                | if !self.data.paused {
                                    crate::events::EventKind::CLICK
                                } else {
                                    crate::events::EventKind::PAUSE
                                },
                        );
                        if let Some(screen_pos) = response.interact_pointer_pos() {
                            evt.click = Some(crate::events::ClickMeta {
                                screen_pos: Some(crate::events::ScreenPos {
                                    x: screen_pos.x,
                                    y: screen_pos.y,
                                }),
                                plot_pos: Some(crate::events::PlotPos {
                                    x: self.data.clicked_point.map(|p| p[0]).unwrap_or_default(),
                                    y: self.data.clicked_point.map(|p| p[1]).unwrap_or_default(),
                                }),
                                trace: None,
                                scope_id: Some(self.data.id),
                            });
                        }
                        ctrl.emit_filtered(evt);
                    }
                } else if let Some(ctrl) = &self.event_ctrl {
                    let mut evt = crate::events::PlotEvent::new(crate::events::EventKind::CLICK);
                    if let Some(screen_pos) = response.interact_pointer_pos() {
                        let plot_pos = transform.value_from_position(screen_pos);
                        evt.click = Some(crate::events::ClickMeta {
                            screen_pos: Some(crate::events::ScreenPos {
                                x: screen_pos.x,
                                y: screen_pos.y,
                            }),
                            plot_pos: Some(crate::events::PlotPos {
                                x: plot_pos.x,
                                y: plot_pos.y,
                            }),
                            trace: None,
                            scope_id: Some(self.data.id),
                        });
                    }
                    ctrl.emit_filtered(evt);
                }
                return;
            }

            if self.data.paused {
                if self.data.measurement_active {
                    // Measurement is active – set clicked point without resuming
                    // so the measurement panel can pick up the new point.
                    if let Some(screen_pos) = response.interact_pointer_pos() {
                        self.capture_clicked_plot_point(response, transform);
                        // Emit click event (measurement point will be emitted by measurement panel)
                        if let Some(ctrl) = &self.event_ctrl {
                            let mut evt =
                                crate::events::PlotEvent::new(crate::events::EventKind::CLICK);
                            evt.click = Some(crate::events::ClickMeta {
                                screen_pos: Some(crate::events::ScreenPos {
                                    x: screen_pos.x,
                                    y: screen_pos.y,
                                }),
                                plot_pos: Some(crate::events::PlotPos {
                                    x: self.data.clicked_point.map(|p| p[0]).unwrap_or_default(),
                                    y: self.data.clicked_point.map(|p| p[1]).unwrap_or_default(),
                                }),
                                trace: None,
                                scope_id: Some(self.data.id),
                            });
                            ctrl.emit_filtered(evt);
                        }
                    }
                } else {
                    // No measurement active – resume on click.
                    self.data.paused = false;
                    if let Some(ctrl) = &self.event_ctrl {
                        let mut evt = crate::events::PlotEvent::new(
                            crate::events::EventKind::CLICK | crate::events::EventKind::RESUME,
                        );
                        evt.pause = Some(crate::events::PauseMeta {
                            scope_id: Some(self.data.id),
                        });
                        if let Some(screen_pos) = response.interact_pointer_pos() {
                            let plot_pos = transform.value_from_position(screen_pos);
                            evt.click = Some(crate::events::ClickMeta {
                                screen_pos: Some(crate::events::ScreenPos {
                                    x: screen_pos.x,
                                    y: screen_pos.y,
                                }),
                                plot_pos: Some(crate::events::PlotPos {
                                    x: plot_pos.x,
                                    y: plot_pos.y,
                                }),
                                trace: None,
                                scope_id: Some(self.data.id),
                            });
                        }
                        ctrl.emit_filtered(evt);
                    }
                }
            } else {
                self.data.paused = true;
                traces.take_snapshot();
                if self.data.measurement_active {
                    // A measurement/marker click paused the scope – propagate
                    // so hosts can sync the pause to other plots.
                    self.pending_pause = Some(true);
                }

                if let Some(screen_pos) = response.interact_pointer_pos() {
                    self.capture_clicked_plot_point(response, transform);

                    // Emit click + pause events
                    if let Some(ctrl) = &self.event_ctrl {
                        let mut evt = crate::events::PlotEvent::new(
                            crate::events::EventKind::CLICK | crate::events::EventKind::PAUSE,
                        );
                        evt.click = Some(crate::events::ClickMeta {
                            screen_pos: Some(crate::events::ScreenPos {
                                x: screen_pos.x,
                                y: screen_pos.y,
                            }),
                            plot_pos: Some(crate::events::PlotPos {
                                x: self.data.clicked_point.map(|p| p[0]).unwrap_or_default(),
                                y: self.data.clicked_point.map(|p| p[1]).unwrap_or_default(),
                            }),
                            trace: None,
                            scope_id: Some(self.data.id),
                        });
                        evt.pause = Some(crate::events::PauseMeta {
                            scope_id: Some(self.data.id),
                        });
                        ctrl.emit_filtered(evt);
                    }
                }
            }
        }
    }

    pub fn fit_all(&mut self, traces: &TracesCollection) {
        if self.data.scope_type.is_3d() {
            self.data.fit_xyz_view();
        } else {
            self.data.fit_bounds(traces, false);
        }
    }
}

/// Legend label for a time-scope trace — shared between the egui
/// draw loop and the volcano legend so display aliases and the
/// info suffix can't drift.
fn trace_legend_label(
    show_info: bool,
    traces: &TracesCollection,
    name: &TraceRef,
    info: &str,
) -> String {
    let display = traces.display_label(name);
    if show_info && !info.is_empty() {
        format!("{} — {}", display, info)
    } else {
        display
    }
}

/// Legend label for an XY pair: `"{y} vs {x}"` (+ optional info
/// suffix) — identical to the egui path's pair loop.
fn xy_pair_legend_label(
    show_info: bool,
    traces: &TracesCollection,
    x_name: &TraceRef,
    y_name: &TraceRef,
    y_info: &str,
) -> String {
    let x_label = traces.display_label(x_name);
    let y_label = traces.display_label(y_name);
    if show_info && !y_info.is_empty() {
        format!("{} vs {} — {}", y_label, x_label, y_info)
    } else {
        format!("{} vs {}", y_label, x_label)
    }
}

/// Point-to-segment distance² in screen px — the segment form of
/// `Pos2::distance_sq` (egui_plot hit-tests line *segments*, not
/// just samples, so sparse traces are hoverable between points).
#[cfg(feature = "volcano")]
fn seg_d2(a: egui::Pos2, b: egui::Pos2, p: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return p.distance_sq(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance_sq(a + ab * t)
}

/// Result of `volcano_nearest` — the nearest data *point* for the
/// coordinate tooltip (`tip`, ≤10 px) and the trace refs under the
/// pointer for hover emphasis (`names`, nearest *segment* ≤8 px,
/// falling back to the point hit for single-point traces).
#[cfg(feature = "volcano")]
#[derive(Clone)]
struct VolcanoNear {
    tip: Option<([f64; 2], String)>,
    names: Vec<TraceRef>,
}

/// Nearest rendered point/segment to `pos` (screen px) — the volcano
/// equivalent of egui_plot's item hit test + NearDataPoint tooltip.
#[cfg(feature = "volcano")]
fn volcano_nearest(
    view: ([f64; 2], [f64; 2]),
    axes: egui::Rect,
    pos: egui::Pos2,
    data: &ScopeData,
    traces: &TracesCollection,
) -> VolcanoNear {
    const POINT_D2: f32 = 10.0 * 10.0;
    const SEG_D2: f32 = 8.0 * 8.0;
    let (x_log, y_log) = (data.x_axis.log_scale, data.y_axis.log_scale);
    let to_screen = |v: [f64; 2]| -> egui::Pos2 {
        egui::pos2(
            axes.left() + ((v[0] - view.0[0]) / (view.0[1] - view.0[0])) as f32 * axes.width(),
            axes.bottom() - ((v[1] - view.1[0]) / (view.1[1] - view.1[0])) as f32 * axes.height(),
        )
    };
    // Cheap x-band pre-filter: both hit tests need |sx - pos.x| ≤ 10px,
    // so a point whose x is outside the band can only contribute via an
    // incoming segment. Expressed in *raw* data space (log10 is
    // monotonic → invert once with 10^) the filter needs one compare
    // per point — the log/to_screen/distance work only runs for the
    // handful of points near the pointer instead of every sample.
    let x_span = (view.0[1] - view.0[0]) / axes.width() as f64;
    let vx_lo = view.0[0] + ((pos.x - 10.0 - axes.left()) as f64) * x_span;
    let vx_hi = view.0[0] + ((pos.x + 10.0 - axes.left()) as f64) * x_span;
    let (vx_lo, vx_hi) = (vx_lo.min(vx_hi), vx_lo.max(vx_hi));
    let (rx_lo, rx_hi) = if x_log {
        (10f64.powf(vx_lo), 10f64.powf(vx_hi))
    } else {
        (vx_lo, vx_hi)
    };
    let mut best_pt: Option<(f32, [f64; 2], String, Vec<TraceRef>)> = None;
    let mut best_seg: Option<(f32, Vec<TraceRef>)> = None;
    // Walk one trace's points: track the nearest sample (tooltip) and
    // the nearest segment (hover). Offset folds in before log — the
    // same order the draw path uses.
    let mut scan = |plin: &mut dyn Iterator<Item = [f64; 2]>, label: &str, names: Vec<TraceRef>| {
        // (raw point, its screen pos when it was evaluated). The raw
        // point is kept even when unevaluated so segment checks across
        // the band boundary still see it.
        let mut prev: Option<([f64; 2], Option<egui::Pos2>)> = None;
        let eval = |p: [f64; 2]| -> Option<egui::Pos2> {
            let lx = if x_log && p[0] > 0.0 {
                p[0].log10()
            } else {
                p[0]
            };
            let ly = if y_log && p[1] > 0.0 {
                p[1].log10()
            } else {
                p[1]
            };
            (lx.is_finite() && ly.is_finite()).then(|| to_screen([lx, ly]))
        };
        for p in plin {
            // Band test in raw space; the second disjunct covers the
            // p<=0 fallback where lx stays raw under log scaling.
            let in_band =
                (p[0] >= rx_lo && p[0] <= rx_hi) || (x_log && p[0] >= vx_lo && p[0] <= vx_hi);
            let seg_maybe = prev.as_ref().is_some_and(|(q, _)| {
                !((q[0] < rx_lo && p[0] < rx_lo) || (q[0] > rx_hi && p[0] > rx_hi))
                    || (x_log
                        && !((q[0] < vx_lo && p[0] < vx_lo) || (q[0] > vx_hi && p[0] > vx_hi)))
            });
            if !in_band && !seg_maybe {
                prev = Some((p, None));
                continue;
            }
            let Some(s) = eval(p) else {
                prev = Some((p, None));
                continue;
            };
            if in_band {
                let d2 = s.distance_sq(pos);
                if d2 < POINT_D2 && best_pt.as_ref().is_none_or(|(d, _, _, _)| d2 < *d) {
                    best_pt = Some((
                        d2,
                        [
                            if x_log && p[0] > 0.0 {
                                p[0].log10()
                            } else {
                                p[0]
                            },
                            if y_log && p[1] > 0.0 {
                                p[1].log10()
                            } else {
                                p[1]
                            },
                        ],
                        label.to_string(),
                        names.clone(),
                    ));
                }
            }
            if seg_maybe {
                if let Some((q, qs)) = prev {
                    if let Some(qs) = qs.or_else(|| eval(q)) {
                        let sd2 = seg_d2(qs, s, pos);
                        if sd2 < SEG_D2 && best_seg.as_ref().is_none_or(|(d, _)| sd2 < *d) {
                            best_seg = Some((sd2, names.clone()));
                        }
                    }
                }
            }
            prev = Some((p, Some(s)));
        }
    };
    if data.scope_type == ScopeType::XYScope && !data.xy_pairs.is_empty() {
        const TOL: f64 = 1e-9;
        for (xn, yn, pl, color_source) in data.xy_pairs.iter() {
            let (Some(xn), Some(yn)) = (xn, yn) else {
                continue;
            };
            let (Some(xt), Some(yt)) = (traces.get_trace(xn), traces.get_trace(yn)) else {
                continue;
            };
            if !pl.visible || !xt.look.visible || !yt.look.visible {
                continue;
            }
            let (Some(xs), Some(ys)) = (
                traces.get_points_ref(xn, data.paused),
                traces.get_points_ref(yn, data.paused),
            ) else {
                continue;
            };
            let label = xy_pair_legend_label(data.show_info_in_legend, traces, xn, yn, &yt.info);
            let names = vec![xn.clone(), yn.clone()];
            let (xo, yo) = (xt.offset, yt.offset);
            let mut it = TracesCollection::join_xy_points(xs, ys, TOL)
                .into_iter()
                .map(move |p| [p[0] + xo, p[1] + yo]);
            scan(&mut it, &label, names);
        }
    } else {
        for name in data.trace_order.iter() {
            let Some(tr) = traces.get_trace(name) else {
                continue;
            };
            if !tr.look.visible {
                continue;
            }
            let Some(pts) = traces.get_points_ref(name, data.paused) else {
                continue;
            };
            let label = trace_legend_label(data.show_info_in_legend, traces, name, &tr.info);
            let off = tr.offset;
            // Time-scope points are append-ordered by x (the same
            // invariant fit_y_bounds' early break relies on), so the
            // ±10px band is a binary-searched window — one neighbor on
            // each side covers band-crossing segments.
            let (blo, bhi) = if x_log {
                (rx_lo.min(vx_lo), rx_hi.max(vx_hi))
            } else {
                (rx_lo, rx_hi)
            };
            let (s0, s1) = pts.as_slices();
            let lo = s0.partition_point(|p| p[0] < blo) + s1.partition_point(|p| p[0] < blo);
            let hi = s0.partition_point(|p| p[0] <= bhi) + s1.partition_point(|p| p[0] <= bhi);
            let start = lo.saturating_sub(1);
            let end = (hi + 1).min(pts.len());
            let mut it = (start..end)
                .filter_map(|i| pts.get(i))
                .map(move |p| [p[0], p[1] + off]);
            scan(&mut it, &label, vec![name.clone()]);
        }
    }
    // A point hit on a segment-less trace (single marker) is also a
    // hover hit.
    let names = match best_seg {
        Some((_, n)) => n,
        None => best_pt
            .as_ref()
            .map(|(_, _, _, n)| n.clone())
            .unwrap_or_default(),
    };
    let tip = best_pt.map(|(_, p, l, _)| (p, l));
    VolcanoNear { tip, names }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_temporal_composition_evaluates_lookup_at_time_values() {
        let function = std::collections::VecDeque::from([[0.0, 0.0], [1.0, 2.0], [2.0, 4.0]]);
        let temporal = std::collections::VecDeque::from([[10.0, 0.5], [11.0, 1.5]]);
        let out = compose_spatial_temporal_points(&function, &temporal, 0.0, 0.0, true);
        assert_eq!(out, vec![([1.0, 0.5], 10.0), ([3.0, 1.5], 11.0)]);

        let out_y = compose_spatial_temporal_points(&function, &temporal, 0.0, 0.0, false);
        assert_eq!(out_y, vec![([0.5, 1.0], 10.0), ([1.5, 3.0], 11.0)]);
    }
}
