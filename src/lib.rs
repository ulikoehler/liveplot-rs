pub mod color_scheme;
pub use color_scheme::{ColorScheme, CustomColorScheme};
/// LivePlot crate root: re-exports and module wiring.
mod app;
pub mod data;
pub use data::hotkeys;
pub mod panels;
pub mod persistence;

pub mod config;
pub mod controllers;
pub mod events;
pub mod icons;
pub mod sink;
pub mod undo;
#[cfg(feature = "volcano")]
pub mod volcano;

// Public re-exports for a compact external API
pub use app::{run_liveplot, LivePlotApp, LivePlotPanel};
pub use controllers::{
    FFTController, FFTDataRequest, FFTPanelInfo, FFTRawData, LiveplotController, LiveplotState,
    RawExportFormat, ScopeControlState, ScopesController, ScopesState, ThresholdController,
    TraceControlState, TraceInfo, TracesController, TracesInfo, TracesPanelState,
    UiActionController, WindowController, WindowInfo,
};
pub use data::marker::Marker;
pub use data::scene3d::{
    Axis3DSource, Camera3DState, Color3DSource, ColorAxisSettings, ColorMap3D, Scene3D,
    Surface3DDef, SurfaceGeometry3D, SurfaceTimeMode3D, XyzSeriesBinding,
};
pub use data::scope::ScopeType;
pub use data::traces::TraceRef;
pub use events::{
    ClickMeta, DataUpdateMeta, EventController, EventFilter, EventKind, ExportMeta, KeyModifiers,
    KeyPressMeta, MarkerMeta, MathTraceMeta, MeasurementMeta, PauseMeta, PlotEvent, PlotPos,
    ResizeMeta, ScopeManageMeta, ScreenPos, ThresholdMeta, TraceMeta, TriggerMeta, ViewChangeMeta,
    YAxisMeta,
};
pub use panels::{Panel, PanelState};
pub use sink::{channel_plot, PlotCommand, PlotPoint, PlotSink, Trace, TraceId};
// Re-export individual panel types from panels module
pub use data::thresholds::{ThresholdDef, ThresholdKind};
pub use panels::color_scheme_ui::{ColorSchemePanel, NamedCustomScheme};
pub use panels::{
    ExportPanel, HotkeysPanel, LiveplotPanel, MathPanel, MeasurementPanel,
    ScopePanel as PanelScopePanel, ThresholdsPanel, TracesPanel, TriggersPanel,
};

// Re-exports from new modules
pub use data::triggers::{Trigger, TriggerSlope};

// Convenience re-export for examples & embedded use
pub use config::{
    AutoFitConfig, Controllers, FeatureFlags, LivePlotConfig, ResponsiveLayout, ScopeButton,
};
pub use undo::{LivePlotUndoEntry, LivePlotUndoStack};
