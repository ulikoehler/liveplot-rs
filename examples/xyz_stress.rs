//! XYZ stress demo: 50 streamed 3D traces at 1 kHz in chunks of 100 points.
//!
//! The demo preconfigures separate spatial XYZ and fixed-time XY-time scopes:
//! fifty independent `(x,y,z)` line series (150 scalar input traces) in the
//! spatial plot plus one rolling vector waterfall surface in the time plot.
//! It is intended as a CPU-performance smoke test for the epaint 3D renderer.
//!
//! Run with:
//! ```bash
//! cargo run --release --example xyz_stress
//! ```

use eframe::{egui, NativeOptions};
use liveplot::data::scene3d::{Axis3DSource, Color3DSource, XyzSeriesBinding};
use liveplot::data::scope::ScopeType;
use liveplot::sink::VectorTrace;
use liveplot::{channel_plot, LivePlotPanel, PlotPoint, PlotSink, Trace};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SERIES_COUNT: usize = 50;
const CHUNK_POINTS: usize = 100;
const WATERFALL_ELEMENTS: usize = 24;

struct StressData {
    sink: PlotSink,
    scalar: Vec<[Trace; 3]>,
    waterfall: VectorTrace,
}

fn create_data() -> (StressData, LivePlotPanel) {
    let (sink, rx) = channel_plot();
    let scalar: Vec<[Trace; 3]> = (0..SERIES_COUNT)
        .map(|series| {
            [
                sink.create_trace(format!("s{series}-x"), None),
                sink.create_trace(format!("s{series}-y"), None),
                sink.create_trace(format!("s{series}-z"), None),
            ]
        })
        .collect();
    let waterfall = sink.create_vector_trace("waterfall", WATERFALL_ELEMENTS, None);

    let mut plot = LivePlotPanel::new(rx);
    plot.traces_data.max_points = 2_000;
    plot.liveplot_panel.add_scope();
    plot.liveplot_panel.arrange_scopes_vertical();
    {
        let mut scopes = plot.liveplot_panel.get_data_mut();
        if let Some(scope) = scopes.get_mut(0) {
            scope.name = "spatial XYZ stress".to_string();
            scope.scope_type = ScopeType::XYZScope;
            scope.x_axis.auto_fit = true;
            scope.y_axis.auto_fit = true;
            scope.z_axis.auto_fit = true;
            scope.xyz_series = scalar
                .iter()
                .enumerate()
                .map(|(series, traces)| {
                    let mut binding = XyzSeriesBinding::xyz_traces(
                        traces[0].name.clone(),
                        traces[1].name.clone(),
                        traces[2].name.clone(),
                    );
                    binding.label = format!("series {series}");
                    binding.max_render_points = 1_000;
                    binding.look = liveplot::data::trace_look::TraceLook::new(series);
                    binding
                })
                .collect();
        }
        if let Some(scope) = scopes.get_mut(1) {
            scope.name = "XY-time vector waterfall".to_string();
            scope.scope_type = ScopeType::XYTimeScope;
            scope.time_window = 2.0;
            scope.x_axis.auto_fit = true;
            scope.y_axis.auto_fit = true;
            scope.z_axis.auto_fit = true;
            scope.camera3d.yaw = 0.0;
            scope.xyz_series = vec![XyzSeriesBinding {
                x: Axis3DSource::Time,
                y: Axis3DSource::Index,
                z: Axis3DSource::Trace("waterfall".into()),
                color: Color3DSource::Z,
                label: "vector waterfall".to_string(),
                ..Default::default()
            }];
            scope.enforce_xy_time_axis();
        }
    }
    plot.liveplot_panel.update_data(&plot.traces_data);

    (
        StressData {
            sink,
            scalar,
            waterfall,
        },
        plot,
    )
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn spawn_feed(data: StressData) {
    std::thread::spawn(move || {
        let mut chunk_index = 0u64;
        loop {
            let t0 = unix_now();
            for (series, traces) in data.scalar.iter().enumerate() {
                let phase = series as f64 * 0.173;
                let mut xs = Vec::with_capacity(CHUNK_POINTS);
                let mut ys = Vec::with_capacity(CHUNK_POINTS);
                let mut zs = Vec::with_capacity(CHUNK_POINTS);
                for i in 0..CHUNK_POINTS {
                    let t = t0 + i as f64 * 0.001;
                    let local = (chunk_index * CHUNK_POINTS as u64 + i as u64) as f64 * 0.001;
                    xs.push(PlotPoint {
                        x: t,
                        y: series as f64 * 0.18 + (local * 3.0 + phase).sin(),
                    });
                    ys.push(PlotPoint {
                        x: t,
                        y: (local * 4.0 + phase * 0.7).cos(),
                    });
                    zs.push(PlotPoint {
                        x: t,
                        y: (local * 5.0 + phase * 1.3).sin(),
                    });
                }
                let _ = data.sink.send_points(&traces[0], xs);
                let _ = data.sink.send_points(&traces[1], ys);
                let _ = data.sink.send_points(&traces[2], zs);
            }

            // Feed the waterfall as chunks too. Each element is an ordinary
            // scalar trace; the XY-time row binds their declared vector group
            // base and the scene builder samples them on the rolling time grid.
            for element in 0..WATERFALL_ELEMENTS {
                let mut points = Vec::with_capacity(CHUNK_POINTS);
                for i in 0..CHUNK_POINTS {
                    let t = t0 + i as f64 * 0.001;
                    let local = (chunk_index * CHUNK_POINTS as u64 + i as u64) as f64 * 0.001;
                    points.push(PlotPoint {
                        x: t,
                        y: (local * 8.0 + element as f64 * 0.31).sin()
                            * (-(element as f64) * 0.04).exp(),
                    });
                }
                let _ = data
                    .sink
                    .send_points(&data.waterfall.elements[element], points);
            }

            chunk_index = chunk_index.wrapping_add(1);
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

struct XyzStressApp {
    plot: LivePlotPanel,
}

impl eframe::App for XyzStressApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("3D stress — spatial XYZ plus fixed-time XY-time, 1 kHz chunks");
            ui.label(
                "Drag to orbit, scroll to zoom, double-click to reset. \
                 The lower colored waterfall uses X as its fixed rolling time axis.",
            );
            self.plot.update_embedded(ui);
        });
        ui.request_repaint_after(Duration::from_millis(40));
    }
}

fn main() -> eframe::Result<()> {
    let (data, plot) = create_data();
    spawn_feed(data);
    eframe::run_native(
        "LivePlot XYZ stress",
        NativeOptions {
            viewport: egui::ViewportBuilder::default().with_maximized(true),
            ..NativeOptions::default()
        },
        Box::new(|cc| {
            liveplot::icons::initialize(&cc.egui_ctx);
            Ok(Box::new(XyzStressApp { plot }))
        }),
    )
}
