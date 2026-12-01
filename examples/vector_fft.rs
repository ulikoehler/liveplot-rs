//! Example: vector & matrix traces with vector math and FFT
//!
//! What it demonstrates
//! - `pos` / `vel`: two declared 3-vectors fed as single samples via
//!   `send_vector_point` — a point on a circle plus its analytic velocity.
//! - `rot`: a declared 3x3 matrix (row-major) of smoothly varying values.
//! - `gain`: a scalar trace used for scalar-broadcast vector math.
//! - Math defs injected programmatically through `MathPanel::set_math_traces`:
//!   * `speed`   — `norm(pos)`          (VectorOp → scalar)
//!   * `mom`     — `pos * vel`          (VectorOp element-wise → `mom[0..2]`)
//!   * `rotT`    — `transpose(rot)`     (VectorOp → `rotT[r,c]` group)
//!   * `scaled`  — `pos * gain`         (VectorOp scalar broadcast → `scaled[i]`)
//!   * `power`   — `dot({pos},{vel})`   (Formula with group operands → scalar)
//! - The FFT panel (bottom dock) computes spectra for every element trace;
//!   the FFT legend folds each vector/matrix group into one row.
//! - In the Traces sidebar the groups appear as collapsible sections with
//!   bulk style/visibility controls and a "Split…" auto-split button.
//!
//! How to run
//! ```bash
//! cargo run --example vector_fft --features fft
//! ```

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::{egui, NativeOptions};
use liveplot::data::math::{MathKind, MathTrace, VectorBinOp, VectorOp};
use liveplot::data::traces::TraceRef;
use liveplot::data::vector::VectorShape;
use liveplot::panels::math_ui::MathPanel;
use liveplot::{channel_plot, LivePlotPanel, PlotSink};

const FS_HZ: f64 = 200.0;
const DT: Duration = Duration::from_millis(5);
const W: f64 = 2.0 * std::f64::consts::PI; // 1 Hz base angular frequency

fn wall_time() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Producer: streams pos/vel/rot/gain into the sink.
fn spawn_producer(sink: PlotSink) {
    let pos = sink.create_vector_trace("pos", 3, Some("position"));
    let vel = sink.create_vector_trace("vel", 3, Some("velocity"));
    let rot = sink.create_matrix_trace("rot", 3, 3, Some("rotation-ish matrix"));
    let gain = sink.create_trace("gain", Some("slow gain"));

    std::thread::spawn(move || {
        let mut n: u64 = 0;
        loop {
            let t = n as f64 / FS_HZ;
            let wt = W * t;

            // pos: circle in the xy-plane with a z bob; vel: analytic d/dt.
            let pos_v = [wt.cos(), wt.sin(), 0.5 * (2.0 * wt).sin()];
            let vel_v = [-W * wt.sin(), W * wt.cos(), W * (2.0 * wt).cos()];
            let _ = sink.send_vector_point(&pos, wall_time(), &pos_v);
            let _ = sink.send_vector_point(&vel, wall_time(), &vel_v);

            // rot: smooth 3x3 — a yaw-ish rotation mixed with a wobble so
            // every element carries distinct spectral content for the FFT.
            let (s, c) = (wt.sin(), wt.cos());
            let rot_v = [
                c, -s * 0.5, 0.1 * (3.0 * wt).sin(),
                s, c, 0.1 * (3.0 * wt).cos(),
                0.05 * wt.sin(), 0.05 * wt.cos(), 1.0,
            ];
            let _ = sink.send_vector_point(&rot, wall_time(), &rot_v);

            let _ = sink.send_point(
                &gain,
                liveplot::PlotPoint {
                    x: wall_time(),
                    y: 0.5 + 0.5 * (0.2 * wt).sin(),
                },
            );

            n = n.wrapping_add(1);
            std::thread::sleep(DT);
        }
    });
}

/// Inject the vector-math definitions into the panel's MathPanel.
fn install_math_defs(plot: &mut LivePlotPanel) {
    let vec3 = VectorShape::Vector(3);
    let mat33 = VectorShape::Matrix { rows: 3, cols: 3 };
    let defs = vec![
        MathTrace::new(
            TraceRef::new("speed"),
            MathKind::VectorOp {
                op: VectorOp::Norm {
                    a: TraceRef::new("pos"),
                    sa: vec3,
                },
            },
        ),
        MathTrace::new(
            TraceRef::new("mom"),
            MathKind::VectorOp {
                op: VectorOp::ElementWise {
                    a: TraceRef::new("pos"),
                    sa: vec3,
                    b: TraceRef::new("vel"),
                    sb: vec3,
                    op: VectorBinOp::Mul,
                },
            },
        ),
        MathTrace::new(
            TraceRef::new("rotT"),
            MathKind::VectorOp {
                op: VectorOp::Transpose {
                    a: TraceRef::new("rot"),
                    sa: mat33,
                },
            },
        ),
        MathTrace::new(
            TraceRef::new("scaled"),
            MathKind::VectorOp {
                op: VectorOp::ScalarBroadcast {
                    a: TraceRef::new("pos"),
                    sa: vec3,
                    s: TraceRef::new("gain"),
                    op: VectorBinOp::Mul,
                },
            },
        ),
        MathTrace::new(
            TraceRef::new("power"),
            MathKind::Formula {
                expr: "dot({pos},{vel})".to_string(),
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

struct VectorApp {
    plot: LivePlotPanel,
}

impl eframe::App for VectorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Vector & matrix traces");
                ui.label("— pos/vel (3-vectors), rot (3x3), gain (scalar)");
                ui.label("— math: speed, mom[i], rotT[r,c], scaled[i], power");
                ui.label("— FFT panel below; Traces sidebar has group sections + Split…");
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
    for scope in plot.liveplot_panel.get_data_mut() {
        scope.time_window = 10.0;
    }
    plot.traces_data.max_points = 20_000;
    plot.liveplot_panel.update_data(&plot.traces_data);
    install_math_defs(&mut plot);

    let app = VectorApp { plot };
    eframe::run_native(
        "LivePlot vector/matrix + FFT demo",
        NativeOptions {
            viewport: egui::ViewportBuilder::default().with_maximized(true),
            ..NativeOptions::default()
        },
        Box::new(|cc| {
            // Install the Material Symbols icon font — `run_liveplot`
            // does this internally, embedded apps must do it themselves.
            egui_material_icons::initialize(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
