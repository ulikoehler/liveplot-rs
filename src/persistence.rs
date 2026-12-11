//! State persistence: save and load application state to/from JSON files.
//!
//! This module provides serializable mirror types for UI state that cannot directly
//! derive serde traits (e.g., egui types like Color32, LineStyle).

use std::path::Path;

use serde::{Deserialize, Serialize};

#[cfg(feature = "fft")]
use crate::data::fft::FFTWindow;
use crate::data::math::MathTrace;
use crate::data::measurement::Measurement;
use crate::data::scene3d::{
    Axis3DSource, Camera3DState, Color3DSource, ColorAxisSettings, ColorMap3D, Surface3DDef,
    SurfaceGeometry3D, SurfaceTimeMode3D, XyzRowMode, XyzSeriesBinding,
};
use crate::data::scope::{AxisSettings, ScopeData, ScopeType};
use crate::data::thresholds::{ThresholdDef, ThresholdKind};
use crate::data::trace_look::{RenderMode, TraceLook};
use crate::data::traces::TraceRef;
use crate::data::triggers::{Trigger, TriggerSlope};
use crate::data::vector::VectorShape;
use crate::panels::color_scheme_ui::NamedCustomScheme;

fn default_axis_value_decimals() -> usize {
    4
}

fn default_axis_scientific_min_exp() -> i32 {
    -4
}

fn default_axis_scientific_max_exp() -> i32 {
    6
}

// ---------- Serializable mirror types ----------

/// Serializable version of AxisSettings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AxisSettingsSerde {
    pub unit: Option<String>,
    /// "time" or "value"
    pub axis_type: String,
    /// Time format string (optional). Examples: "%H:%M:%S" or "%Y-%m-%d %H:%M:%S"
    pub time_format: Option<String>,
    pub log_scale: bool,
    pub name: Option<String>,
    pub bounds: [f64; 2],
    pub auto_fit: bool,
    #[serde(default)]
    pub keep_max_fit: bool,
    #[serde(default = "default_axis_value_decimals")]
    pub value_decimals: usize,
    #[serde(default = "default_axis_scientific_min_exp")]
    pub scientific_min_exp: i32,
    #[serde(default = "default_axis_scientific_max_exp")]
    pub scientific_max_exp: i32,
    #[serde(default)]
    pub always_scientific: bool,
    #[serde(default)]
    pub show_label: bool,
}

impl From<&AxisSettings> for AxisSettingsSerde {
    fn from(a: &AxisSettings) -> Self {
        use crate::data::scope::{AxisType, TimeFormat};
        let (
            axis_type,
            time_format,
            unit,
            scientific_min_exp,
            scientific_max_exp,
            always_scientific,
        ) = match &a.axis_type {
            AxisType::Value(vf) => (
                "value".to_string(),
                None,
                vf.unit.clone(),
                vf.scientific_min_exp,
                vf.scientific_max_exp,
                vf.always_scientific,
            ),
            AxisType::Time(fmt) => (
                "time".to_string(),
                Some(match fmt {
                    TimeFormat::Iso8601WithDate => "%Y-%m-%d %H:%M:%S".to_string(),
                    TimeFormat::Iso8601Time => "%H:%M:%S".to_string(),
                    TimeFormat::MinuteSecondMillis => "%M:%S".to_string(),
                    TimeFormat::SecondMillis => "%S".to_string(),
                    TimeFormat::MillisOnly => "%f".to_string(),
                }),
                None,
                default_axis_scientific_min_exp(),
                default_axis_scientific_max_exp(),
                false,
            ),
        };
        Self {
            unit,
            axis_type,
            time_format,
            log_scale: a.log_scale,
            name: a.name.clone(),
            bounds: [a.bounds.0, a.bounds.1],
            auto_fit: a.auto_fit,
            keep_max_fit: a.keep_max_fit,
            value_decimals: a.value_decimals,
            scientific_min_exp,
            scientific_max_exp,
            always_scientific,
            show_label: a.show_label,
        }
    }
}

impl AxisSettingsSerde {
    /// Apply stored settings to an AxisSettings instance.
    pub fn apply_to(self, a: &mut AxisSettings) {
        use crate::data::scope::{AxisType, TimeFormat, ValueFormat};
        a.log_scale = self.log_scale;
        a.name = self.name;
        a.bounds = (self.bounds[0], self.bounds[1]);
        a.auto_fit = self.auto_fit;
        a.keep_max_fit = self.keep_max_fit;
        match self.axis_type.as_str() {
            "time" => {
                let fmt = if let Some(tf) = &self.time_format {
                    if tf == "%M:%S%.3f" {
                        TimeFormat::MinuteSecondMillis
                    } else if tf == "%S%.3f" {
                        TimeFormat::SecondMillis
                    } else if tf == "%f" {
                        TimeFormat::MillisOnly
                    } else if tf.contains("%Y") {
                        TimeFormat::Iso8601WithDate
                    } else {
                        TimeFormat::Iso8601Time
                    }
                } else {
                    TimeFormat::default()
                };
                a.axis_type = AxisType::Time(fmt);
            }
            _ => {
                a.axis_type = AxisType::Value(ValueFormat {
                    scientific_min_exp: self.scientific_min_exp,
                    scientific_max_exp: self.scientific_max_exp,
                    always_scientific: self.always_scientific,
                    unit: self.unit.clone(),
                });
            }
        }
        a.value_decimals = self.value_decimals;
        a.show_label = self.show_label;
    }
}

/// Serializable version of egui_plot::LineStyle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SerLineStyle {
    Solid,
    Dashed { length: f32 },
    Dotted { spacing: f32 },
}

/// Serializable version of egui_plot::MarkerShape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SerMarkerShape {
    Circle,
    Square,
    Diamond,
    Cross,
    Plus,
    Asterisk,
    Up,
    Down,
    Left,
    Right,
}

impl From<egui_plot::MarkerShape> for SerMarkerShape {
    fn from(m: egui_plot::MarkerShape) -> Self {
        use egui_plot::MarkerShape;
        match m {
            MarkerShape::Circle => SerMarkerShape::Circle,
            MarkerShape::Square => SerMarkerShape::Square,
            MarkerShape::Diamond => SerMarkerShape::Diamond,
            MarkerShape::Cross => SerMarkerShape::Cross,
            MarkerShape::Plus => SerMarkerShape::Plus,
            MarkerShape::Asterisk => SerMarkerShape::Asterisk,
            MarkerShape::Up => SerMarkerShape::Up,
            MarkerShape::Down => SerMarkerShape::Down,
            MarkerShape::Left => SerMarkerShape::Left,
            MarkerShape::Right => SerMarkerShape::Right,
        }
    }
}

impl From<SerMarkerShape> for egui_plot::MarkerShape {
    fn from(m: SerMarkerShape) -> Self {
        use egui_plot::MarkerShape;
        match m {
            SerMarkerShape::Circle => MarkerShape::Circle,
            SerMarkerShape::Square => MarkerShape::Square,
            SerMarkerShape::Diamond => MarkerShape::Diamond,
            SerMarkerShape::Cross => MarkerShape::Cross,
            SerMarkerShape::Plus => MarkerShape::Plus,
            SerMarkerShape::Asterisk => MarkerShape::Asterisk,
            SerMarkerShape::Up => MarkerShape::Up,
            SerMarkerShape::Down => MarkerShape::Down,
            SerMarkerShape::Left => MarkerShape::Left,
            SerMarkerShape::Right => MarkerShape::Right,
        }
    }
}

/// Serializable version of RenderMode.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum SerRenderMode {
    Line,
    #[serde(rename = "min_max_envelope")]
    MinMaxEnvelopeLegacy,
    Downsampled,
    #[serde(rename = "min_max_envelope_v2")]
    #[default]
    MinMaxEnvelope,
    DensitySplatting,
}

impl From<RenderMode> for SerRenderMode {
    fn from(m: RenderMode) -> Self {
        match m {
            RenderMode::Line => SerRenderMode::Line,
            RenderMode::Downsampled => SerRenderMode::Downsampled,
            RenderMode::MinMaxEnvelope => SerRenderMode::MinMaxEnvelope,
            RenderMode::DensitySplatting => SerRenderMode::DensitySplatting,
        }
    }
}

impl From<SerRenderMode> for RenderMode {
    fn from(m: SerRenderMode) -> Self {
        match m {
            SerRenderMode::Line => RenderMode::Line,
            SerRenderMode::MinMaxEnvelopeLegacy => RenderMode::MinMaxEnvelope,
            SerRenderMode::Downsampled => RenderMode::Downsampled,
            SerRenderMode::MinMaxEnvelope => RenderMode::MinMaxEnvelope,
            SerRenderMode::DensitySplatting => RenderMode::DensitySplatting,
        }
    }
}

/// Serializable version of TraceLook.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceLookSerde {
    pub color_rgba: [u8; 4],
    pub visible: bool,
    pub width: f32,
    pub show_points: bool,
    pub highlight_newest_point: bool,
    pub style: SerLineStyle,
    pub point_size: f32,
    pub marker: SerMarkerShape,
    #[serde(default)]
    pub render_mode: SerRenderMode,
    #[serde(default = "default_brightness_gain")]
    pub brightness_gain: f32,
}

fn default_brightness_gain() -> f32 {
    1.0
}

impl From<&TraceLook> for TraceLookSerde {
    fn from(l: &TraceLook) -> Self {
        use egui_plot::LineStyle;
        let style = match l.style {
            LineStyle::Solid => SerLineStyle::Solid,
            LineStyle::Dashed { length } => SerLineStyle::Dashed { length },
            LineStyle::Dotted { spacing } => SerLineStyle::Dotted { spacing },
        };
        let marker = l.marker.into();
        Self {
            color_rgba: [l.color.r(), l.color.g(), l.color.b(), l.color.a()],
            visible: l.visible,
            width: l.width,
            show_points: l.show_points,
            highlight_newest_point: l.highlight_newest_point,
            style,
            point_size: l.point_size,
            marker,
            render_mode: l.render_mode.into(),
            brightness_gain: l.brightness_gain,
        }
    }
}

impl TraceLookSerde {
    /// Convert back to a TraceLook.
    pub fn into_look(self) -> TraceLook {
        use egui::Color32;
        use egui_plot::LineStyle;
        let style = match self.style {
            SerLineStyle::Solid => LineStyle::Solid,
            SerLineStyle::Dashed { length } => LineStyle::Dashed { length },
            SerLineStyle::Dotted { spacing } => LineStyle::Dotted { spacing },
        };
        let marker = self.marker.into();
        TraceLook {
            color: Color32::from_rgba_unmultiplied(
                self.color_rgba[0],
                self.color_rgba[1],
                self.color_rgba[2],
                self.color_rgba[3],
            ),
            visible: self.visible,
            width: self.width,
            show_points: self.show_points,
            highlight_newest_point: self.highlight_newest_point,
            style,
            point_size: self.point_size,
            marker,
            render_mode: self.render_mode.into(),
            brightness_gain: self.brightness_gain,
        }
    }
}

/// Serializable trace style entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceStyleSerde {
    pub name: String,
    pub look: TraceLookSerde,
    pub offset: f64,
    /// Optional display alias shown in legends/lists; `None` (or absent in
    /// older saves) keeps the canonical `name`.
    #[serde(default)]
    pub display_name: Option<String>,
}

/// Serializable trigger slope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SerTriggerSlope {
    Rising,
    Falling,
    Any,
}

impl From<TriggerSlope> for SerTriggerSlope {
    fn from(s: TriggerSlope) -> Self {
        match s {
            TriggerSlope::Rising => SerTriggerSlope::Rising,
            TriggerSlope::Falling => SerTriggerSlope::Falling,
            TriggerSlope::Any => SerTriggerSlope::Any,
        }
    }
}

impl From<SerTriggerSlope> for TriggerSlope {
    fn from(s: SerTriggerSlope) -> Self {
        match s {
            SerTriggerSlope::Rising => TriggerSlope::Rising,
            SerTriggerSlope::Falling => TriggerSlope::Falling,
            SerTriggerSlope::Any => TriggerSlope::Any,
        }
    }
}

/// Serializable trigger definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerSerde {
    pub name: String,
    pub target: String,
    pub enabled: bool,
    pub level: f64,
    pub slope: SerTriggerSlope,
    pub single_shot: bool,
    pub trigger_position: f64,
    pub look: TraceLookSerde,
    /// Holdoff time in seconds.
    #[serde(default)]
    pub holdoff_secs: f64,
}

impl TriggerSerde {
    /// Create from a Trigger.
    pub fn from_trigger(t: &Trigger) -> Self {
        Self {
            name: t.name.clone(),
            target: t.target.0.clone(),
            enabled: t.enabled,
            level: t.level,
            slope: SerTriggerSlope::from(t.slope),
            single_shot: t.single_shot,
            trigger_position: t.trigger_position,
            look: TraceLookSerde::from(&t.look),
            holdoff_secs: t.holdoff_secs,
        }
    }

    /// Convert back to a Trigger.
    pub fn into_trigger(self) -> Trigger {
        let mut t = Trigger::default();
        t.name = self.name;
        t.target = TraceRef(self.target);
        t.enabled = self.enabled;
        t.level = self.level;
        t.slope = TriggerSlope::from(self.slope);
        t.single_shot = self.single_shot;
        t.trigger_position = self.trigger_position;
        t.look = self.look.into_look();
        t.holdoff_secs = self.holdoff_secs;
        t
    }
}

/// Serializable threshold definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThresholdSerde {
    pub name: String,
    pub target: String,
    pub kind: ThresholdKind,
    pub min_duration_s: f64,
    pub max_events: usize,
    pub look: TraceLookSerde,
    pub start_look: TraceLookSerde,
    pub stop_look: TraceLookSerde,
}

impl ThresholdSerde {
    /// Create from a ThresholdDef.
    pub fn from_threshold(d: &ThresholdDef) -> Self {
        Self {
            name: d.name.clone(),
            target: d.target.0.clone(),
            kind: d.kind.clone(),
            min_duration_s: d.min_duration_s,
            max_events: d.max_events,
            look: TraceLookSerde::from(&d.look),
            start_look: TraceLookSerde::from(&d.start_look),
            stop_look: TraceLookSerde::from(&d.stop_look),
        }
    }

    /// Convert back to a ThresholdDef.
    pub fn into_threshold(self) -> ThresholdDef {
        ThresholdDef {
            name: self.name,
            target: TraceRef(self.target),
            kind: self.kind,
            min_duration_s: self.min_duration_s,
            max_events: self.max_events,
            look: self.look.into_look(),
            start_look: self.start_look.into_look(),
            stop_look: self.stop_look.into_look(),
            ..Default::default()
        }
    }
}

// ---------- 3D scope serializable mirror types ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Axis3DSourceSerde {
    None,
    Trace { trace: String },
    Time,
    Index,
    Constant { value: f64 },
}

impl From<&Axis3DSource> for Axis3DSourceSerde {
    fn from(src: &Axis3DSource) -> Self {
        match src {
            Axis3DSource::None => Self::None,
            Axis3DSource::Trace(t) => Self::Trace { trace: t.0.clone() },
            Axis3DSource::Time => Self::Time,
            Axis3DSource::Index => Self::Index,
            Axis3DSource::Constant(v) => Self::Constant { value: *v },
        }
    }
}

impl From<Axis3DSourceSerde> for Axis3DSource {
    fn from(src: Axis3DSourceSerde) -> Self {
        match src {
            Axis3DSourceSerde::None => Self::None,
            Axis3DSourceSerde::Trace { trace } => Self::Trace(TraceRef(trace)),
            Axis3DSourceSerde::Time => Self::Time,
            Axis3DSourceSerde::Index => Self::Index,
            Axis3DSourceSerde::Constant { value } => Self::Constant(value),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Color3DSourceSerde {
    Fixed,
    Z,
    Time,
    Trace { trace: String },
    Constant { value: f64 },
    Expression { expression: String },
}

impl From<&Color3DSource> for Color3DSourceSerde {
    fn from(src: &Color3DSource) -> Self {
        match src {
            Color3DSource::Fixed => Self::Fixed,
            Color3DSource::Z => Self::Z,
            Color3DSource::Time => Self::Time,
            Color3DSource::Trace(t) => Self::Trace { trace: t.0.clone() },
            Color3DSource::Constant(v) => Self::Constant { value: *v },
            Color3DSource::Expression(expr) => Self::Expression {
                expression: expr.clone(),
            },
        }
    }
}

impl From<Color3DSourceSerde> for Color3DSource {
    fn from(src: Color3DSourceSerde) -> Self {
        match src {
            Color3DSourceSerde::Fixed => Self::Fixed,
            Color3DSourceSerde::Z => Self::Z,
            Color3DSourceSerde::Time => Self::Time,
            Color3DSourceSerde::Trace { trace } => Self::Trace(TraceRef(trace)),
            Color3DSourceSerde::Constant { value } => Self::Constant(value),
            Color3DSourceSerde::Expression { expression } => Self::Expression(expression),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum XyzRowModeSerde {
    #[default]
    Auto,
    Line,
    Surface,
}

impl From<XyzRowMode> for XyzRowModeSerde {
    fn from(mode: XyzRowMode) -> Self {
        match mode {
            XyzRowMode::Auto => Self::Auto,
            XyzRowMode::Line => Self::Line,
            XyzRowMode::Surface => Self::Surface,
        }
    }
}

impl From<XyzRowModeSerde> for XyzRowMode {
    fn from(mode: XyzRowModeSerde) -> Self {
        match mode {
            XyzRowModeSerde::Auto => Self::Auto,
            XyzRowModeSerde::Line => Self::Line,
            XyzRowModeSerde::Surface => Self::Surface,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XyzSeriesSerde {
    pub x: Axis3DSourceSerde,
    pub y: Axis3DSourceSerde,
    pub z: Axis3DSourceSerde,
    pub color: Color3DSourceSerde,
    pub look: TraceLookSerde,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_xyz_max_render_points")]
    pub max_render_points: usize,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub mode: XyzRowModeSerde,
}

fn default_xyz_max_render_points() -> usize {
    2_000
}
fn default_true() -> bool {
    true
}

impl From<&XyzSeriesBinding> for XyzSeriesSerde {
    fn from(series: &XyzSeriesBinding) -> Self {
        Self {
            x: Axis3DSourceSerde::from(&series.x),
            y: Axis3DSourceSerde::from(&series.y),
            z: Axis3DSourceSerde::from(&series.z),
            color: Color3DSourceSerde::from(&series.color),
            look: TraceLookSerde::from(&series.look),
            label: series.label.clone(),
            max_render_points: series.max_render_points,
            visible: series.visible,
            mode: XyzRowModeSerde::from(series.mode),
        }
    }
}

impl From<XyzSeriesSerde> for XyzSeriesBinding {
    fn from(series: XyzSeriesSerde) -> Self {
        Self {
            x: Axis3DSource::from(series.x),
            y: Axis3DSource::from(series.y),
            z: Axis3DSource::from(series.z),
            color: Color3DSource::from(series.color),
            look: series.look.into_look(),
            label: series.label,
            max_render_points: series.max_render_points,
            visible: series.visible,
            mode: XyzRowMode::from(series.mode),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceTimeMode3DSerde {
    Static,
    Rolling,
    Snapshots,
}

impl From<SurfaceTimeMode3D> for SurfaceTimeMode3DSerde {
    fn from(mode: SurfaceTimeMode3D) -> Self {
        match mode {
            SurfaceTimeMode3D::Static => Self::Static,
            SurfaceTimeMode3D::Rolling => Self::Rolling,
            SurfaceTimeMode3D::Snapshots => Self::Snapshots,
        }
    }
}

impl From<SurfaceTimeMode3DSerde> for SurfaceTimeMode3D {
    fn from(mode: SurfaceTimeMode3DSerde) -> Self {
        match mode {
            SurfaceTimeMode3DSerde::Static => Self::Static,
            SurfaceTimeMode3DSerde::Rolling => Self::Rolling,
            SurfaceTimeMode3DSerde::Snapshots => Self::Snapshots,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceGeometry3DSerde {
    Mesh,
    RowLines,
}

impl From<SurfaceGeometry3D> for SurfaceGeometry3DSerde {
    fn from(geometry: SurfaceGeometry3D) -> Self {
        match geometry {
            SurfaceGeometry3D::Mesh => Self::Mesh,
            SurfaceGeometry3D::RowLines => Self::RowLines,
        }
    }
}

impl From<SurfaceGeometry3DSerde> for SurfaceGeometry3D {
    fn from(geometry: SurfaceGeometry3DSerde) -> Self {
        match geometry {
            SurfaceGeometry3DSerde::Mesh => Self::Mesh,
            SurfaceGeometry3DSerde::RowLines => Self::RowLines,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Surface3DDefSerde {
    pub name: String,
    pub x_expr: String,
    pub y_expr: String,
    pub z_expr: String,
    #[serde(default)]
    pub color_expr: String,
    #[serde(default = "default_surface_resolution")]
    pub rows: usize,
    #[serde(default = "default_surface_resolution")]
    pub cols: usize,
    #[serde(default = "default_uv_range")]
    pub u_range: [f64; 2],
    #[serde(default = "default_uv_range")]
    pub v_range: [f64; 2],
    #[serde(default)]
    pub time_mode: Option<SurfaceTimeMode3DSerde>,
    #[serde(default)]
    pub geometry: Option<SurfaceGeometry3DSerde>,
    #[serde(default = "default_surface_time_window")]
    pub time_window: f64,
    #[serde(default = "default_true")]
    pub visible: bool,
}

fn default_surface_resolution() -> usize {
    65
}
fn default_uv_range() -> [f64; 2] {
    [-1.0, 1.0]
}
fn default_surface_time_window() -> f64 {
    10.0
}

impl From<&Surface3DDef> for Surface3DDefSerde {
    fn from(surface: &Surface3DDef) -> Self {
        Self {
            name: surface.name.clone(),
            x_expr: surface.x_expr.clone(),
            y_expr: surface.y_expr.clone(),
            z_expr: surface.z_expr.clone(),
            color_expr: surface.color_expr.clone(),
            rows: surface.rows,
            cols: surface.cols,
            u_range: [surface.u_range.0, surface.u_range.1],
            v_range: [surface.v_range.0, surface.v_range.1],
            time_mode: Some(SurfaceTimeMode3DSerde::from(surface.time_mode)),
            geometry: Some(SurfaceGeometry3DSerde::from(surface.geometry)),
            time_window: surface.time_window,
            visible: surface.visible,
        }
    }
}

impl From<Surface3DDefSerde> for Surface3DDef {
    fn from(surface: Surface3DDefSerde) -> Self {
        Self {
            name: surface.name,
            x_expr: surface.x_expr,
            y_expr: surface.y_expr,
            z_expr: surface.z_expr,
            color_expr: surface.color_expr,
            rows: surface.rows,
            cols: surface.cols,
            u_range: (surface.u_range[0], surface.u_range[1]),
            v_range: (surface.v_range[0], surface.v_range[1]),
            time_mode: surface
                .time_mode
                .map(SurfaceTimeMode3D::from)
                .unwrap_or_default(),
            geometry: surface
                .geometry
                .map(SurfaceGeometry3D::from)
                .unwrap_or_default(),
            time_window: surface.time_window,
            visible: surface.visible,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMap3DSerde {
    Viridis,
    Turbo,
    Grayscale,
}

impl From<ColorMap3D> for ColorMap3DSerde {
    fn from(map: ColorMap3D) -> Self {
        match map {
            ColorMap3D::Viridis => Self::Viridis,
            ColorMap3D::Turbo => Self::Turbo,
            ColorMap3D::Grayscale => Self::Grayscale,
        }
    }
}

impl From<ColorMap3DSerde> for ColorMap3D {
    fn from(map: ColorMap3DSerde) -> Self {
        match map {
            ColorMap3DSerde::Viridis => Self::Viridis,
            ColorMap3DSerde::Turbo => Self::Turbo,
            ColorMap3DSerde::Grayscale => Self::Grayscale,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorAxisSettingsSerde {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_fit: bool,
    #[serde(default = "default_color_bounds")]
    pub bounds: [f64; 2],
    #[serde(default)]
    pub log_scale: bool,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub colormap: Option<ColorMap3DSerde>,
}

fn default_color_bounds() -> [f64; 2] {
    [0.0, 1.0]
}

impl From<&ColorAxisSettings> for ColorAxisSettingsSerde {
    fn from(axis: &ColorAxisSettings) -> Self {
        Self {
            enabled: axis.enabled,
            auto_fit: axis.auto_fit,
            bounds: [axis.bounds.0, axis.bounds.1],
            log_scale: axis.log_scale,
            name: axis.name.clone(),
            colormap: Some(ColorMap3DSerde::from(axis.colormap)),
        }
    }
}

impl From<ColorAxisSettingsSerde> for ColorAxisSettings {
    fn from(axis: ColorAxisSettingsSerde) -> Self {
        Self {
            enabled: axis.enabled,
            auto_fit: axis.auto_fit,
            bounds: (axis.bounds[0], axis.bounds[1]),
            log_scale: axis.log_scale,
            name: axis.name,
            colormap: axis.colormap.map(ColorMap3D::from).unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Camera3DStateSerde {
    #[serde(default = "default_camera_yaw")]
    pub yaw: f32,
    #[serde(default = "default_camera_pitch")]
    pub pitch: f32,
    #[serde(default = "default_one_f32")]
    pub zoom: f32,
    #[serde(default)]
    pub center: Option<[f64; 3]>,
}

fn default_camera_yaw() -> f32 {
    -0.75
}
fn default_camera_pitch() -> f32 {
    0.55
}
fn default_one_f32() -> f32 {
    1.0
}

impl From<&Camera3DState> for Camera3DStateSerde {
    fn from(camera: &Camera3DState) -> Self {
        Self {
            yaw: camera.yaw,
            pitch: camera.pitch,
            zoom: camera.zoom,
            center: camera.center,
        }
    }
}

impl From<Camera3DStateSerde> for Camera3DState {
    fn from(camera: Camera3DStateSerde) -> Self {
        Self {
            yaw: camera.yaw,
            pitch: camera.pitch,
            zoom: camera.zoom,
            center: camera.center,
        }
    }
}

/// Serializable XY pair entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct XYPairSerde {
    pub x: Option<String>,
    pub y: Option<String>,
    pub look: TraceLookSerde,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScopeLayoutDirectionSerde {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScopeLayoutNodeSerde {
    Pane {
        scope_id: usize,
    },
    Tabs {
        #[serde(default)]
        active_scope_id: Option<usize>,
        children: Vec<ScopeLayoutNodeSerde>,
    },
    Linear {
        direction: ScopeLayoutDirectionSerde,
        children: Vec<ScopeLayoutNodeSerde>,
    },
}

/// Serializable scope state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeStateSerde {
    pub x_axis: AxisSettingsSerde,
    pub y_axis: AxisSettingsSerde,
    /// Z/color-axis and content state for XYZ scopes. Optional for backward
    /// compatibility with saves that predate 3D scopes.
    #[serde(default)]
    pub z_axis: Option<AxisSettingsSerde>,
    #[serde(default)]
    pub color_axis: Option<ColorAxisSettingsSerde>,
    #[serde(default)]
    pub xyz_series: Vec<XyzSeriesSerde>,
    #[serde(default)]
    pub surfaces3d: Vec<Surface3DDefSerde>,
    #[serde(default = "default_true")]
    pub surface_resolution_auto: bool,
    #[serde(default = "default_surface_resolution")]
    pub surface_resolution: usize,
    #[serde(default)]
    pub camera3d: Option<Camera3DStateSerde>,
    pub time_window: f64,
    pub scope_is_xy: bool,
    /// "time", "xy", or "xyz". When absent, `scope_is_xy` decides (legacy saves).
    #[serde(default)]
    pub scope_type: Option<String>,
    pub show_legend: bool,
    pub show_info_in_legend: bool,
    /// Position of the legend within the plot area.
    #[serde(default)]
    pub legend_position: crate::data::scope::LegendPosition,
    /// Scope id (for multi-scope layouts).
    #[serde(default)]
    pub id: Option<usize>,
    /// Scope display name.
    #[serde(default)]
    pub name: Option<String>,
    /// Ordered list of trace names assigned to this scope (time-scope mode).
    #[serde(default)]
    pub trace_order: Vec<String>,
    /// XY pair assignments (xy-scope mode).
    #[serde(default)]
    pub xy_pairs: Vec<XYPairSerde>,
    /// Whether clicks should pause/resume the scope. Defaults to `false` when
    /// absent so the behaviour is opt-in on new installs.
    #[serde(default)]
    pub pause_on_click: bool,
    /// Whether this scope shows its controls in the toolbar.
    #[serde(default)]
    pub controls_in_toolbar: bool,
    /// Scroll-wheel zoom mode for this scope.
    #[serde(default)]
    pub zoom_mode: crate::panels::scope_ui::ZoomMode,
    /// XY scopes only: emit a `x-<scope>` view-bounds trace each frame.
    #[serde(default)]
    pub view_x_trace: bool,
    /// XY scopes only: emit a `y-<scope>` view-bounds trace each frame.
    #[serde(default)]
    pub view_y_trace: bool,
    /// XYZ scopes only: emit a `z-<scope>` view-bounds trace each frame.
    #[serde(default)]
    pub view_z_trace: bool,
    /// Emit a `t-<scope>` data-time-window trace each frame.
    #[serde(default)]
    pub view_time_trace: bool,
}

impl From<&ScopeData> for ScopeStateSerde {
    fn from(s: &ScopeData) -> Self {
        Self {
            x_axis: AxisSettingsSerde::from(&s.x_axis),
            y_axis: AxisSettingsSerde::from(&s.y_axis),
            z_axis: Some(AxisSettingsSerde::from(&s.z_axis)),
            color_axis: Some(ColorAxisSettingsSerde::from(&s.color_axis)),
            xyz_series: s.xyz_series.iter().map(XyzSeriesSerde::from).collect(),
            surfaces3d: s.surfaces3d.iter().map(Surface3DDefSerde::from).collect(),
            surface_resolution_auto: s.surface_resolution_auto,
            surface_resolution: s.surface_resolution,
            camera3d: Some(Camera3DStateSerde::from(&s.camera3d)),
            time_window: s.time_window,
            scope_is_xy: matches!(s.scope_type, ScopeType::XYScope),
            scope_type: Some(match s.scope_type {
                ScopeType::TimeScope => "time".to_string(),
                ScopeType::XYScope => "xy".to_string(),
                ScopeType::XYZScope => "xyz".to_string(),
            }),
            show_legend: s.show_legend,
            show_info_in_legend: s.show_info_in_legend,
            legend_position: s.legend_position,
            id: Some(s.id),
            name: Some(s.name.clone()),
            trace_order: s.trace_order.iter().map(|t| t.0.clone()).collect(),
            xy_pairs: s
                .xy_pairs
                .iter()
                .map(|(x, y, look)| XYPairSerde {
                    x: x.as_ref().map(|t| t.0.clone()),
                    y: y.as_ref().map(|t| t.0.clone()),
                    look: TraceLookSerde::from(look),
                })
                .collect(),
            pause_on_click: s.pause_on_click,
            controls_in_toolbar: false,
            zoom_mode: crate::panels::scope_ui::ZoomMode::default(),
            view_x_trace: s.view_x_trace,
            view_y_trace: s.view_y_trace,
            view_z_trace: s.view_z_trace,
            view_time_trace: s.view_time_trace,
        }
    }
}

impl From<&crate::panels::scope_ui::ScopePanel> for ScopeStateSerde {
    fn from(panel: &crate::panels::scope_ui::ScopePanel) -> Self {
        let mut state = Self::from(panel.get_data());
        state.controls_in_toolbar = panel.controls_in_toolbar();
        state.zoom_mode = panel.zoom_mode();
        state
    }
}

impl ScopeStateSerde {
    /// Apply stored settings to a ScopeData instance.
    pub fn apply_to(self, scope: &mut ScopeData) {
        self.x_axis.apply_to(&mut scope.x_axis);
        self.y_axis.apply_to(&mut scope.y_axis);
        if let Some(z_axis) = self.z_axis {
            z_axis.apply_to(&mut scope.z_axis);
        }
        if let Some(color_axis) = self.color_axis {
            scope.color_axis = ColorAxisSettings::from(color_axis);
        }
        scope.xyz_series = self
            .xyz_series
            .into_iter()
            .map(XyzSeriesBinding::from)
            .collect();
        scope.surfaces3d = self
            .surfaces3d
            .into_iter()
            .map(Surface3DDef::from)
            .collect();
        scope.surface_resolution_auto = self.surface_resolution_auto;
        scope.surface_resolution = self.surface_resolution.clamp(2, 512);
        if let Some(camera) = self.camera3d {
            scope.camera3d = Camera3DState::from(camera);
        }
        scope.scene3d_cache = None;
        scope.time_window = self.time_window;
        scope.scope_type = match self.scope_type.as_deref() {
            Some("xyz") => ScopeType::XYZScope,
            Some("xy") => ScopeType::XYScope,
            Some("time") => ScopeType::TimeScope,
            _ if self.scope_is_xy => ScopeType::XYScope,
            _ => ScopeType::TimeScope,
        };
        scope.show_legend = self.show_legend;
        scope.show_info_in_legend = self.show_info_in_legend;
        scope.legend_position = self.legend_position;
        if let Some(name) = self.name {
            scope.name = name;
        }
        if !self.trace_order.is_empty() {
            scope.trace_order = self.trace_order.into_iter().map(TraceRef).collect();
        }
        if !self.xy_pairs.is_empty() {
            scope.xy_pairs = self
                .xy_pairs
                .into_iter()
                .map(|p| (p.x.map(TraceRef), p.y.map(TraceRef), p.look.into_look()))
                .collect();
        }
        scope.pause_on_click = self.pause_on_click;
        scope.view_x_trace = self.view_x_trace;
        scope.view_y_trace = self.view_y_trace;
        scope.view_z_trace = self.view_z_trace;
        scope.view_time_trace = self.view_time_trace;
    }

    /// Apply stored settings to a full scope panel, including UI-only state.
    pub fn apply_to_panel(self, panel: &mut crate::panels::scope_ui::ScopePanel) {
        let controls_in_toolbar = self.controls_in_toolbar;
        let zoom_mode = self.zoom_mode;
        self.apply_to(panel.get_data_mut());
        panel.set_controls_in_toolbar(controls_in_toolbar);
        panel.set_zoom_mode(zoom_mode);
    }
}

#[cfg(feature = "fft")]
fn default_zero_pad_factor() -> usize {
    1
}

#[cfg(feature = "fft")]
fn default_recompute_interval_ms() -> u64 {
    100
}

#[cfg(feature = "fft")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FftPanelStateSerde {
    pub fft_size: usize,
    pub fft_window: String,
    pub fft_db: bool,
    #[serde(default = "default_zero_pad_factor")]
    pub zero_pad_factor: usize,
    #[serde(default = "default_recompute_interval_ms")]
    pub recompute_interval_ms: u64,
    pub scope: ScopeStateSerde,
}

#[cfg(feature = "fft")]
impl FftPanelStateSerde {
    pub fn from_panel(panel: &crate::panels::fft_ui::FftPanel) -> Self {
        Self {
            fft_size: panel.fft_data.fft_size,
            fft_window: panel.fft_data.fft_window.label().to_string(),
            fft_db: panel.fft_db,
            zero_pad_factor: panel.fft_data.zero_pad_factor,
            recompute_interval_ms: panel.fft_data.recompute_interval_ms,
            scope: ScopeStateSerde::from(&panel.scope_ui),
        }
    }

    pub fn apply_to_panel(&self, panel: &mut crate::panels::fft_ui::FftPanel) {
        panel.fft_data.fft_size = self.fft_size;
        panel.fft_data.fft_window = match self.fft_window.as_str() {
            "Rect" => FFTWindow::Rect,
            "Hamming" => FFTWindow::Hamming,
            "Blackman" => FFTWindow::Blackman,
            _ => FFTWindow::Hann,
        };
        panel.fft_db = self.fft_db;
        panel.fft_data.zero_pad_factor = self.zero_pad_factor;
        panel.fft_data.recompute_interval_ms = self.recompute_interval_ms;
        self.scope.clone().apply_to_panel(&mut panel.scope_ui);
        // FFT panel always uses RightTop legend position
        panel.scope_ui.get_data_mut().legend_position =
            crate::data::scope::LegendPosition::RightTop;
        panel.scope_ui.get_data_mut().show_legend = true;
    }
}

/// Panel visibility state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PanelVisSerde {
    pub title: String,
    pub visible: bool,
    pub detached: bool,
    pub window_pos: Option<[f32; 2]>,
    pub window_size: Option<[f32; 2]>,
}

/// Serializable version of a [`Marker`](crate::data::marker::Marker).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarkerSerde {
    pub name: String,
    #[serde(default)]
    pub point: Option<[f64; 2]>,
    #[serde(default)]
    pub point3d: Option<[f64; 3]>,
    pub color_rgba: [u8; 4],
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_true")]
    pub show_point: bool,
    #[serde(default)]
    pub show_hline: bool,
    #[serde(default)]
    pub show_vline: bool,
    #[serde(default = "default_ser_marker_shape")]
    pub shape: SerMarkerShape,
    #[serde(default)]
    pub catch_trace: Option<crate::TraceRef>,
    #[serde(default)]
    pub scope_id: Option<usize>,
}

fn default_ser_marker_shape() -> SerMarkerShape {
    SerMarkerShape::Circle
}

impl From<&crate::data::marker::Marker> for MarkerSerde {
    fn from(m: &crate::data::marker::Marker) -> Self {
        Self {
            name: m.name.clone(),
            point: m.point,
            point3d: m.point3d,
            color_rgba: [m.color.r(), m.color.g(), m.color.b(), m.color.a()],
            visible: m.visible,
            show_point: m.show_point,
            show_hline: m.show_hline,
            show_vline: m.show_vline,
            shape: m.shape.into(),
            catch_trace: m.catch_trace.clone(),
            scope_id: m.scope_id,
        }
    }
}

impl MarkerSerde {
    /// Convert back to a runtime [`Marker`](crate::data::marker::Marker).
    pub fn into_marker(self) -> crate::data::marker::Marker {
        crate::data::marker::Marker {
            name: self.name,
            point: self.point,
            point3d: self.point3d,
            color: egui::Color32::from_rgba_unmultiplied(
                self.color_rgba[0],
                self.color_rgba[1],
                self.color_rgba[2],
                self.color_rgba[3],
            ),
            visible: self.visible,
            show_point: self.show_point,
            show_hline: self.show_hline,
            show_vline: self.show_vline,
            shape: self.shape.into(),
            catch_trace: self.catch_trace,
            scope_id: self.scope_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasurementPanelStateSerde {
    #[serde(default)]
    pub measurements: Vec<Measurement>,
    #[serde(default)]
    pub selected_measurement: Option<usize>,
    #[serde(default)]
    pub markers: Vec<MarkerSerde>,
    #[serde(default)]
    pub selected_marker: Option<usize>,
}

impl MeasurementPanelStateSerde {
    pub fn from_panel(panel: &crate::panels::measurment_ui::MeasurementPanel) -> Self {
        Self {
            measurements: panel.measurements().to_vec(),
            selected_measurement: panel.selected_measurement_index(),
            markers: panel.markers().iter().map(MarkerSerde::from).collect(),
            selected_marker: panel.selected_marker_index(),
        }
    }

    pub fn apply_to_panel(&self, panel: &mut crate::panels::measurment_ui::MeasurementPanel) {
        panel.restore_measurements(self.measurements.clone(), self.selected_measurement);
        panel.restore_markers(
            self.markers
                .iter()
                .cloned()
                .map(MarkerSerde::into_marker)
                .collect(),
            self.selected_marker,
        );
    }
}

/// Full application state (for save/load).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStateSerde {
    pub window_size: Option<[f32; 2]>,
    pub window_pos: Option<[f32; 2]>,
    /// Legacy single-scope field for backward compatibility.
    #[serde(default, skip_serializing)]
    pub scope: Option<ScopeStateSerde>,
    /// All scope states (replaces `scope` for new saves).
    #[serde(default)]
    pub scopes: Vec<ScopeStateSerde>,
    /// Optional scope layout tree (tabs/splits) for restoring arrangement.
    #[serde(default)]
    pub scope_layout: Option<ScopeLayoutNodeSerde>,
    pub panels: Vec<PanelVisSerde>,
    pub traces_style: Vec<TraceStyleSerde>,
    pub thresholds: Vec<ThresholdSerde>,
    pub triggers: Vec<TriggerSerde>,
    /// Math trace definitions.
    #[serde(default)]
    pub math_traces: Vec<MathTrace>,
    #[serde(default)]
    pub measurements: Option<MeasurementPanelStateSerde>,
    /// Next scope index counter for consistent naming.
    #[serde(default)]
    pub next_scope_idx: Option<usize>,
    /// User-defined custom color schemes.
    #[serde(default)]
    pub custom_color_schemes: Vec<NamedCustomScheme>,
    /// The currently active palette (colors being used/edited), even if not saved as a custom scheme.
    #[serde(default)]
    pub active_palette: Option<Vec<[u8; 3]>>,
    #[cfg(feature = "fft")]
    #[serde(default)]
    pub fft_panel: Option<FftPanelStateSerde>,
    /// Maximum number of data points per trace.
    #[serde(default = "default_max_points")]
    pub max_points: usize,
    /// Maximum age of data points in seconds (0 = disabled).
    #[serde(default = "default_max_age_secs")]
    pub max_age_secs: f64,
    /// Declared vector/matrix trace groups (base name + shape).
    #[serde(default)]
    pub vectors: Vec<VectorGroupSerde>,
    /// Collapsed vector/matrix group rows in the traces sidebar.
    #[serde(default)]
    pub collapsed_vector_groups: Vec<String>,
}

/// Serializable version of a declared vector/matrix group.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VectorGroupSerde {
    pub base: String,
    pub shape: VectorShape,
}

fn default_max_points() -> usize {
    10000
}

fn default_max_age_secs() -> f64 {
    0.0
}

impl AppStateSerde {
    /// Get all scope states, migrating legacy single-scope format if needed.
    pub fn all_scopes(&self) -> Vec<ScopeStateSerde> {
        if !self.scopes.is_empty() {
            self.scopes.clone()
        } else if let Some(s) = &self.scope {
            vec![s.clone()]
        } else {
            Vec::new()
        }
    }
}

impl Default for AppStateSerde {
    fn default() -> Self {
        Self {
            window_size: None,
            window_pos: None,
            scope: None,
            scopes: vec![ScopeStateSerde {
                x_axis: AxisSettingsSerde {
                    unit: None,
                    axis_type: "time".to_string(),
                    time_format: Some("%H:%M:%S".to_string()),
                    log_scale: false,
                    name: None,
                    bounds: [0.0, 1.0],
                    auto_fit: true,
                    keep_max_fit: false,
                    value_decimals: default_axis_value_decimals(),
                    scientific_min_exp: default_axis_scientific_min_exp(),
                    scientific_max_exp: default_axis_scientific_max_exp(),
                    always_scientific: false,
                    show_label: false,
                },
                y_axis: AxisSettingsSerde {
                    unit: None,
                    axis_type: "value".to_string(),
                    time_format: None,
                    log_scale: false,
                    name: None,
                    bounds: [0.0, 1.0],
                    auto_fit: true,
                    keep_max_fit: false,
                    value_decimals: default_axis_value_decimals(),
                    scientific_min_exp: default_axis_scientific_min_exp(),
                    scientific_max_exp: default_axis_scientific_max_exp(),
                    always_scientific: false,
                    show_label: false,
                },
                z_axis: None,
                color_axis: None,
                xyz_series: Vec::new(),
                surfaces3d: Vec::new(),
                surface_resolution_auto: true,
                surface_resolution: default_surface_resolution(),
                camera3d: None,
                time_window: 10.0,
                scope_is_xy: false,
                scope_type: Some("time".to_string()),
                show_legend: true,
                show_info_in_legend: false,
                legend_position: crate::data::scope::LegendPosition::default(),
                pause_on_click: false,
                controls_in_toolbar: true,
                zoom_mode: crate::panels::scope_ui::ZoomMode::default(),
                id: Some(0),
                name: Some("Scope".to_string()),
                trace_order: Vec::new(),
                xy_pairs: Vec::new(),
                view_x_trace: false,
                view_y_trace: false,
                view_z_trace: false,
                view_time_trace: false,
            }],
            scope_layout: None,
            panels: Vec::new(),
            traces_style: Vec::new(),
            thresholds: Vec::new(),
            triggers: Vec::new(),
            math_traces: Vec::new(),
            measurements: None,
            next_scope_idx: None,
            custom_color_schemes: Vec::new(),
            active_palette: None,
            #[cfg(feature = "fft")]
            fft_panel: None,
            max_points: default_max_points(),
            max_age_secs: default_max_age_secs(),
            vectors: Vec::new(),
            collapsed_vector_groups: Vec::new(),
        }
    }
}

// ---------- Public API ----------

/// Serialize the application state as pretty JSON.
pub fn state_to_json(state: &AppStateSerde) -> Result<String, String> {
    serde_json::to_string_pretty(state).map_err(|e| e.to_string())
}

/// Deserialize application state from JSON.
pub fn state_from_json(json: &str) -> Result<AppStateSerde, String> {
    serde_json::from_str(json).map_err(|e| e.to_string())
}

/// Save the application state to a JSON file at the given path.
pub fn save_state_to_path(state: &AppStateSerde, path: &Path) -> Result<(), String> {
    let txt = state_to_json(state)?;
    std::fs::write(path, txt).map_err(|e| e.to_string())
}

/// Load the application state from a JSON file at the given path.
pub fn load_state_from_path(path: &Path) -> Result<AppStateSerde, String> {
    let txt = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    state_from_json(&txt)
}

/// Helper to capture trace styles from a traces collection.
pub fn capture_trace_styles<'a>(
    trace_order: impl Iterator<Item = &'a TraceRef>,
    get_trace: impl Fn(&TraceRef) -> Option<(&TraceLook, f64, Option<String>)>,
) -> Vec<TraceStyleSerde> {
    trace_order
        .filter_map(|name| {
            get_trace(name).map(|(look, offset, display_name)| TraceStyleSerde {
                name: name.0.clone(),
                look: TraceLookSerde::from(look),
                offset,
                display_name,
            })
        })
        .collect()
}

/// Helper to apply trace styles to a traces collection.  `apply` receives
/// `(name, look, offset, display_name)`.
pub fn apply_trace_styles(
    styles: &[TraceStyleSerde],
    mut apply: impl FnMut(&str, TraceLook, f64, Option<&str>),
) {
    for s in styles {
        apply(
            &s.name,
            s.look.clone().into_look(),
            s.offset,
            s.display_name.as_deref(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::scene3d::Surface3DDef;

    #[test]
    fn xyz_scope_state_roundtrips() {
        let mut scope = ScopeData::default();
        scope.scope_type = ScopeType::XYZScope;
        scope
            .xyz_series
            .push(crate::data::scene3d::XyzSeriesBinding::xy_time("x", "y"));
        scope
            .surfaces3d
            .push(Surface3DDef::rolling_vector_waterfall("sig", 8, 5.0));
        scope.camera3d.zoom = 2.5;

        let serde_state = ScopeStateSerde::from(&scope);
        let json = serde_json::to_string(&serde_state).unwrap();
        let decoded: ScopeStateSerde = serde_json::from_str(&json).unwrap();

        let mut restored = ScopeData::default();
        decoded.apply_to(&mut restored);
        assert_eq!(restored.scope_type, ScopeType::XYZScope);
        assert_eq!(restored.xyz_series.len(), 1);
        assert_eq!(restored.surfaces3d.len(), 1);
        assert_eq!(restored.surfaces3d[0].cols, 8);
        assert_eq!(restored.camera3d.zoom, 2.5);
    }

    #[test]
    fn xyz_measurement_and_marker_state_roundtrips() {
        let mut measurement = crate::data::measurement::Measurement::new("M3");
        measurement.set_point1_3d([1.0, 2.0, 3.0]);
        measurement.set_point2_3d([4.0, 5.0, 6.0]);
        let json = serde_json::to_string(&measurement).unwrap();
        let decoded: crate::data::measurement::Measurement = serde_json::from_str(&json).unwrap();
        assert_eq!(
            decoded.get_points3d(),
            (Some([1.0, 2.0, 3.0]), Some([4.0, 5.0, 6.0]))
        );

        let mut marker = crate::data::marker::Marker::new("K3", 0);
        marker.point = Some([1.0, 2.0]);
        marker.point3d = Some([1.0, 2.0, 3.0]);
        let serde_marker = MarkerSerde::from(&marker);
        let json = serde_json::to_string(&serde_marker).unwrap();
        let decoded: MarkerSerde = serde_json::from_str(&json).unwrap();
        let restored = decoded.into_marker();
        assert_eq!(restored.point, Some([1.0, 2.0]));
        assert_eq!(restored.point3d, Some([1.0, 2.0, 3.0]));
    }
}
