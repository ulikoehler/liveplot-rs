//! CAT-SCP / CAT-XY — multi-scope management and XY plotting.

use liveplot::data::scope::ScopeType;
use liveplot::Panel;
use liveplot::TraceRef;

use crate::harness::*;
use crate::signals::SignalSpec;

#[test]
fn add_and_remove_scope() {
    let mut bed = make_test_bed();
    assert_eq!(scopes(&bed).len(), 1);
    bed.harness.state_mut().liveplot_panel.add_scope();
    steps(&mut bed, 3);
    assert_eq!(scopes(&bed).len(), 2);
    let id = scope(&bed, 1).id;
    assert!(bed
        .harness
        .state_mut()
        .liveplot_panel
        .remove_scope_by_id(id));
    steps(&mut bed, 3);
    assert_eq!(scopes(&bed).len(), 1);
}

#[test]
fn xy_scope_pairs_two_traces() {
    let mut bed = make_test_bed();
    feed_spec(
        &bed,
        "xs",
        &SignalSpec::Custom(std::sync::Arc::new(|i, _| i as f64)),
        100,
        100.0,
        0.0,
    );
    feed_spec(&bed, "ys", &SignalSpec::sine(1.0), 100, 100.0, 0.0);
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYScope;
        s.xy_pairs.push((
            Some(TraceRef("xs".into())),
            Some(TraceRef("ys".into())),
            Default::default(),
            Default::default(),
        ));
    }
    steps(&mut bed, 4);
    // No panic, scope rendered — legend includes the "ys vs xs" pair entry.
    let legend = bed.harness.state().liveplot_panel.scope_panels()[0].legend_overlay_rect();
    assert!(legend.is_some(), "XY scope should show a legend entry");
}

#[test]
fn xy_view_traces_track_axis_bounds() {
    let mut bed = make_test_bed();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYScope;
        s.name = "View".to_string();
        s.x_axis.bounds = (10.0, 20.0);
        s.y_axis.bounds = (-1.0, 1.0);
        s.x_axis.auto_fit = false;
        s.y_axis.auto_fit = false;
    }
    steps(&mut bed, 3);

    let traces = &bed.harness.state().traces_data;
    let x = traces
        .get_points(&TraceRef("x".into()), false)
        .expect("x view trace should exist");
    assert_eq!(x.len(), 512);
    assert_eq!(x[0], [10.0, 10.0]);
    assert_eq!(*x.back().unwrap(), [20.0, 20.0]);
    let y = traces
        .get_points(&TraceRef("y".into()), false)
        .expect("y view trace should exist");
    assert_eq!(y[0], [-1.0, -1.0]);
    assert_eq!(*y.back().unwrap(), [1.0, 1.0]);

    // Panning/zooming (bounds change) regenerates the samples next frame.
    scope_mut(&mut bed, 0).x_axis.bounds = (0.0, 1.0);
    steps(&mut bed, 2);
    let x = bed
        .harness
        .state()
        .traces_data
        .get_points(&TraceRef("x".into()), false)
        .unwrap();
    assert_eq!(x[0], [0.0, 0.0]);
    assert_eq!(*x.back().unwrap(), [1.0, 1.0]);

    // Switching away from XY removes the spatial axes; the time axis remains
    // because a scope still exists.
    scope_mut(&mut bed, 0).scope_type = ScopeType::TimeScope;
    steps(&mut bed, 2);
    let traces = &bed.harness.state().traces_data;
    assert!(!traces.contains_key(&TraceRef("x".into())));
    assert!(!traces.contains_key(&TraceRef("y".into())));
    assert!(traces.contains_key(&TraceRef("t".into())));
}

#[test]
fn view_trace_math_recomputes_on_bounds_change() {
    use liveplot::data::math::{MathKind, MathTrace};
    use liveplot::panels::MathPanel;

    let mut bed = make_test_bed();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYScope;
        s.name = "View".to_string();
        s.x_axis.bounds = (10.0, 20.0);
        s.x_axis.auto_fit = false;
    }
    {
        let mp = find_panel_mut::<MathPanel>(&mut bed).unwrap();
        mp.set_math_traces(vec![
            MathTrace::new(
                TraceRef("dbl".into()),
                MathKind::Formula {
                    expr: "2*{x}".into(),
                },
            ),
            // Chained def — must also fully recompute (volatile cascades).
            MathTrace::new(
                TraceRef("dbl2".into()),
                MathKind::Formula {
                    expr: "{dbl}*3".into(),
                },
            ),
        ]);
    }
    steps(&mut bed, 3);

    let pts = |bed: &TestBed, name: &str| -> Vec<[f64; 2]> {
        bed.harness
            .state()
            .traces_data
            .traces_iter()
            .find(|(n, _)| n.0 == name)
            .map(|(_, t)| t.live.iter().copied().collect())
            .unwrap_or_default()
    };

    let out = pts(&bed, "dbl");
    assert_eq!(out.len(), 512, "expected one output per view sample");
    assert!((out[0][0] - 10.0).abs() < 1e-9 && (out[0][1] - 20.0).abs() < 1e-9);
    assert!((out[511][0] - 20.0).abs() < 1e-9 && (out[511][1] - 40.0).abs() < 1e-9);
    let chained = pts(&bed, "dbl2");
    assert!((chained[511][1] - 120.0).abs() < 1e-9);

    // Pan/zoom replaces the view trace wholesale — the math outputs must
    // follow instead of keeping the old grid (the incremental `after`
    // cutoff used to skip every shifted timestamp).
    scope_mut(&mut bed, 0).x_axis.bounds = (0.0, 5.0);
    steps(&mut bed, 3);

    let out = pts(&bed, "dbl");
    assert_eq!(out.len(), 512);
    assert!(
        out.iter().all(|p| p[0] >= -1e-9 && p[0] <= 5.0 + 1e-9),
        "stale points survived the bounds change: {:?}",
        &out[..3]
    );
    assert!((out[0][1] - 0.0).abs() < 1e-9);
    assert!((out[511][1] - 10.0).abs() < 1e-9);
    let chained = pts(&bed, "dbl2");
    assert!(chained.iter().all(|p| p[0] <= 5.0 + 1e-9));
    assert!((chained[511][1] - 30.0).abs() < 1e-9);
}

#[test]
fn xyz_view_traces_track_spatial_axes() {
    let mut bed = make_test_bed();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYZScope;
        s.name = "XYZView".to_string();
        s.x_axis.bounds = (-2.0, 4.0);
        s.y_axis.bounds = (10.0, 20.0);
        s.z_axis.bounds = (-1.0, 1.0);
        s.x_axis.auto_fit = false;
        s.y_axis.auto_fit = false;
        s.z_axis.auto_fit = false;
    }
    steps(&mut bed, 3);

    let traces = &bed.harness.state().traces_data;
    for (name, lo, hi) in [("x", -2.0, 4.0), ("y", 10.0, 20.0), ("z", -1.0, 1.0)] {
        let pts = traces
            .get_points(&TraceRef(name.into()), false)
            .unwrap_or_else(|| panic!("{name} should exist"));
        assert_eq!(pts.len(), 512);
        assert_eq!(pts[0], [lo, lo]);
        assert_eq!(*pts.back().unwrap(), [hi, hi]);
    }
}

#[test]
fn time_view_trace_tracks_data_time_window() {
    let mut bed = make_test_bed();
    feed_spec(
        &bed,
        "input",
        &SignalSpec::Constant { v: 1.0 },
        100,
        100.0,
        1000.0,
    );
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYZScope;
        s.name = "TView".to_string();
        s.time_window = 0.5;
    }
    steps(&mut bed, 4);

    let pts = bed
        .harness
        .state()
        .traces_data
        .get_points(&TraceRef("t".into()), false)
        .expect("time view trace should exist");
    assert_eq!(pts.len(), 512);
    let latest = 1000.0 + 99.0 / 100.0;
    assert!((pts[0][0] - (latest - 0.5)).abs() < 1e-6);
    assert!((pts.back().unwrap()[0] - latest).abs() < 1e-6);
    assert_eq!(pts[0][0], pts[0][1]);
}

#[test]
fn global_axis_generation_is_stable_when_axes_are_unchanged() {
    let mut bed = make_test_bed();
    bed.harness.step();
    bed.harness.step();
    let generation = bed.harness.state().traces_data.axis_generation;
    bed.harness.step();
    assert_eq!(bed.harness.state().traces_data.axis_generation, generation);

    scope_mut(&mut bed, 0).x_axis.bounds = (2.0, 8.0);
    bed.harness.step();
    assert!(bed.harness.state().traces_data.axis_generation > generation);
}

#[test]
fn global_axis_ranges_merge_only_small_gaps() {
    let mut bed = make_test_bed();
    bed.harness.state_mut().liveplot_panel.add_scope();
    {
        let mut scopes = bed.harness.state_mut().liveplot_panel.get_data_mut();
        scopes[0].scope_type = ScopeType::XYScope;
        scopes[0].x_axis.bounds = (0.0, 4.0);
        scopes[0].x_axis.auto_fit = false;
        scopes[1].scope_type = ScopeType::XYScope;
        scopes[1].x_axis.bounds = (14.0, 18.0);
        scopes[1].x_axis.auto_fit = false;
    }
    steps(&mut bed, 3);
    let axis =
        bed.harness.state().traces_data.global_axes[&liveplot::data::axis1d::GlobalAxis::X].clone();
    assert_eq!(axis.interval_count(), 2);
    assert!(axis.samples.iter().all(|v| *v <= 4.0 || *v >= 14.0));

    // A four-unit gap equals the smaller four-unit range width, so the next
    // ranges merge into one continuous interval.
    {
        let mut scopes = bed.harness.state_mut().liveplot_panel.get_data_mut();
        scopes[1].x_axis.bounds = (8.0, 12.0);
    }
    steps(&mut bed, 3);
    let axis =
        bed.harness.state().traces_data.global_axes[&liveplot::data::axis1d::GlobalAxis::X].clone();
    assert_eq!(axis.interval_count(), 1);
    assert_eq!(axis.intervals[0].min, 0.0);
    assert_eq!(axis.intervals[0].max, 12.0);
}

#[test]
fn global_axis_preferred_name_collision_uses_fallback() {
    let mut bed = make_test_bed();
    feed_spec(&bed, "x", &SignalSpec::Constant { v: 5.0 }, 4, 10.0, 0.0);
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYScope;
    }
    steps(&mut bed, 3);
    let traces = &bed.harness.state().traces_data;
    assert!(traces.contains_key(&TraceRef("axis-x".into())));
    assert_eq!(
        traces.global_axis_names[&liveplot::data::axis1d::GlobalAxis::X].0,
        "axis-x"
    );
    // The user's pre-existing `x` trace must not be overwritten by axis
    // identity samples.
    let user_points = traces
        .get_points(&TraceRef("x".into()), false)
        .expect("user x trace should remain");
    assert!(user_points.iter().all(|p| p[1] == 5.0));
}

#[test]
fn xyz_view_axis_feeds_computed_math_line() {
    use liveplot::data::math::{MathKind, MathTrace};
    use liveplot::data::scene3d::{
        build_line_instance, Axis3DSource, Color3DSource, XyzSeriesBinding,
    };
    use liveplot::panels::MathPanel;

    let mut bed = make_test_bed();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYZScope;
        s.name = "Math3D".to_string();
        s.x_axis.bounds = (-2.0, 2.0);
        s.x_axis.auto_fit = false;
        s.xyz_series.push(XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef("x".into())),
            y: Axis3DSource::Trace(TraceRef("sinX".into())),
            z: Axis3DSource::Constant(0.0),
            color: Color3DSource::Fixed,
            ..Default::default()
        });
    }
    {
        let mp = find_panel_mut::<MathPanel>(&mut bed).unwrap();
        mp.set_math_traces(vec![MathTrace::new(
            TraceRef("sinX".into()),
            MathKind::Formula {
                expr: "sin({x})".into(),
            },
        )]);
    }
    steps(&mut bed, 4);

    let scope = scope(&bed, 0);
    let line = build_line_instance(
        &scope.xyz_series[0],
        &bed.harness.state().traces_data,
        false,
    )
    .expect("published x axis + math output should form an XYZ line");
    assert_eq!(line.positions.len(), 512);
    let x0 = line.positions[0][0];
    assert!((x0 + 2.0).abs() < 1e-9);
    assert!((line.positions[0][1] - x0.sin()).abs() < 1e-9);
    assert_eq!(line.positions[0][2], 0.0);
    let x1 = line.positions.last().unwrap()[0];
    assert!((x1 - 2.0).abs() < 1e-9);
    assert!((line.positions.last().unwrap()[1] - x1.sin()).abs() < 1e-9);
}

#[test]
fn xyz_math_grid_row_automatically_becomes_surface() {
    use liveplot::data::math::{MathKind, MathTrace};
    use liveplot::data::scene3d::{build_scene, Axis3DSource, Color3DSource, XyzSeriesBinding};
    use liveplot::panels::MathPanel;

    let mut bed = make_test_bed();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYZScope;
        s.x_axis.bounds = (0.0, 1.0);
        s.y_axis.bounds = (10.0, 11.0);
        s.x_axis.auto_fit = false;
        s.y_axis.auto_fit = false;
        s.xyz_series.push(XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef("x".into())),
            y: Axis3DSource::Trace(TraceRef("y".into())),
            z: Axis3DSource::Trace(TraceRef("field".into())),
            color: Color3DSource::Z,
            ..Default::default()
        });
    }
    {
        let mp = find_panel_mut::<MathPanel>(&mut bed).unwrap();
        mp.set_math_traces(vec![MathTrace::new(
            TraceRef("field".into()),
            MathKind::Formula { expr: "x*y".into() },
        )]);
    }
    steps(&mut bed, 4);

    let traces = &bed.harness.state().traces_data;
    assert!(traces.math_grids.contains_key(&TraceRef("field".into())));
    let scope_data = scope(&bed, 0);
    let scene = build_scene(&scope_data.xyz_series, traces, false);
    assert_eq!(scene.lines.len(), 0, "grid row must not render as a line");
    assert_eq!(
        scene.surfaces.len(),
        1,
        "grid row should render as a surface"
    );
    let surface = &scene.surfaces[0];
    assert_eq!(surface.rows, 65);
    assert_eq!(surface.cols, 65);
    let mid = 32 * surface.cols + 32;
    let p = surface.positions[mid];
    assert!((p[0] - 0.5).abs() < 0.02);
    assert!((p[1] - 10.5).abs() < 0.02);
    assert!((p[2] - 5.25).abs() < 0.15);

    // Manual Line mode disables automatic surface construction and falls back
    // to the ordinary pointwise row interpretation.
    scope_mut(&mut bed, 0).xyz_series[0].mode = liveplot::data::scene3d::XyzRowMode::Line;
    let traces = &bed.harness.state().traces_data;
    let scope_data = scope(&bed, 0);
    let scene = build_scene(&scope_data.xyz_series, traces, false);
    assert_eq!(scene.surfaces.len(), 0);
}

#[test]
fn rolling_xt_math_grid_uses_time_as_vertical_axis() {
    use liveplot::data::math::{MathKind, MathTrace};
    use liveplot::data::scene3d::{build_scene, Axis3DSource, Color3DSource, XyzSeriesBinding};
    use liveplot::panels::MathPanel;

    let mut bed = make_test_bed();
    feed_spec(
        &bed,
        "input",
        &SignalSpec::Constant { v: 1.0 },
        10,
        10.0,
        0.0,
    );
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYZScope;
        s.x_axis.bounds = (-1.0, 1.0);
        s.x_axis.auto_fit = false;
        s.time_window = 0.5;
        s.xyz_series.push(XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef("x".into())),
            y: Axis3DSource::Time,
            z: Axis3DSource::Trace(TraceRef("rolling".into())),
            color: Color3DSource::Z,
            ..Default::default()
        });
    }
    {
        let mp = find_panel_mut::<MathPanel>(&mut bed).unwrap();
        mp.set_math_traces(vec![MathTrace::new(
            TraceRef("rolling".into()),
            MathKind::Formula { expr: "x+t".into() },
        )]);
    }
    steps(&mut bed, 4);

    let traces = &bed.harness.state().traces_data;
    let grid = traces
        .math_grids
        .get(&TraceRef("rolling".into()))
        .expect("x+t should produce an x/t grid");
    assert_eq!(grid.horizontal_axis, liveplot::data::axis1d::GlobalAxis::X);
    assert_eq!(grid.vertical_axis, liveplot::data::axis1d::GlobalAxis::T);
    let scope = scope(&bed, 0);
    let scene = build_scene(&scope.xyz_series, traces, false);
    assert_eq!(scene.surfaces.len(), 1);
    let first = scene.surfaces[0].positions[0];
    assert!((first[0] + 1.0).abs() < 1e-9);
    assert!(first[1] >= 0.0);
    assert!((first[2] - (first[0] + first[1])).abs() < 1e-9);
}

#[test]
fn xy_time_scope_has_fixed_time_x_and_no_spatial_x_axis() {
    use liveplot::data::scene3d::{build_scene_with_time_window, Axis3DSource, XyzSeriesBinding};
    use liveplot::data::scope::AxisType;

    let mut bed = make_test_bed();
    let value_trace = bed.sink.create_trace("value", None);
    bed.sink
        .send_points(
            &value_trace,
            crate::signals::gen(&SignalSpec::sine(1.0), 100, 100.0, 1000.0),
        )
        .unwrap();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYTimeScope;
        s.time_window = 0.5;
        s.x_axis.auto_fit = true;
        s.xyz_series.push(XyzSeriesBinding {
            // Intentionally wrong before enforcement: the scope type owns X.
            x: Axis3DSource::Index,
            y: Axis3DSource::Trace(TraceRef("value".into())),
            z: Axis3DSource::Constant(0.0),
            ..Default::default()
        });
    }
    steps(&mut bed, 4);
    // A later streaming chunk must move the fixed time axis immediately to
    // the newest configured window. Spatial-axis smoothing must not make the
    // time axis lag behind and clip new data at the right edge.
    bed.sink
        .send_points(
            &value_trace,
            crate::signals::gen(&SignalSpec::sine(1.0), 100, 100.0, 1001.0),
        )
        .unwrap();
    steps(&mut bed, 4);

    let scope_data = scope(&bed, 0);
    assert!(matches!(scope_data.x_axis.axis_type, AxisType::Time(_)));
    assert!(matches!(scope_data.xyz_series[0].x, Axis3DSource::Time));
    let latest = 1001.0 + 99.0 / 100.0;
    assert!(
        (scope_data.x_axis.bounds.1 - latest).abs() < 1e-9,
        "XY-time auto-fit should pin the right edge to the newest sample: {:?}",
        scope_data.x_axis.bounds
    );
    assert!(
        ((scope_data.x_axis.bounds.1 - scope_data.x_axis.bounds.0) - 0.5).abs() < 1e-9,
        "XY-time auto-fit should keep the configured fixed time window: {:?}",
        scope_data.x_axis.bounds
    );

    let scene = build_scene_with_time_window(
        &scope_data.xyz_series,
        &bed.harness.state().traces_data,
        false,
        Some(scope_data.time_window),
    );
    assert_eq!(scene.lines.len(), 1);
    assert!(scene.lines[0]
        .positions
        .iter()
        .all(|p| p[0] >= latest - 0.5 - 1e-9));

    let traces = &bed.harness.state().traces_data;
    assert!(!traces.contains_key(&TraceRef("x".into())));
    assert!(traces.contains_key(&TraceRef("y".into())));
    assert!(traces.contains_key(&TraceRef("z".into())));
    assert!(traces.contains_key(&TraceRef("t".into())));

    bed.harness.state_mut().set_x_range((20.0, 21.5));
    assert_eq!(scope(&bed, 0).x_axis.bounds, (20.0, 21.5));
    assert_eq!(scope(&bed, 0).time_window, 1.5);
}

#[test]
fn xyz_demo_style_scopes_arrange_vertically() {
    use liveplot::persistence::{ScopeLayoutDirectionSerde, ScopeLayoutNodeSerde};

    let mut panel = liveplot::LiveplotPanel::default();
    let second = panel.add_scope();
    panel.arrange_scopes_vertical();

    let Some(ScopeLayoutNodeSerde::Linear {
        direction: ScopeLayoutDirectionSerde::Vertical,
        children,
    }) = panel.scope_layout_state()
    else {
        panic!("two demo scopes should be arranged in one vertical layout");
    };
    let pane_ids: Vec<usize> = children
        .iter()
        .filter_map(|child| match child {
            ScopeLayoutNodeSerde::Pane { scope_id } => Some(*scope_id),
            _ => None,
        })
        .collect();
    assert_eq!(pane_ids, vec![0, second]);
}

#[test]
fn xyz_settings_have_no_preset_buttons_or_advanced_row_groups() {
    use egui_kittest::kittest::Queryable;

    let mut bed = make_test_bed();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYZScope;
        s.xyz_series
            .push(liveplot::data::scene3d::XyzSeriesBinding {
                z: liveplot::data::scene3d::Axis3DSource::Trace(
                    liveplot::data::traces::TraceRef::new("z-input"),
                ),
                ..Default::default()
            });
    }
    find_panel_mut::<liveplot::panels::TracesPanel>(&mut bed)
        .unwrap()
        .state_mut()
        .visible = true;
    steps(&mut bed, 3);

    for absent in [
        "Add XYZ series",
        "Add XY-time series",
        "advanced row 1",
        "Label",
    ] {
        assert!(
            bed.harness
                .query_all_by_label_contains(absent)
                .next()
                .is_none(),
            "obsolete XYZ editor control still exists: {absent}"
        );
    }
    assert!(
        bed.harness
            .query_all_by_label_contains("Auto")
            .next()
            .is_some(),
        "XYZ row mode should be a visible Auto/Line/Surface combobox"
    );

    let xy_time_node = bed
        .harness
        .query_all_by_label_contains("XY-time-Scope")
        .next()
        .expect("XY-time scope type selector should exist");
    xy_time_node.click();
    bed.harness.step();
    assert_eq!(scope(&bed, 0).scope_type, ScopeType::XYTimeScope);
    assert!(matches!(
        scope(&bed, 0).xyz_series[0].x,
        liveplot::data::scene3d::Axis3DSource::Time
    ));

    let xyz_node = bed
        .harness
        .query_all_by_label_contains("XYZ-Scope")
        .next()
        .expect("XYZ scope type selector should exist");
    xyz_node.click();
    bed.harness.step();
    assert_eq!(scope(&bed, 0).scope_type, ScopeType::XYZScope);
    assert!(matches!(
        scope(&bed, 0).xyz_series[0].x,
        liveplot::data::scene3d::Axis3DSource::None
    ));

    assert!(
        bed.harness
            .query_all_by_label_contains("Add row")
            .next()
            .is_none(),
        "XYZ rows should be created by the end drop zone like time/XY rows"
    );
}

/// Scalar-colored time traces use a custom per-vertex mesh rather than a
/// single-color `egui_plot::Line`. This pixel regression proves that mesh is
/// actually visible inside the plot; the transparent bounds/input item alone
/// must not be enough to pass.
#[test]
fn scalar_colored_time_trace_pixels_inside_plot() {
    let Some(mut bed) = make_wgpu_test_bed() else {
        return;
    };
    feed_spec(&bed, "sig", &SignalSpec::sine(1.0), 2000, 100.0, 0.0);
    {
        let s = scope_mut(&mut bed, 0);
        s.time_colors.insert(
            TraceRef::new("sig"),
            liveplot::data::scene3d::Color3DSource::Trace(TraceRef::new("sig")),
        );
    }
    steps(&mut bed, 12);
    let rect = scope(&bed, 0).last_plot_screen_rect.expect("plot rect");
    let Ok(img) = bed.harness.render() else {
        eprintln!("scalar color: render() unavailable — skipping");
        return;
    };
    let (x0, y0) = (rect[0] as u32 + 5, rect[1] as u32 + 5);
    let (x1, y1) = (
        (rect[2] as u32).min(img.width() - 5),
        (rect[3] as u32).min(img.height() - 5),
    );
    let mut colored = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = img.get_pixel(x, y).0;
            let mx = *p.iter().max().unwrap() as i32;
            let mn = *p.iter().min().unwrap() as i32;
            if mx - mn > 30 {
                colored += 1;
            }
        }
    }
    assert!(
        colored > 100,
        "scalar-colored trace mesh must be visible, got {colored} colored pixels"
    );
}

#[test]
fn scopes_have_independent_state() {
    let mut bed = make_test_bed();
    bed.harness.state_mut().liveplot_panel.add_scope();
    steps(&mut bed, 2);
    {
        let mut data = bed.harness.state_mut().liveplot_panel.get_data_mut();
        data[1].paused = true;
        data[1].show_legend = false;
    }
    steps(&mut bed, 2);
    let data = scopes(&bed);
    assert!(!data[0].paused && data[1].paused);
}
