// The e2e suite builds fixture structs via `..Default::default()`
// followed by field overrides — idiomatic here, so the
// field_reassign_with_default style lint stays off for this crate.
#![allow(clippy::field_reassign_with_default)]

mod harness;
mod signals;

mod a11y;
mod app_level;
mod axes;
mod config_flags;
mod config_flags2;
mod controllers;
mod controllers2;
mod controls2;
mod events;
mod events2;
mod events3;
mod export;
mod hotkeys_e2e;
mod hotkeys_more;
mod legend;
mod legend2;
mod legend3;
mod math;
mod math2;
mod meas_events;
mod measurement;
mod panels;
mod pause2;
mod persistence;
mod reorder;
mod scopes;
mod sink;
mod sink2;
mod smoke;
mod snapshots;
mod soak;
mod stress;
mod thresholds;
mod traces2;
mod traces_panel;
mod triggers;
mod ui_controls;
mod ui_controls2;
mod ui_controls3;
mod ui_controls4;
mod ui_menus;
mod ui_thresholds;
mod vector;
#[cfg(feature = "volcano")]
mod volcano_parity;
#[cfg(feature = "volcano")]
mod volcano_scope;
mod xy_scope;

#[cfg(feature = "fft")]
mod fft;
#[cfg(feature = "fft")]
mod fft_controller;
