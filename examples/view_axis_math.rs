//! Example: view-axis traces feeding math traces on an XY scope
//!
//! What it demonstrates
//! - An XY scope ("phase") draws a Lissajous curve from two streamed traces.
//! - The scope's `x-trace` / `y-trace` options materialize `x-phase` /
//!   `y-phase` identity traces spanning the *current axis bounds*.
//! - Math defs consume those view coordinates:
//!   * `sineX` — `sin({x-phase})`  → replots sin over whatever x-range is visible
//!   * `cosY`  — `cos({y-phase})`  → same for the y axis
//! - Both curves are paired back into the scope as `(x-phase, sineX)` and
//!   `(y-phase, cosY)`, so pan/zooming the view reshapes them live: the
//!   math outputs are fully recomputed whenever the view trace's timestamps
//!   shift (view traces are volatile inputs, not append-only streams).
//!
//! How to run
//! ```bash
//! cargo run --example view_axis_math
//! ```
//!
//! Try it: zoom into the Lissajous (scroll / drag) — the sine/cosine overlays
//! redraw over the new coordinate range instead of keeping the old grid.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::{egui, NativeOptions};
use liveplot::data::math::{MathKind, MathTrace};
use liveplot::data::scope::ScopeType;
use liveplot::data::traces::TraceRef;
use liveplot::panels::math_ui::MathPanel;
use liveplot::{channel_plot, LivePlotPanel, PlotPoint, PlotSink};

const FS_HZ: f64 = 60.0;
const DT: Duration = Duration::from_millis(16);

fn wall_time() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Producer: streams the Lissajous coordinates `u = 3·cos`, `v = 2·sin`.
fn spawn_producer(sink: PlotSink) {
    let u = sink.create_trace("u", Some("x = 3·cos(ωt)"));
    let v = sink.create_trace("v", Some("y = 2·sin(ωt)"));

    std::thread::spawn(move || {
        let mut n: u64 = 0;
        loop {
            let wt = 0.7 * n as f64 / FS_HZ;
            let _ = sink.send_point(
                &u,
                PlotPoint {
                    x: wall_time(),
                    y: 3.0 * wt.cos(),
                },
            );
            let _ = sink.send_point(
                &v,
                PlotPoint {
                    x: wall_time(),
                    y: 2.0 * wt.sin(),
                },
            );
            n = n.wrapping_add(1);
            std::thread::sleep(DT);
        }
    });
}

/// Inject the view-coordinate math definitions into the panel's MathPanel.
fn install_math_defs(plot: &mut LivePlotPanel) {
    let defs = vec![
        MathTrace::new(
            TraceRef::new("sineX"),
            MathKind::Formula {
                expr: "sin({x-phase})".to_string(),
            },
        ),
        MathTrace::new(
            TraceRef::new("cosY"),
            MathKind::Formula {
                expr: "cos({y-phase})".to_string(),
            },
        ),
    ];
    for panel in plot.right_side_panels.iter_mut() {
        if let Some(mp) = panel.downcast_mut::<MathPanel>() {
            mp.set_math_traces(defs);
            break;
        }
    }
}

struct ViewMathApp {
    plot: LivePlotPanel,
}

impl eframe::App for ViewMathApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("View-axis math on an XY scope");
                ui.label("— ellipse: u vs v · overlays: sin(x-view), cos(y-view)");
                ui.label("— zoom/pan to reshape the overlays live");
            });
            self.plot.update_embedded(ui);
        });
        ui.request_repaint_after(Duration::from_millis(16));
    }
}

fn main() -> eframe::Result<()> {
    let (sink, rx) = channel_plot();
    spawn_producer(sink);

    let mut plot = LivePlotPanel::new(rx);
    {
        // Configure the default scope as an XY scope with both view traces
        // enabled, auto-fit on (turns off permanently on first manual zoom),
        // and the three pairs: data curve + the two math overlays.
        let s = &mut plot.liveplot_panel.get_data_mut()[0];
        s.scope_type = ScopeType::XYScope;
        s.name = "phase".to_string();
        s.view_x_trace = true;
        s.view_y_trace = true;
        s.x_axis.auto_fit = true;
        s.y_axis.auto_fit = true;
        // Seed trace_order with the view/math traces; when the streamed `u`
        // /`v` traces auto-assign they append to the end and the XY scope
        // rebuilds consecutive pairs — yielding exactly (x-phase,sineX),
        // (y-phase,cosY), (u,v).  The explicit pairs below cover the
        // not-yet-arrived case and are replaced by the identical rebuild.
        s.trace_order = vec![
            TraceRef::new("x-phase"),
            TraceRef::new("sineX"),
            TraceRef::new("y-phase"),
            TraceRef::new("cosY"),
        ];
        s.xy_pairs.push((
            Some(TraceRef::new("u")),
            Some(TraceRef::new("v")),
            Default::default(),
        ));
        s.xy_pairs.push((
            Some(TraceRef::new("x-phase")),
            Some(TraceRef::new("sineX")),
            Default::default(),
        ));
        s.xy_pairs.push((
            Some(TraceRef::new("y-phase")),
            Some(TraceRef::new("cosY")),
            Default::default(),
        ));
    }
    install_math_defs(&mut plot);

    let app = ViewMathApp { plot };
    eframe::run_native(
        "LivePlot view-axis math demo",
        NativeOptions {
            viewport: egui::ViewportBuilder::default().with_maximized(true),
            ..NativeOptions::default()
        },
        Box::new(|cc| {
            // Install the Material Symbols icon font — `run_liveplot`
            // does this internally, embedded apps must do it themselves.
            liveplot::icons::initialize(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
