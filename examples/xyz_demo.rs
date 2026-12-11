//! Simple 3D demo with separate spatial XYZ and fixed-time XY-time scopes.
//!
//! The upper plot is a spatial `(x,y,z)` helix. The lower plot is a rolling
//! vector waterfall whose right-pointing X axis is the shared time axis.
//!
//! Run with:
//! ```bash
//! cargo run --release --example xyz_demo
//! ```
//!
//! Drag to orbit, scroll to zoom, and double-click to reset the camera. Open
//! the Measurement panel, select a measurement or marker, then click the 3D
//! plot: points are snapped to nearby scene geometry when possible.

use eframe::{egui, NativeOptions};
use liveplot::data::scene3d::{Axis3DSource, Color3DSource, XyzSeriesBinding};
use liveplot::data::scope::{AxisType, ScopeType, ValueFormat};
use liveplot::sink::VectorTrace;
use liveplot::{channel_plot, LivePlotPanel, PlotPoint, PlotSink, Trace};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CHUNK_POINTS: usize = 50;
const SAMPLE_RATE_HZ: f64 = 500.0;

struct DemoData {
    sink: PlotSink,
    x: Trace,
    y: Trace,
    z: Trace,
    waterfall: VectorTrace,
}

fn create_demo() -> (DemoData, LivePlotPanel) {
    let (sink, rx) = channel_plot();
    let x = sink.create_trace("helix-x", None);
    let y = sink.create_trace("helix-y", None);
    let z = sink.create_trace("helix-z", None);
    let waterfall = sink.create_vector_trace("waterfall", 32, None);

    let mut plot = LivePlotPanel::new(rx);
    plot.traces_data.max_points = 4_000;
    plot.liveplot_panel.add_scope();
    plot.liveplot_panel.arrange_scopes_vertical();
    {
        let mut scopes = plot.liveplot_panel.get_data_mut();
        if let Some(scope) = scopes.get_mut(0) {
            scope.name = "spatial XYZ: live helix".to_string();
            scope.scope_type = ScopeType::XYZScope;
            scope.x_axis.axis_type = AxisType::Value(ValueFormat::default());
            scope.y_axis.axis_type = AxisType::Value(ValueFormat::default());
            scope.z_axis.axis_type = AxisType::Value(ValueFormat::default());
            scope.x_axis.auto_fit = true;
            scope.y_axis.auto_fit = true;
            scope.z_axis.auto_fit = true;

            let mut helix =
                XyzSeriesBinding::xyz_traces(x.name.clone(), y.name.clone(), z.name.clone());
            helix.label = "live helix".to_string();
            helix.color = Color3DSource::Z;
            helix.max_render_points = 2_000;
            scope.xyz_series = vec![helix];
        }
        if let Some(scope) = scopes.get_mut(1) {
            scope.name = "XY-time: rolling vector waterfall".to_string();
            scope.scope_type = ScopeType::XYTimeScope;
            scope.time_window = 2.0;
            scope.x_axis.axis_type = AxisType::Time(Default::default());
            scope.y_axis.axis_type = AxisType::Value(ValueFormat::default());
            scope.z_axis.axis_type = AxisType::Value(ValueFormat::default());
            scope.x_axis.auto_fit = true;
            scope.y_axis.auto_fit = true;
            scope.z_axis.auto_fit = true;
            // The default camera yaw of zero makes the fixed X/time axis point
            // to the right, like the horizontal time axis of a time scope.
            scope.camera3d.yaw = 0.0;
            scope.xyz_series = vec![XyzSeriesBinding {
                x: Axis3DSource::Time,
                y: Axis3DSource::Index,
                z: Axis3DSource::Trace("waterfall".into()),
                color: Color3DSource::Z,
                label: "rolling vector surface".to_string(),
                ..Default::default()
            }];
            scope.enforce_xy_time_axis();
        }
    }
    plot.liveplot_panel.update_data(&plot.traces_data);

    (
        DemoData {
            sink,
            x,
            y,
            z,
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

fn spawn_feed(data: DemoData) {
    std::thread::spawn(move || {
        let mut sample_index = 0u64;
        loop {
            let base_time = unix_now();
            let mut xs = Vec::with_capacity(CHUNK_POINTS);
            let mut ys = Vec::with_capacity(CHUNK_POINTS);
            let mut zs = Vec::with_capacity(CHUNK_POINTS);
            for i in 0..CHUNK_POINTS {
                let sample = sample_index + i as u64;
                let t = sample as f64 / SAMPLE_RATE_HZ;
                let timestamp = base_time + i as f64 / SAMPLE_RATE_HZ;
                let angle = 2.0 * std::f64::consts::PI * 0.35 * t;
                xs.push(PlotPoint {
                    x: timestamp,
                    y: 0.82 * angle.cos(),
                });
                ys.push(PlotPoint {
                    x: timestamp,
                    y: 0.82 * angle.sin(),
                });
                zs.push(PlotPoint {
                    x: timestamp,
                    y: 0.75 * (2.0 * std::f64::consts::PI * 0.08 * t).sin(),
                });
                // Waterfall rows are time snapshots. Ten rows per second is
                // dense enough to show motion without flooding the CPU mesh.
                if i % 5 == 0 {
                    let phase = sample as f64 / SAMPLE_RATE_HZ;
                    let values: Vec<f64> = (0..32)
                        .map(|element| {
                            let u = element as f64 / 31.0;
                            0.35 * (4.0 * u + phase).sin() * (3.0 * u - phase * 0.7).cos()
                        })
                        .collect();
                    let _ = data
                        .sink
                        .send_vector_point(&data.waterfall, timestamp, &values);
                }
            }
            let _ = data.sink.send_points(&data.x, xs);
            let _ = data.sink.send_points(&data.y, ys);
            let _ = data.sink.send_points(&data.z, zs);
            sample_index = sample_index.wrapping_add(CHUNK_POINTS as u64);
            std::thread::sleep(Duration::from_millis(
                (1000.0 * CHUNK_POINTS as f64 / SAMPLE_RATE_HZ) as u64,
            ));
        }
    });
}

struct XyzDemoApp {
    plot: LivePlotPanel,
}

impl eframe::App for XyzDemoApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("LivePlot XYZ demo");
            ui.label(
                "Streamed 3D helix over a row-detected rolling vector surface. Drag to orbit, scroll to zoom; \
                 measurements and markers can be placed by clicking scene geometry.",
            );
            self.plot.update_embedded(ui);
        });
        ui.request_repaint_after(Duration::from_millis(33));
    }
}

fn main() -> eframe::Result<()> {
    let (data, plot) = create_demo();
    spawn_feed(data);
    eframe::run_native(
        "LivePlot XYZ demo",
        NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1100.0, 760.0]),
            ..NativeOptions::default()
        },
        Box::new(|cc| {
            liveplot::icons::initialize(&cc.egui_ctx);
            Ok(Box::new(XyzDemoApp { plot }))
        }),
    )
}
