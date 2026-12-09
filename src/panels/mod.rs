pub mod color_scheme_ui;
pub mod edge_icons;
pub mod export_ui;
pub mod formula_render;
pub mod hotkeys_ui;
pub mod liveplot_ui;
pub mod math_ui;
pub mod measurment_ui;
pub mod panel_trait;
pub mod plot_backend;
pub mod scope3d_render;
pub mod scope_legend;
pub mod scope_settings_ui;
pub mod scope_ui;
pub mod thresholds_ui;
pub mod trace_look_ui;
pub mod traces_ui;
pub mod triggers_ui;

#[cfg(feature = "fft")]
pub mod fft_ui;

pub use color_scheme_ui::ColorSchemePanel;
pub use export_ui::ExportPanel;
pub use hotkeys_ui::HotkeysPanel;
pub use liveplot_ui::LiveplotPanel;
pub use math_ui::MathPanel;
pub use measurment_ui::MeasurementPanel;
pub use panel_trait::{Panel, PanelState};
pub use scope_ui::ScopePanel;
pub use thresholds_ui::ThresholdsPanel;
pub use traces_ui::TracesPanel;
pub use triggers_ui::TriggersPanel;

#[cfg(feature = "fft")]
pub use fft_ui::FftPanel;
