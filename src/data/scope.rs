//! Scope data: axis settings, display state, and coordinate management.

use crate::data::scene3d::{Camera3DState, Color3DSource, ColorAxisSettings, XyzSeriesBinding};
use crate::data::trace_look::TraceLook;
use crate::data::traces::{TraceRef, TracesCollection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub(crate) fn interpolate_series_value(
    points: &std::collections::VecDeque<[f64; 2]>,
    x: f64,
) -> Option<f64> {
    if points.is_empty() || !x.is_finite() {
        return None;
    }
    if x < points.front()?[0] || x > points.back()?[0] {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = points.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if points.get(mid)?[0] < x {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let p1 = *points.get(lo)?;
    if (p1[0] - x).abs() <= 1e-12 {
        return p1[1].is_finite().then_some(p1[1]);
    }
    let p0 = *points.get(lo.checked_sub(1)?)?;
    if !(p0[0].is_finite() && p0[1].is_finite() && p1[0].is_finite() && p1[1].is_finite()) {
        return None;
    }
    let span = p1[0] - p0[0];
    if span.abs() <= f64::EPSILON {
        return Some(p1[1]);
    }
    let a = ((x - p0[0]) / span).clamp(0.0, 1.0);
    Some(p0[1] + (p1[1] - p0[1]) * a)
}

pub(crate) fn compose_spatial_temporal_points(
    function_pts: &std::collections::VecDeque<[f64; 2]>,
    temporal_pts: &std::collections::VecDeque<[f64; 2]>,
    function_offset: f64,
    temporal_offset: f64,
    function_is_x: bool,
) -> Vec<([f64; 2], f64)> {
    let mut out = Vec::new();
    for p in temporal_pts.iter() {
        let input = p[1] + temporal_offset;
        let Some(mut value) = interpolate_series_value(function_pts, input) else {
            continue;
        };
        value += function_offset;
        let point = if function_is_x {
            [value, input]
        } else {
            [input, value]
        };
        out.push((point, p[0]));
    }
    out
}

pub(crate) fn spatial_only_axis_dependency(dep: crate::data::math::AxisDependency) -> bool {
    (dep.x || dep.y || dep.z) && !dep.t && !dep.time_variable && !dep.streaming_data
}

/// Formatting options for the x-value (time) shown in point labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeFormat {
    /// Local time with date and milliseconds: YYYY-MM-DD HH:MM:SS.mmm
    Iso8601WithDate,
    /// Local time, time-of-day with milliseconds: HH:MM:SS.mmm
    #[default]
    Iso8601Time,
    /// Local time minute and second with fractional part: MM:SS.mmm
    MinuteSecondMillis,
    /// Local time second with fractional part: SS.mmm
    SecondMillis,
    /// Milliseconds/fractional second only: mmm
    MillisOnly,
}

impl TimeFormat {
    fn format_fraction(nsecs: u32, digits: usize) -> String {
        let digits = digits.min(9);
        if digits == 0 {
            return String::new();
        }
        let scale = 10_u32.pow((9 - digits) as u32);
        let frac = nsecs / scale;
        format!(".{:0width$}", frac, width = digits)
    }

    /// Format an `x` value (seconds since UNIX epoch as f64) according to the selected format.
    ///
    /// `decimals` controls the number of fractional digits used by formats that
    /// include a `.mmm` component.
    pub fn format_value(&self, x_seconds: f64, decimals: usize) -> String {
        let secs = x_seconds as i64;
        let nsecs = ((x_seconds - secs as f64) * 1e9) as u32;
        let dt_utc = chrono::DateTime::from_timestamp(secs, nsecs)
            .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).unwrap());
        let local = dt_utc.with_timezone(&chrono::Local);
        let frac = Self::format_fraction(nsecs, decimals);

        match self {
            TimeFormat::Iso8601WithDate => {
                format!("{}{}", local.format("%Y-%m-%d %H:%M:%S"), frac)
            }
            TimeFormat::Iso8601Time => format!("{}{}", local.format("%H:%M:%S"), frac),
            TimeFormat::MinuteSecondMillis => format!("{}{}", local.format("%M:%S"), frac),
            TimeFormat::SecondMillis => format!("{}{}", local.format("%S"), frac),
            TimeFormat::MillisOnly => {
                let digits = decimals.min(9);
                if digits == 0 {
                    "0".to_string()
                } else {
                    let scale = 10_u32.pow((9 - digits) as u32);
                    let frac_only = nsecs / scale;
                    format!("{:0width$}", frac_only, width = digits)
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueFormat {
    pub scientific_min_exp: i32,
    pub scientific_max_exp: i32,
    pub always_scientific: bool,
    pub unit: Option<String>,
}

impl Default for ValueFormat {
    fn default() -> Self {
        Self {
            scientific_min_exp: -4,
            scientific_max_exp: 6,
            always_scientific: false,
            unit: None,
        }
    }
}

impl ValueFormat {
    /// Format a numeric value with unit, using scientific notation when appropriate.
    pub fn format_value(&self, v: f64, decimals: usize, step: Option<f64>) -> String {
        let sci = if self.always_scientific {
            true
        } else if !v.is_finite() || v == 0.0 {
            false
        } else {
            let exp_value = v.abs().log10().floor() as i32;
            let exp_step = if let Some(step) = step {
                if step <= 0.0 || !step.is_finite() {
                    0
                } else {
                    step.abs().log10().floor() as i32
                }
            } else {
                0
            };
            exp_value <= self.scientific_min_exp
                || exp_value >= self.scientific_max_exp
                || exp_step <= self.scientific_min_exp
                || exp_step >= self.scientific_max_exp
        };

        let formatted = if sci {
            if v == 0.0 || !v.is_finite() {
                // Just show the value as-is with requested precision if zero/NaN/inf
                format!("{:.*}", decimals, v)
            } else {
                // Create a compact scientific representation like 1.23e5 (no +00 padding)
                let sign = if v.is_sign_negative() { -1.0 } else { 1.0 };
                let av = v.abs();
                let exp = av.log10().floor() as i32;
                let pow = 10f64.powi(exp);
                let mant = sign * (av / pow);
                if exp == 0 {
                    format!("{:.*}", decimals, mant)
                } else {
                    format!("{:.*}e{}", decimals, mant, exp)
                }
            }
        } else {
            format!("{:.*}", decimals, v)
        };

        if let Some(unit) = &self.unit {
            format!("{} {}", formatted, unit)
        } else {
            formatted
        }
    }
}

/// Axis type enum: Time or Value (Value holds optional unit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AxisType {
    Time(TimeFormat),
    Value(ValueFormat),
}

/// Settings for a single axis (X or Y).
#[derive(Clone, Debug)]
pub struct AxisSettings {
    pub log_scale: bool,
    pub name: Option<String>,
    pub bounds: (f64, f64),
    pub auto_fit: bool,
    pub keep_max_fit: bool,
    pub axis_type: AxisType,

    /// Decimal places used for value-axis formatting in scope menus.
    pub value_decimals: usize,
    /// When `true`, the axis label (name and unit) is shown on the plot. This is independent of
    pub show_label: bool,
    /// Time in seconds over which time-dependent geometry fades out on this
    /// axis. Zero disables fading/history rendering.
    pub fade_seconds: f64,
}

impl Default for AxisSettings {
    fn default() -> Self {
        Self {
            log_scale: false,
            name: None,
            bounds: (0.0, 1.0),
            auto_fit: false,
            keep_max_fit: false,
            axis_type: AxisType::Value(ValueFormat::default()),
            value_decimals: 4,
            show_label: false,
            fade_seconds: 0.0,
        }
    }
}

impl AxisSettings {
    pub fn new_time_axis() -> Self {
        Self {
            name: Some("Time".to_string()),
            axis_type: AxisType::Time(TimeFormat::default()),
            ..Default::default()
        }
    }

    /// Get the unit for this axis. Returns "s" for time axes and the configured unit for value axes.
    pub fn get_unit(&self) -> Option<String> {
        match &self.axis_type {
            AxisType::Time(_) => Some("s".to_string()),
            AxisType::Value(format) => format.unit.clone(),
        }
    }

    /// Set the unit for value axes. For time axes this is a no-op.
    pub fn set_unit(&mut self, unit: Option<String>) {
        match &mut self.axis_type {
            AxisType::Time(_) => {}
            AxisType::Value(format) => format.unit = unit,
        }
    }

    /// Format a value, with special handling for time axes.
    ///
    /// The `x_formatter` field controls the exact rendering mode. When set to
    /// * time axes → [`TimeFormatter`] driven by [`bounds`](Self::bounds) (the visible X range).
    /// * value axes → adaptive decimal / scientific notation.
    pub fn format_value(&self, v: f64, step: Option<f64>) -> String {
        match &self.axis_type {
            AxisType::Time(fmt) => fmt.format_value(v, self.value_decimals),
            AxisType::Value(fmt) => fmt.format_value(v, self.value_decimals, step),
        }
    }
}

/// Scope type: time-based, XY, spatial 3D, or 3D with a fixed time axis.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum ScopeType {
    TimeScope,
    XYScope,
    /// Three-dimensional spatial line/surface scope rendered by the CPU 3D renderer.
    XYZScope,
    /// Three-dimensional scope whose horizontal/right-pointing X axis is the
    /// shared time axis. Rows bind the two remaining spatial/value axes and
    /// use the same renderer as [`ScopeType::XYZScope`].
    XYTimeScope,
}

impl ScopeType {
    /// Whether this scope is rendered through the 3D scene pipeline.
    pub fn is_3d(self) -> bool {
        matches!(self, Self::XYZScope | Self::XYTimeScope)
    }

    /// Whether this scope uses the fixed-time XY-time variant of the 3D scene.
    pub fn is_xy_time(self) -> bool {
        matches!(self, Self::XYTimeScope)
    }
}

/// Position of the plot legend within the plot area.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LegendPosition {
    #[default]
    LeftTop,
    RightTop,
    LeftBottom,
    RightBottom,
}

impl From<LegendPosition> for egui_plot::Corner {
    fn from(pos: LegendPosition) -> Self {
        match pos {
            LegendPosition::LeftTop => egui_plot::Corner::LeftTop,
            LegendPosition::RightTop => egui_plot::Corner::RightTop,
            LegendPosition::LeftBottom => egui_plot::Corner::LeftBottom,
            LegendPosition::RightBottom => egui_plot::Corner::RightBottom,
        }
    }
}

/// Central state for the scope display.
pub struct ScopeData {
    pub id: usize,
    pub name: String,
    pub y_axis: AxisSettings,
    pub x_axis: AxisSettings,
    pub time_window: f64,
    pub scope_type: ScopeType,
    pub xy_pairs: Vec<(Option<TraceRef>, Option<TraceRef>, TraceLook, Color3DSource)>,
    /// Optional scalar color bindings for ordinary time-scope rows. Missing
    /// entries mean fixed trace color. Keyed by trace because time-scope row
    /// order itself remains a flat trace list.
    pub time_colors: std::collections::HashMap<TraceRef, Color3DSource>,
    /// Z-axis settings for XYZ scopes.
    pub z_axis: AxisSettings,
    /// Independent scalar/color axis settings for XYZ scopes.
    pub color_axis: ColorAxisSettings,
    /// Streamed 3D line bindings for XYZ scopes.
    pub xyz_series: Vec<XyzSeriesBinding>,
    /// Automatic shared-math surfaces use an adaptive resolution by default.
    /// Disable this to force `surface_resolution` samples per axis.
    pub surface_resolution_auto: bool,
    /// Manual per-axis resolution request for math-driven surfaces. Multiple
    /// scopes share one cache, so the highest manual request is evaluated and
    /// lower-resolution consumers can render a subset of it.
    pub surface_resolution: usize,
    /// Orbit camera state for XYZ scopes.
    pub camera3d: Camera3DState,
    /// Revision-keyed CPU scene cache for XYZ scopes. Transient runtime state.
    pub scene3d_cache: Option<(u64, crate::data::scene3d::Scene3D)>,
    /// Temporally smoothed auto-fit bounds used by the XYZ renderer. Keeping
    /// this separate from the raw scene bounds prevents per-chunk extrema
    /// jitter from visibly pumping the normalization cube.
    pub xyz_stable_bounds: Option<([f64; 3], [f64; 3])>,
    /// Temporally smoothed scalar-color bounds for XYZ scopes.
    pub xyz_stable_color_bounds: Option<(f64, f64)>,
    pub paused: bool,
    pub show_legend: bool,
    /// When `true`, the legend is unconditionally hidden regardless of `show_legend`.
    /// Useful for compact/embedded layouts where an overlay legend wastes space.
    pub force_hide_legend: bool,
    pub show_info_in_legend: bool,
    /// Position of the legend within the plot area.
    pub legend_position: LegendPosition,
    /// When `true`, the plot background grid is visible.
    pub show_grid: bool,

    pub trace_order: Vec<TraceRef>,
    pub clicked_point: Option<[f64; 2]>,
    /// Full XYZ coordinates when `clicked_point` was picked in an XYZ scope.
    pub clicked_point3d: Option<[f64; 3]>,
    pub clicked_screen_pos: Option<[f32; 2]>,
    /// When `true`, clicking while paused sets `clicked_point` without resuming.
    /// Set by the measurement panel when measurements exist.
    pub measurement_active: bool,
    /// If `true`, clicking the plot toggles pause/resume. Set to `false` to
    /// completely disable this default interaction (useful for embedded or
    /// interactive applications that handle pausing externally).
    pub pause_on_click: bool,
    /// X-coordinate range of active measurement points on this scope.
    /// Set by the measurement panel each frame so that `live_update` can
    /// extend `x_axis.bounds` to keep measurement markers in view after
    /// the scope is resumed.
    pub measurement_x_range: Option<(f64, f64)>,
    /// Legend item ids hidden via legend clicks on this scope, refreshed each
    /// frame by the scope renderer. Transient — used by overlays (measurements,
    /// markers) to exclude hidden points from bounds calculations.
    pub legend_hidden_items: HashSet<egui_plot::ItemId>,
    /// The egui `Id` of this scope's plot widget, captured during render.
    /// Needed to address this scope's `PlotMemory` (e.g. hidden legend items)
    /// from outside the render pass — e.g. controller-driven visibility
    /// changes. Transient, not serialized.
    pub plot_id: Option<egui::Id>,
    pub last_plot_bounds: Option<([f64; 2], [f64; 2])>,
    pub last_plot_screen_rect: Option<[f32; 4]>,
    /// Axes (inner plot) rect `[left, top, right, bottom]` in screen
    /// space — the rect data coordinates map onto. The egui path
    /// records `transform.frame()`; the volcano path records the
    /// margin-derived axes rect. Observability for parity tests.
    pub last_axes_screen_rect: Option<[f32; 4]>,
    /// Last frame's legend overlay rect (min.x,min.y,max.x,max.y) —
    /// observable for parity/E2E checks; `None` when no legend drew.
    pub legend_overlay_rect: Option<[f32; 4]>,
    /// Number of entries rendered in the legend overlay last frame —
    /// observable for parity/E2E checks (e.g. XY pair + newest-point
    /// marker must merge into a single entry).
    pub legend_entry_count: usize,
    pub rendered_this_frame: bool,
    /// VolcanoPlot render surface + enable flag (feature `volcano`).
    /// Seeded from `LIVEPLOT_VOLCANO` at construction; embedders/tests
    /// can set it per scope.
    #[cfg(feature = "volcano")]
    pub volcano_surface: Option<crate::volcano::VolcanoSurface>,
    #[cfg(feature = "volcano")]
    pub volcano_enabled: bool,
    /// Traces the pointer hovers over *inside* this scope's plot area
    /// (volcano path — egui_plot does its own item hover). Refreshed
    /// each frame by the scope renderer; unioned with
    /// `traces.hover_trace` (traces-list hover) for emphasis.
    /// Transient, not serialized.
    #[cfg(feature = "volcano")]
    pub volcano_scope_hover: Vec<TraceRef>,
    /// Frames the VolcanoPlot FFI dropped (size-mismatch readback) —
    /// observability for parity/robustness tests.
    #[cfg(feature = "volcano")]
    pub volcano_dropped_frames: u32,
    /// When `true`, newly discovered traces are auto-assigned to this scope
    /// instead of the primary (first) scope.  Managed by
    /// `LiveplotPanel::set_default_scope`; at most one scope should have it set.
    pub is_default_target: bool,
    /// Set to `true` when a trace/datafield is dropped on this scope's plot
    /// area so the parent can promote it to the default target for future
    /// traces (`LiveplotPanel::sync_default_scope_target`).
    pub wants_default_target: bool,
    /// Cache key for y-bounds auto-fit: (total_visible_points, max_timestamp).
    /// When this matches the previous value, `fit_y_bounds` is skipped.
    /// XY scopes bypass the cache and always refit (see `update`).
    cached_y_fit_key: Option<(usize, Option<f64>)>,
    /// Cache key for x-bounds auto-fit: (total_visible_points, max_timestamp).
    /// XY scopes bypass the cache and always refit (see `update`).
    cached_x_fit_key: Option<(usize, Option<f64>)>,
}

impl Default for ScopeData {
    fn default() -> Self {
        Self {
            id: 0,
            name: "Scope".to_string(),
            y_axis: AxisSettings::default(),
            x_axis: AxisSettings::new_time_axis(),
            time_window: 10.0,
            scope_type: ScopeType::TimeScope,
            xy_pairs: Vec::new(),
            time_colors: std::collections::HashMap::new(),
            z_axis: AxisSettings::default(),
            color_axis: ColorAxisSettings::default(),
            xyz_series: Vec::new(),
            surface_resolution_auto: true,
            surface_resolution: crate::data::math_grid::AUTO_GRID_AXIS_SAMPLES,
            camera3d: Camera3DState::default(),
            scene3d_cache: None,
            xyz_stable_bounds: None,
            xyz_stable_color_bounds: None,
            paused: false,
            show_legend: true,
            force_hide_legend: false,
            show_info_in_legend: false,
            legend_position: LegendPosition::default(),
            show_grid: true,
            trace_order: Vec::new(),
            clicked_point: None,
            clicked_point3d: None,
            clicked_screen_pos: None,
            measurement_active: false,
            pause_on_click: false,
            measurement_x_range: None,
            legend_hidden_items: HashSet::new(),
            plot_id: None,
            last_plot_bounds: None,
            last_plot_screen_rect: None,
            last_axes_screen_rect: None,
            legend_overlay_rect: None,
            legend_entry_count: 0,
            rendered_this_frame: false,
            #[cfg(feature = "volcano")]
            volcano_surface: None,
            #[cfg(feature = "volcano")]
            // LIVEPLOT_VOLCANO opts in; LIVEPLOT_VOLCANO_DISABLE is an
            // escape hatch that always wins (e.g. bug reports, bisects).
            volcano_enabled: std::env::var_os("LIVEPLOT_VOLCANO").is_some()
                && std::env::var_os("LIVEPLOT_VOLCANO_DISABLE").is_none(),
            #[cfg(feature = "volcano")]
            volcano_scope_hover: Vec::new(),
            #[cfg(feature = "volcano")]
            volcano_dropped_frames: 0,
            is_default_target: false,
            wants_default_target: false,
            cached_y_fit_key: None,
            cached_x_fit_key: None,
        }
    }
}

type XyzFitSceneBounds = (Option<([f64; 3], [f64; 3])>, Option<(f64, f64)>);

impl ScopeData {
    pub fn remove_trace(&mut self, trace: &TraceRef) {
        self.trace_order.retain(|t| t != trace);
        for (x, y, _look, _color) in self.xy_pairs.iter_mut() {
            if x.as_ref() == Some(trace) {
                *x = None;
            }
            if y.as_ref() == Some(trace) {
                *y = None;
            }
        }
        self.xy_pairs
            .retain(|(x, y, _, _)| x.is_some() || y.is_some());
        self.time_colors.remove(trace);
        for series in self.xyz_series.iter_mut() {
            for axis in [&mut series.x, &mut series.y, &mut series.z] {
                if matches!(axis, crate::data::scene3d::Axis3DSource::Trace(t) if t == trace) {
                    *axis = crate::data::scene3d::Axis3DSource::None;
                }
            }
            if matches!(&series.color, crate::data::scene3d::Color3DSource::Trace(t) if t == trace)
            {
                series.color = crate::data::scene3d::Color3DSource::Fixed;
            }
        }
        self.scene3d_cache = None;
    }

    /// Enforce the fixed time axis of an XY-time scope. The right-pointing
    /// horizontal X axis is shared by every row, matching the fixed time axis
    /// behavior of ordinary time scopes. Users bind only Y/Z/color in this
    /// mode; programmatic or migrated X bindings are normalized here.
    pub fn enforce_xy_time_axis(&mut self) {
        if self.scope_type != ScopeType::XYTimeScope {
            return;
        }
        if !matches!(self.x_axis.axis_type, AxisType::Time(_)) {
            self.x_axis.axis_type = AxisType::Time(TimeFormat::default());
        }
        let mut changed = false;
        for series in &mut self.xyz_series {
            use crate::data::scene3d::Axis3DSource;
            if matches!(series.x, Axis3DSource::Time) {
                continue;
            }
            if matches!(series.z, Axis3DSource::Time) {
                // `XyzSeriesBinding::xy_time` uses the mathematical row order
                // (x, y, time). The fixed-time scene representation keeps time
                // in the first scene axis so it remains the horizontal axis;
                // translate the two user-visible spatial cells into Y/Z.
                let x = std::mem::replace(&mut series.x, Axis3DSource::Time);
                let y = std::mem::replace(&mut series.y, Axis3DSource::None);
                series.y = x;
                series.z = y;
            } else {
                series.x = Axis3DSource::Time;
            }
            changed = true;
        }
        if changed {
            self.scene3d_cache = None;
        }
    }

    /// Clear the implicit fixed-time X cells when leaving XY-time mode.
    /// In that mode `Time` is not a user-chosen X binding; keeping it after
    /// switching to spatial XYZ would silently turn every row into a time
    /// trajectory instead of restoring an editable spatial X cell.
    pub fn clear_fixed_xy_time_row_axes(&mut self) {
        let mut changed = false;
        for series in &mut self.xyz_series {
            if matches!(series.x, crate::data::scene3d::Axis3DSource::Time) {
                series.x = crate::data::scene3d::Axis3DSource::None;
                changed = true;
            }
        }
        if changed {
            self.scene3d_cache = None;
        }
    }

    /// Append traces that are not already members of this scope, respecting
    /// the scope type: XY scopes rebuild `xy_pairs` from `trace_order` so
    /// appended traces are paired consecutively.
    pub fn assign_new_traces(
        &mut self,
        names: impl IntoIterator<Item = TraceRef>,
        traces: &TracesCollection,
    ) {
        let mut added_names = Vec::new();
        for n in names {
            if !self.trace_order.iter().any(|t| t == &n) {
                self.trace_order.push(n.clone());
                added_names.push(n);
            }
        }
        if added_names.is_empty() {
            return;
        }
        match self.scope_type {
            ScopeType::XYScope => self.rebuild_xy_pairs_from_trace_order(traces),
            ScopeType::XYZScope | ScopeType::XYTimeScope => {
                // Fill XYZ rows in spatial-column order, creating a new row
                // when the existing rows are complete. XY-time scopes reserve
                // X for their fixed shared time axis, so automatic assignment
                // starts at Y there. Color remains optional/fixed and is
                // assigned explicitly in the four-column grid.
                let fixed_time_x = self.scope_type == ScopeType::XYTimeScope;
                for name in added_names {
                    if self
                        .xyz_series
                        .iter()
                        .any(|series| series.uses_trace(&name))
                    {
                        continue;
                    }
                    let mut placed = false;
                    for series in self.xyz_series.iter_mut() {
                        if !fixed_time_x
                            && matches!(series.x, crate::data::scene3d::Axis3DSource::None)
                        {
                            series.x = crate::data::scene3d::Axis3DSource::Trace(name.clone());
                            placed = true;
                            break;
                        }
                        if matches!(series.y, crate::data::scene3d::Axis3DSource::None) {
                            series.y = crate::data::scene3d::Axis3DSource::Trace(name.clone());
                            placed = true;
                            break;
                        }
                        if matches!(series.z, crate::data::scene3d::Axis3DSource::None) {
                            series.z = crate::data::scene3d::Axis3DSource::Trace(name.clone());
                            placed = true;
                            break;
                        }
                    }
                    if !placed {
                        let mut series = crate::data::scene3d::XyzSeriesBinding {
                            look: TraceLook::new(self.xyz_series.len()),
                            ..Default::default()
                        };
                        if fixed_time_x {
                            series.x = crate::data::scene3d::Axis3DSource::Time;
                            series.y = crate::data::scene3d::Axis3DSource::Trace(name);
                        } else {
                            series.x = crate::data::scene3d::Axis3DSource::Trace(name);
                        }
                        self.xyz_series.push(series);
                    }
                }
                self.enforce_xy_time_axis();
                self.scene3d_cache = None;
            }
            ScopeType::TimeScope => {}
        }
    }

    /// Rebuild `xy_pairs` from the flat `trace_order`, pairing consecutive
    /// traces.  Pair looks of still-matching pairs are preserved; new pairs
    /// inherit the look of the X trace when available.
    pub fn rebuild_xy_pairs_from_trace_order(&mut self, traces: &TracesCollection) {
        let mut existing: HashMap<(TraceRef, TraceRef), TraceLook> = HashMap::new();
        for (x, y, look, _color) in self.xy_pairs.iter() {
            let (Some(x), Some(y)) = (x.as_ref(), y.as_ref()) else {
                continue;
            };
            existing.insert((x.clone(), y.clone()), look.clone());
        }

        let traces_in_order = self.trace_order.clone();
        let mut rebuilt: Vec<(
            Option<TraceRef>,
            Option<TraceRef>,
            TraceLook,
            crate::data::scene3d::Color3DSource,
        )> = Vec::new();

        let mut i = 0usize;
        while i < traces_in_order.len() {
            let x = traces_in_order[i].clone();
            let y = traces_in_order.get(i + 1).cloned();

            let look = if let Some(y) = y.as_ref() {
                existing
                    .get(&(x.clone(), y.clone()))
                    .cloned()
                    .or_else(|| traces.get_trace(&x).map(|t| t.look.clone()))
                    .unwrap_or_else(TraceLook::default)
            } else {
                traces
                    .get_trace(&x)
                    .map(|t| t.look.clone())
                    .unwrap_or_default()
            };

            rebuilt.push((Some(x), y, look, Color3DSource::Fixed));
            i += 2;
        }
        self.xy_pairs = rebuilt;
    }

    /// Auto-pair declared vector/matrix group elements into XY pairs:
    /// `x[i] × y[i]` for consecutive declared groups present in this scope.
    ///
    /// Bases are taken in order of first appearance in `trace_order` and
    /// paired two-by-two; elements pair by *declared index* (not list
    /// position), so missing elements simply produce no pair. Existing
    /// pairs that don't involve an auto-paired member are preserved.
    /// Returns the number of pairs created.
    pub fn auto_pair_vector_elements(&mut self, traces: &TracesCollection) -> usize {
        if self.scope_type != ScopeType::XYScope {
            return 0;
        }
        // Collect declared-group elements in trace_order, grouped by base.
        let mut bases: Vec<TraceRef> = Vec::new();
        let mut members: HashMap<TraceRef, Vec<TraceRef>> = HashMap::new();
        for name in &self.trace_order {
            let Some(g) = traces.vectors.group_of(name) else {
                continue;
            };
            if !bases.contains(&g.base) {
                bases.push(g.base.clone());
            }
            members
                .entry(g.base.clone())
                .or_default()
                .push(name.clone());
        }
        if bases.len() < 2 {
            return 0;
        }
        // Pair consecutive bases; elements pair by declared flat index.
        let mut paired: HashSet<TraceRef> = HashSet::new();
        let mut new_pairs: Vec<(
            Option<TraceRef>,
            Option<TraceRef>,
            TraceLook,
            crate::data::scene3d::Color3DSource,
        )> = Vec::new();
        let mut i = 0usize;
        while i + 1 < bases.len() {
            let (xb, yb) = (&bases[i], &bases[i + 1]);
            // index → element name on both sides; pairs emit in index order.
            let x_by_idx: HashMap<usize, &TraceRef> = members[xb]
                .iter()
                .filter_map(|e| traces.vectors.element_index(e).map(|k| (k, e)))
                .collect();
            let y_by_idx: HashMap<usize, &TraceRef> = members[yb]
                .iter()
                .filter_map(|e| traces.vectors.element_index(e).map(|k| (k, e)))
                .collect();
            let mut idxs: Vec<usize> = x_by_idx
                .keys()
                .filter(|k| y_by_idx.contains_key(*k))
                .copied()
                .collect();
            idxs.sort_unstable();
            for xi in idxs {
                let xe = x_by_idx[&xi];
                let ye = y_by_idx[&xi];
                let look = traces
                    .get_trace(xe)
                    .map(|t| t.look.clone())
                    .unwrap_or_default();
                new_pairs.push((
                    Some((*xe).clone()),
                    Some((*ye).clone()),
                    look,
                    Color3DSource::Fixed,
                ));
                paired.insert((*xe).clone());
                paired.insert((*ye).clone());
            }
            i += 2;
        }
        if new_pairs.is_empty() {
            return 0;
        }
        // Drop existing pairs touching an auto-paired member (they're being
        // re-paired); keep everything else.
        let mut kept: Vec<(
            Option<TraceRef>,
            Option<TraceRef>,
            TraceLook,
            crate::data::scene3d::Color3DSource,
        )> = self
            .xy_pairs
            .iter()
            .filter(|(x, y, _, _)| {
                let touches = |t: &Option<TraceRef>| t.as_ref().is_some_and(|t| paired.contains(t));
                !touches(x) && !touches(y)
            })
            .cloned()
            .collect();
        let new_pairs_len = new_pairs.len();
        kept.extend(new_pairs);
        self.xy_pairs = kept;
        self.rebuild_trace_order_from_xy_pairs();
        new_pairs_len
    }

    /// Rebuild the flat `trace_order` from `xy_pairs` (paired traces first,
    /// then any leftovers), used when switching an XY scope back to a time
    /// scope.
    pub fn rebuild_trace_order_from_xy_pairs(&mut self) {
        let mut ordered: Vec<TraceRef> = Vec::new();
        for (x, y, _look, _color) in self.xy_pairs.iter() {
            if let Some(x) = x.as_ref() {
                ordered.push(x.clone());
            }
            if let Some(y) = y.as_ref() {
                ordered.push(y.clone());
            }
        }
        for t in self.trace_order.iter() {
            if !ordered.contains(t) {
                ordered.push(t.clone());
            }
        }
        self.trace_order = ordered;
    }

    pub fn update(&mut self, traces: &TracesCollection) {
        // Keep trace_order in sync with current traces: drop missing, append new.
        // Entries whose trace is not yet created but has a pending style
        // (restored session state) are kept so the restored order survives
        // until the trace actually arrives.
        self.trace_order
            .retain(|n| traces.contains_key(n) || traces.is_pending(n));

        // Keep XY pairs in sync with current traces.
        // Incomplete pairs (None) are allowed, but are not rendered/used until complete.
        self.xy_pairs.retain(|(x, y, _, _)| {
            let member_kept = |t: &Option<TraceRef>| {
                t.as_ref()
                    .is_none_or(|t| traces.contains_key(t) || traces.is_pending(t))
            };
            member_kept(x) && member_kept(y) && !(x.is_none() && y.is_none())
        });

        // Compute a cheap cache key: (total visible points, max timestamp).
        // This is O(num_traces) — much cheaper than the O(total_points) fit functions.
        let (total_pts, max_ts) = self
            .trace_order
            .iter()
            .filter_map(|name| traces.get_trace(name))
            .filter(|t| t.look.visible)
            .fold((0usize, None::<f64>), |(len, max_ts), t| {
                let ts = if self.paused {
                    t.snap
                        .as_ref()
                        .and_then(|s| s.back().map(|p| p[0]))
                        .or_else(|| t.live.back().map(|p| p[0]))
                } else {
                    t.live.back().map(|p| p[0])
                };
                let buf_len = if self.paused {
                    t.snap.as_ref().map(|s| s.len()).unwrap_or(t.live.len())
                } else {
                    t.live.len()
                };
                let new_max = match (max_ts, ts) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, None) => a,
                    (None, b) => b,
                };
                (len + buf_len, new_max.map(|t| (t * 10.0).round() / 10.0))
            });

        // For XY scopes (e.g. the FFT panel) the extents can change while
        // the point count and x-range stay identical — a recomputed
        // spectrum keeps the same frequency bins but new magnitudes, so
        // the (total_pts, max_ts) key never changes and autofit would
        // freeze with peaks clipping at the bound. XY scopes always
        // refit — their buffers are bounded by the FFT size, so the
        // O(points) fit the cache exists to avoid is cheap here.
        let is_xy = self.scope_type == ScopeType::XYScope;
        // XYZ bounds are derived from the joined 3D scene by the XYZ renderer.
        // Running the 2D trace-wise fit here is both wasted CPU and a source of
        // normalization flicker because it does not understand axis bindings.
        let is_xyz = self.scope_type.is_3d();

        if self.x_axis.auto_fit && !is_xyz {
            let key = (total_pts, max_ts);
            if is_xy || self.cached_x_fit_key != Some(key) {
                self.fit_x_bounds(traces, self.x_axis.keep_max_fit);
                self.cached_x_fit_key = Some(key);
            }
        }

        self.live_update(traces);

        if self.y_axis.auto_fit && !is_xyz {
            let key = (total_pts, max_ts);
            if is_xy || self.cached_y_fit_key != Some(key) {
                self.fit_y_bounds(traces, self.y_axis.keep_max_fit);
                self.cached_y_fit_key = Some(key);
            }
        }

        if self.color_axis.auto_fit
            && matches!(self.scope_type, ScopeType::TimeScope | ScopeType::XYScope)
        {
            self.fit_color_axis_once_2d(traces);
        }
    }

    fn live_update(&mut self, traces: &TracesCollection) {
        if self.scope_type == ScopeType::TimeScope {
            if !self.paused {
                // Use only traces assigned to this scope to determine the current time
                let now = self
                    .trace_order
                    .iter()
                    .filter_map(|name| traces.get_trace(name))
                    .filter_map(|trace| trace.live.back().map(|last| last[0]))
                    .fold(None, |acc: Option<f64>, val| {
                        Some(acc.map_or(val, |a: f64| a.max(val)))
                    })
                    .unwrap_or(self.time_window);
                let time_lower = now - self.time_window;
                // Extend the lower bound to keep any active measurement markers
                // visible. Without this, markers scroll off-screen after resuming
                // because set_plot_bounds_x forces the view to the current window.
                let x_lower = if let Some((m_min, _)) = self.measurement_x_range {
                    m_min.min(time_lower)
                } else {
                    time_lower
                };
                self.x_axis.bounds = (x_lower, now);
            } else {
                let diff = ((self.x_axis.bounds.1 - self.x_axis.bounds.0) - self.time_window) / 2.0;
                self.x_axis.bounds = (self.x_axis.bounds.0 + diff, self.x_axis.bounds.1 - diff);
            }
        }
    }

    pub fn fit_x_bounds(&mut self, traces: &TracesCollection, not_shrink: bool) {
        if self.scope_type == ScopeType::XYScope && !self.xy_pairs.is_empty() {
            let mut min_x = f64::MAX;
            let mut max_x = f64::MIN;
            let tol = 1e-9_f64;

            for (x_name, y_name, pair_look, _pair_color) in self.xy_pairs.iter() {
                let (Some(x_name), Some(y_name)) = (x_name.as_ref(), y_name.as_ref()) else {
                    continue;
                };

                let (Some(x_tr), Some(y_tr)) = (traces.get_trace(x_name), traces.get_trace(y_name))
                else {
                    continue;
                };
                if !pair_look.visible || !x_tr.look.visible || !y_tr.look.visible {
                    continue;
                }

                let x_pts = traces.get_points_ref(x_name, self.paused);
                let y_pts = traces.get_points_ref(y_name, self.paused);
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
                let x_spatial = spatial_only_axis_dependency(x_dep);
                let y_spatial = spatial_only_axis_dependency(y_dep);
                if x_spatial != y_spatial {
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
                    for ([x, _], _) in compose_spatial_temporal_points(
                        function_pts,
                        temporal_pts,
                        function_offset,
                        temporal_offset,
                        function_is_x,
                    ) {
                        if x.is_finite() {
                            min_x = min_x.min(x);
                            max_x = max_x.max(x);
                        }
                    }
                    continue;
                }

                let mut i = 0usize;
                let mut j = 0usize;
                while i < x_pts.len() && j < y_pts.len() {
                    let tx = x_pts[i][0];
                    let ty = y_pts[j][0];
                    let dt = tx - ty;
                    if dt.abs() <= tol {
                        let x = x_pts[i][1] + x_tr.offset;
                        if x < min_x {
                            min_x = x;
                        }
                        if x > max_x {
                            max_x = x;
                        }
                        i += 1;
                        j += 1;
                    } else if dt < 0.0 {
                        i += 1;
                    } else {
                        j += 1;
                    }
                }
            }

            if min_x < max_x {
                if not_shrink {
                    let cur = self.x_axis.bounds;
                    self.x_axis.bounds = (min_x.min(cur.0), max_x.max(cur.1));
                } else {
                    self.x_axis.bounds = (min_x, max_x);
                }
                self.time_window = self.x_axis.bounds.1 - self.x_axis.bounds.0;
            }
            return;
        }

        let mut min_x = f64::MAX;
        let mut max_x = f64::MIN;
        for name in self.trace_order.iter() {
            let Some(trace) = traces.get_trace(name) else {
                continue;
            };
            if !trace.look.visible {
                continue;
            }
            let points = if self.paused {
                if let Some(snap) = &trace.snap {
                    snap
                } else {
                    &trace.live
                }
            } else {
                &trace.live
            };
            for p in points.iter() {
                if p[0] < min_x {
                    min_x = p[0];
                }
                if p[0] > max_x {
                    max_x = p[0];
                }
            }
        }
        if min_x < max_x {
            if not_shrink {
                let cur = self.x_axis.bounds;
                self.x_axis.bounds = (min_x.min(cur.0), max_x.max(cur.1));
            } else {
                self.x_axis.bounds = (min_x, max_x);
            }
            self.time_window = self.x_axis.bounds.1 - self.x_axis.bounds.0;
        } else if min_x == max_x {
            if min_x < 0.0 {
                self.x_axis.bounds = (min_x, 0.0);
                self.time_window = -min_x;
            } else if min_x > 0.0 {
                self.x_axis.bounds = (0.0, min_x);
                self.time_window = min_x;
            } else {
                // Both min and max are zero; set to -1.0 to 1.0
                self.x_axis.bounds = (-1.0, 1.0);
                self.time_window = 2.0;
            }
        }
    }

    pub fn fit_y_bounds(&mut self, traces: &TracesCollection, not_shrink: bool) {
        if self.scope_type == ScopeType::XYScope && !self.xy_pairs.is_empty() {
            let mut min_y = f64::MAX;
            let mut max_y = f64::MIN;
            let tol = 1e-9_f64;

            for (x_name, y_name, pair_look, _pair_color) in self.xy_pairs.iter() {
                // Independent-x rows (`X=x`, one assigned y trace) still have
                // a meaningful scalar range whether the trace is axis-shaped
                // or a moving horizontal time-only level.
                if x_name.is_none() {
                    let Some(y_name) = y_name.as_ref() else {
                        continue;
                    };
                    let Some(y_tr) = traces.get_trace(y_name) else {
                        continue;
                    };
                    if !pair_look.visible || !y_tr.look.visible {
                        continue;
                    }
                    if let Some(y_pts) = traces.get_points_ref(y_name, self.paused) {
                        for point in y_pts.iter() {
                            let y = point[1] + y_tr.offset;
                            if y.is_finite() {
                                min_y = min_y.min(y);
                                max_y = max_y.max(y);
                            }
                        }
                    }
                    continue;
                }
                let (Some(x_name), Some(y_name)) = (x_name.as_ref(), y_name.as_ref()) else {
                    continue;
                };

                let (Some(x_tr), Some(y_tr)) = (traces.get_trace(x_name), traces.get_trace(y_name))
                else {
                    continue;
                };
                if !pair_look.visible || !x_tr.look.visible || !y_tr.look.visible {
                    continue;
                }

                let x_pts = traces.get_points_ref(x_name, self.paused);
                let y_pts = traces.get_points_ref(y_name, self.paused);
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
                let x_spatial = spatial_only_axis_dependency(x_dep);
                let y_spatial = spatial_only_axis_dependency(y_dep);
                if x_spatial != y_spatial {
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
                    for ([_, y], _) in compose_spatial_temporal_points(
                        function_pts,
                        temporal_pts,
                        function_offset,
                        temporal_offset,
                        function_is_x,
                    ) {
                        if y.is_finite() {
                            min_y = min_y.min(y);
                            max_y = max_y.max(y);
                        }
                    }
                    continue;
                }

                let mut i = 0usize;
                let mut j = 0usize;
                while i < x_pts.len() && j < y_pts.len() {
                    let tx = x_pts[i][0];
                    let ty = y_pts[j][0];
                    let dt = tx - ty;
                    if dt.abs() <= tol {
                        let y = y_pts[j][1] + y_tr.offset;
                        if y < min_y {
                            min_y = y;
                        }
                        if y > max_y {
                            max_y = y;
                        }
                        i += 1;
                        j += 1;
                    } else if dt < 0.0 {
                        i += 1;
                    } else {
                        j += 1;
                    }
                }
            }

            if min_y < max_y {
                if not_shrink {
                    let cur = self.y_axis.bounds;
                    self.y_axis.bounds = (min_y.min(cur.0), max_y.max(cur.1));
                } else {
                    self.y_axis.bounds = (min_y, max_y);
                }
            }
            return;
        }

        let mut min_y = f64::MAX;
        let mut max_y = f64::MIN;
        let x_bounds = self.x_axis.bounds;
        for name in self.trace_order.iter() {
            let Some(trace) = traces.get_trace(name) else {
                continue;
            };
            if !trace.look.visible {
                continue;
            }
            let points = if self.paused {
                if let Some(snap) = &trace.snap {
                    snap
                } else {
                    &trace.live
                }
            } else {
                &trace.live
            };
            // Sorted by x → binary-search the window start instead of
            // scanning the leading out-of-view prefix.
            let (s0, s1) = points.as_slices();
            let lo = s0.partition_point(|p| p[0] < x_bounds.0)
                + s1.partition_point(|p| p[0] < x_bounds.0);
            for p in points.iter().skip(lo) {
                if p[0] > x_bounds.1 {
                    break;
                }
                let y = p[1] + trace.offset;
                if y < min_y {
                    min_y = y;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
        if min_y < max_y {
            if not_shrink {
                let cur = self.y_axis.bounds;
                self.y_axis.bounds = (min_y.min(cur.0), max_y.max(cur.1));
            } else {
                self.y_axis.bounds = (min_y, max_y);
            }
        } else if min_y == max_y {
            if min_y < 0.0 {
                self.y_axis.bounds = (min_y, 0.0);
            } else if min_y > 0.0 {
                self.y_axis.bounds = (0.0, max_y);
            } else {
                // Both min and max are zero; set to -1.0 to 1.0
                self.y_axis.bounds = (-1.0, 1.0);
            }
        }
    }

    pub fn fit_bounds(&mut self, traces: &TracesCollection, not_shrink: bool) {
        self.fit_x_bounds(traces, not_shrink);
        self.fit_y_bounds(traces, not_shrink);
    }

    /// Fit the scalar color axis for ordinary time/XY scopes. These scopes
    /// currently support fixed or trace-driven scalar colors, so the fit is a
    /// direct min/max scan of the bound scalar traces (including offsets).
    pub fn fit_color_axis_once_2d(&mut self, traces: &TracesCollection) {
        let mut sources = Vec::new();
        if self.scope_type == ScopeType::XYScope {
            for (_, _, _, color) in &self.xy_pairs {
                sources.push(color);
            }
        } else if self.scope_type == ScopeType::TimeScope {
            sources.extend(self.time_colors.values());
        }
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for source in sources {
            let crate::data::scene3d::Color3DSource::Trace(name) = source else {
                continue;
            };
            let Some(points) = traces.get_points_ref(name, self.paused) else {
                continue;
            };
            let offset = traces.get_trace(name).map_or(0.0, |tr| tr.offset);
            for point in points.iter() {
                let value = point[1] + offset;
                if value.is_finite() {
                    lo = lo.min(value);
                    hi = hi.max(value);
                }
            }
        }
        if let Some(range) = Self::momentary_fit_range(lo, hi) {
            self.color_axis.bounds = range;
        }
    }

    fn xyz_fit_scene_bounds(&self, traces: &TracesCollection) -> XyzFitSceneBounds {
        if let Some((_, scene)) = &self.scene3d_cache {
            return (scene.bounds, scene.color_bounds);
        }
        let time_window = self.scope_type.is_xy_time().then_some(self.time_window);
        let scene = crate::data::scene3d::build_scene_with_time_window(
            &self.xyz_series,
            traces,
            self.paused,
            time_window,
        );
        (scene.bounds, scene.color_bounds)
    }

    fn momentary_fit_range(lo: f64, hi: f64) -> Option<(f64, f64)> {
        if !lo.is_finite() || !hi.is_finite() {
            return None;
        }
        if hi > lo {
            return Some((lo, hi));
        }
        if lo == hi {
            let pad = if lo.abs() > 1.0 { lo.abs() * 0.05 } else { 0.5 };
            return Some((lo - pad, hi + pad));
        }
        None
    }

    /// Momentarily fit the fixed time axis of an XY-time scope to the full
    /// unfiltered scene history. Unlike spatial XYZ fitting this must also
    /// update `time_window`, because that value — not only the camera bounds —
    /// defines how much time-history data the scene builder keeps.
    pub fn fit_xy_time_axis_once(&mut self, traces: &TracesCollection) {
        let scene = crate::data::scene3d::build_scene_with_time_window(
            &self.xyz_series,
            traces,
            self.paused,
            None,
        );
        let Some((mins, maxs)) = scene.bounds else {
            return;
        };
        let Some(range) = Self::momentary_fit_range(mins[0], maxs[0]) else {
            return;
        };
        self.x_axis.bounds = range;
        self.time_window = (range.1 - range.0).max(1e-9);
    }

    /// Momentarily fit one XYZ spatial axis to the currently visible scene.
    /// Unlike continuous auto-fit this only writes the manual bounds once and
    /// deliberately leaves the axis' `auto_fit` checkbox unchanged.
    pub fn fit_xyz_axis_once(&mut self, traces: &TracesCollection, axis_index: usize) {
        if axis_index >= 3 {
            return;
        }
        let Some((mins, maxs)) = self.xyz_fit_scene_bounds(traces).0 else {
            return;
        };
        let Some(range) = Self::momentary_fit_range(mins[axis_index], maxs[axis_index]) else {
            return;
        };
        match axis_index {
            0 => self.x_axis.bounds = range,
            1 => self.y_axis.bounds = range,
            _ => self.z_axis.bounds = range,
        }
    }

    /// Momentarily fit the scalar color axis once without enabling continuous
    /// color auto-fit.
    pub fn fit_xyz_color_once(&mut self, traces: &TracesCollection) {
        let Some((lo, hi)) = self.xyz_fit_scene_bounds(traces).1 else {
            return;
        };
        if let Some(range) = Self::momentary_fit_range(lo, hi) {
            self.color_axis.bounds = range;
        }
    }

    /// Fit an XYZ scope to the current scene. Spatial fitting is performed by
    /// the XYZ renderer because only it knows the joined axis bindings; this
    /// reset re-enables auto-fit, drops smoothed bounds, and recenters the
    /// orbit camera so the next frame frames the whole scene.
    pub fn fit_xyz_view(&mut self) {
        self.x_axis.auto_fit = true;
        self.y_axis.auto_fit = true;
        self.z_axis.auto_fit = true;
        self.color_axis.auto_fit = true;
        self.xyz_stable_bounds = None;
        self.xyz_stable_color_bounds = None;
        self.camera3d = Default::default();
        if self.scope_type == ScopeType::XYTimeScope {
            self.camera3d.yaw = 0.0;
        }
    }

    pub fn get_drawn_points(
        &self,
        name: &TraceRef,
        traces: &TracesCollection,
    ) -> Option<Vec<[f64; 2]>> {
        if self.scope_type == ScopeType::XYScope {
            traces
                .get_points_ref(name, self.paused)
                .map(|v| v.iter().copied().collect())
        } else {
            // Uncached decimation for non-rendering callers (export, thresholds, etc.)
            // The rendering path uses traces.get_drawn_points_decimated directly.
            traces.get_drawn_points_uncached(name, self.paused, self.x_axis.bounds, 2000)
        }
    }

    pub fn get_all_drawn_points(
        &self,
        traces: &TracesCollection,
    ) -> HashMap<TraceRef, Vec<[f64; 2]>> {
        let mut result = HashMap::new();
        for name in self.trace_order.iter() {
            if let Some(pts) = self.get_drawn_points(name, traces) {
                result.insert(name.clone(), pts);
            }
        }
        result
    }
    /// Names of visible traces feeding this axis (shared by both render paths).
    pub fn generated_axis_trace_names(&self, traces: &TracesCollection, is_x: bool) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let mut push_name = |trace: &TraceRef| {
            if let Some(tr) = traces.get_trace(trace) {
                if tr.look.visible && !names.iter().any(|name| name == &trace.0) {
                    names.push(trace.0.clone());
                }
            }
        };

        match (self.scope_type, is_x) {
            (ScopeType::TimeScope, true) => return vec!["Time".to_string()],
            (ScopeType::TimeScope, false) => {
                for trace in &self.trace_order {
                    push_name(trace);
                }
            }
            (ScopeType::XYScope, true) => {
                for (x, _, _, _) in &self.xy_pairs {
                    if let Some(trace) = x {
                        push_name(trace);
                    }
                }
            }
            (ScopeType::XYScope, false) => {
                for (_, y, _, _) in &self.xy_pairs {
                    if let Some(trace) = y {
                        push_name(trace);
                    }
                }
            }
            (ScopeType::XYZScope | ScopeType::XYTimeScope, true) => {
                if self.scope_type == ScopeType::XYTimeScope {
                    return vec!["Time".to_string()];
                }
                for series in &self.xyz_series {
                    if let crate::data::scene3d::Axis3DSource::Trace(trace) = &series.x {
                        push_name(trace);
                    }
                }
            }
            (ScopeType::XYZScope | ScopeType::XYTimeScope, false) => {
                for series in &self.xyz_series {
                    if let crate::data::scene3d::Axis3DSource::Trace(trace) = &series.y {
                        push_name(trace);
                    }
                }
            }
        }

        if names.is_empty() {
            match (self.scope_type, is_x) {
                (ScopeType::TimeScope, false) => {
                    for trace in &self.trace_order {
                        if !names.iter().any(|name| name == &trace.0) {
                            names.push(trace.0.clone());
                        }
                    }
                }
                (ScopeType::XYScope, true) => {
                    for (x, _, _, _) in &self.xy_pairs {
                        if let Some(trace) = x {
                            if !names.iter().any(|name| name == &trace.0) {
                                names.push(trace.0.clone());
                            }
                        }
                    }
                }
                (ScopeType::XYScope, false) => {
                    for (_, y, _, _) in &self.xy_pairs {
                        if let Some(trace) = y {
                            if !names.iter().any(|name| name == &trace.0) {
                                names.push(trace.0.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        names
    }

    /// Axis label text: explicit name, auto-generated trace names, or
    /// None when `show_label` is off — shared by egui + volcano paths.
    pub fn axis_label_text(&self, traces: &TracesCollection, is_x: bool) -> Option<String> {
        let show_label = if is_x {
            self.x_axis.show_label
        } else {
            self.y_axis.show_label
        };
        if !show_label {
            return None;
        }

        let axis = if is_x { &self.x_axis } else { &self.y_axis };
        if axis.name.is_some() {
            return axis.name.clone();
        }

        let names = self.generated_axis_trace_names(traces, is_x);
        if names.is_empty() {
            if is_x {
                Some(match self.scope_type {
                    ScopeType::TimeScope => "Time".to_string(),
                    ScopeType::XYScope => "X".to_string(),
                    ScopeType::XYZScope => "X".to_string(),
                    ScopeType::XYTimeScope => "Time".to_string(),
                })
            } else {
                Some("Y".to_string())
            }
        } else {
            Some(names.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::scene3d::{Color3DSource, XyzSeriesBinding};

    #[test]
    fn xy_fit_includes_spatial_temporal_composition() {
        let mut traces = TracesCollection::default();
        let fx = traces.get_trace_or_new(&TraceRef::new("f_x"));
        for p in [[0.0, 0.0], [1.0, 2.0], [2.0, 4.0]] {
            fx.live_push(p);
        }
        let g = traces.get_trace_or_new(&TraceRef::new("g"));
        for p in [[10.0, 0.5], [11.0, 1.5]] {
            g.live_push(p);
        }
        traces.axis_dependencies.insert(
            TraceRef::new("f_x"),
            crate::data::math::AxisDependency {
                x: true,
                ..Default::default()
            },
        );

        let mut scope = ScopeData {
            scope_type: ScopeType::XYScope,
            ..Default::default()
        };
        scope.xy_pairs.push((
            Some(TraceRef::new("f_x")),
            Some(TraceRef::new("g")),
            TraceLook::default(),
            Color3DSource::Fixed,
        ));
        scope.fit_x_bounds(&traces, false);
        scope.fit_y_bounds(&traces, false);
        assert_eq!(scope.x_axis.bounds, (1.0, 3.0));
        assert_eq!(scope.y_axis.bounds, (0.5, 1.5));
    }

    #[test]
    fn xy_fit_includes_cross_assigned_spatial_temporal_composition() {
        let mut traces = TracesCollection::default();
        let fx = traces.get_trace_or_new(&TraceRef::new("f_x"));
        for p in [[0.0, 0.0], [1.0, 2.0], [2.0, 4.0]] {
            fx.live_push(p);
        }
        let g = traces.get_trace_or_new(&TraceRef::new("g"));
        for p in [[10.0, 0.5], [11.0, 1.5]] {
            g.live_push(p);
        }
        traces.axis_dependencies.insert(
            TraceRef::new("f_x"),
            crate::data::math::AxisDependency {
                x: true,
                ..Default::default()
            },
        );

        let mut scope = ScopeData {
            scope_type: ScopeType::XYScope,
            ..Default::default()
        };
        // The spatial lookup trace is assigned to Y even though it depends on
        // the global x axis. Spatial-ness is a property of the trace, not of
        // the cell it happens to be assigned to.
        scope.xy_pairs.push((
            Some(TraceRef::new("g")),
            Some(TraceRef::new("f_x")),
            TraceLook::default(),
            Color3DSource::Fixed,
        ));
        scope.fit_x_bounds(&traces, false);
        scope.fit_y_bounds(&traces, false);
        assert_eq!(scope.x_axis.bounds, (0.5, 1.5));
        assert_eq!(scope.y_axis.bounds, (1.0, 3.0));
    }

    #[test]
    fn xyz_momentary_fit_writes_bounds_without_enabling_autofit() {
        let mut traces = TracesCollection::default();
        for (name, scale) in [("x", 1.0), ("y", 2.0), ("z", -1.0), ("c", 10.0)] {
            let tr = traces.get_trace_or_new(&TraceRef::new(name));
            for i in 0..10 {
                let v = i as f64;
                tr.live_push([v, v * scale + if name == "c" { 100.0 } else { 10.0 }]);
            }
        }

        let mut scope = ScopeData {
            scope_type: ScopeType::XYZScope,
            ..Default::default()
        };
        scope.x_axis.auto_fit = false;
        scope.y_axis.auto_fit = false;
        scope.z_axis.auto_fit = false;
        scope.color_axis.auto_fit = false;
        let mut series = XyzSeriesBinding::xyz_traces("x", "y", "z");
        series.color = Color3DSource::Trace(TraceRef::new("c"));
        scope.xyz_series.push(series);

        scope.fit_xyz_axis_once(&traces, 1);
        scope.fit_xyz_axis_once(&traces, 2);
        scope.fit_xyz_color_once(&traces);

        assert!(!scope.y_axis.auto_fit);
        assert!(!scope.z_axis.auto_fit);
        assert!(!scope.color_axis.auto_fit);
        assert_eq!(scope.y_axis.bounds, (10.0, 28.0));
        assert_eq!(scope.z_axis.bounds, (1.0, 10.0));
        assert_eq!(scope.color_axis.bounds, (100.0, 190.0));
    }

    #[test]
    fn xy_time_momentary_fit_expands_time_window_to_full_history() {
        let mut traces = TracesCollection::default();
        let tr = traces.get_trace_or_new(&TraceRef::new("value"));
        for i in 0..10 {
            tr.live_push([i as f64, i as f64 * 2.0]);
        }

        let mut scope = ScopeData {
            scope_type: ScopeType::XYTimeScope,
            time_window: 1.0,
            ..Default::default()
        };
        scope.xyz_series.push(XyzSeriesBinding {
            x: crate::data::scene3d::Axis3DSource::Time,
            y: crate::data::scene3d::Axis3DSource::Trace(TraceRef::new("value")),
            z: crate::data::scene3d::Axis3DSource::Constant(0.0),
            ..Default::default()
        });

        scope.fit_xy_time_axis_once(&traces);
        assert_eq!(scope.x_axis.bounds, (0.0, 9.0));
        assert_eq!(scope.time_window, 9.0);
    }

    #[test]
    fn xy_time_scope_enforces_fixed_time_x_axis() {
        let mut scope = ScopeData {
            scope_type: ScopeType::XYTimeScope,
            ..Default::default()
        };
        scope
            .xyz_series
            .push(XyzSeriesBinding::xyz_traces("x", "y", "z"));
        scope.xyz_series.push(XyzSeriesBinding::default());

        scope.enforce_xy_time_axis();
        scope.x_axis.show_label = true;

        assert!(matches!(scope.x_axis.axis_type, AxisType::Time(_)));
        assert!(scope
            .xyz_series
            .iter()
            .all(|series| matches!(series.x, crate::data::scene3d::Axis3DSource::Time)));
        let traces = TracesCollection::default();
        assert_eq!(
            scope.axis_label_text(&traces, true).as_deref(),
            Some("Time")
        );

        scope.scope_type = ScopeType::XYZScope;
        scope.clear_fixed_xy_time_row_axes();
        assert!(scope
            .xyz_series
            .iter()
            .all(|series| matches!(series.x, crate::data::scene3d::Axis3DSource::None)));
    }
}
