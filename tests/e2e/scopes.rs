//! CAT-SCP / CAT-XY — multi-scope management and XY plotting.

use liveplot::data::scope::{ScopeData, ScopeType};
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
        s.view_x_trace = true;
        s.view_y_trace = true;
    }
    steps(&mut bed, 3);

    let traces = &bed.harness.state().traces_data;
    let x = traces
        .get_points(&TraceRef("x-View".into()), false)
        .expect("x view trace should exist");
    assert_eq!(x.len(), 512);
    assert_eq!(x[0], [10.0, 10.0]);
    assert_eq!(*x.back().unwrap(), [20.0, 20.0]);
    let y = traces
        .get_points(&TraceRef("y-View".into()), false)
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
        .get_points(&TraceRef("x-View".into()), false)
        .unwrap();
    assert_eq!(x[0], [0.0, 0.0]);
    assert_eq!(*x.back().unwrap(), [1.0, 1.0]);

    // Switching one flag off removes only that trace.
    scope_mut(&mut bed, 0).view_x_trace = false;
    steps(&mut bed, 2);
    let traces = &bed.harness.state().traces_data;
    assert!(!traces.contains_key(&TraceRef("x-View".into())));
    assert!(traces.contains_key(&TraceRef("y-View".into())));
}

#[test]
fn view_trace_flags_roundtrip_serde() {
    use liveplot::persistence::ScopeStateSerde;

    let mut bed = make_test_bed();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYScope;
        s.view_x_trace = true;
        s.view_y_trace = true;
    }
    let state = ScopeStateSerde::from(scope(&bed, 0));
    assert!(state.view_x_trace && state.view_y_trace);

    let mut restored = ScopeData::default();
    state.apply_to(&mut restored);
    assert!(restored.view_x_trace && restored.view_y_trace);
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
        s.view_x_trace = true;
    }
    {
        let mp = find_panel_mut::<MathPanel>(&mut bed).unwrap();
        mp.set_math_traces(vec![
            MathTrace::new(
                TraceRef("dbl".into()),
                MathKind::Formula {
                    expr: "2*{x-View}".into(),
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
        s.view_x_trace = true;
        s.view_y_trace = true;
        s.view_z_trace = true;
    }
    steps(&mut bed, 3);

    let traces = &bed.harness.state().traces_data;
    for (name, lo, hi) in [
        ("x-XYZView", -2.0, 4.0),
        ("y-XYZView", 10.0, 20.0),
        ("z-XYZView", -1.0, 1.0),
    ] {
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
        s.view_time_trace = true;
    }
    steps(&mut bed, 4);

    let pts = bed
        .harness
        .state()
        .traces_data
        .get_points(&TraceRef("t-TView".into()), false)
        .expect("time view trace should exist");
    assert_eq!(pts.len(), 512);
    let latest = 1000.0 + 99.0 / 100.0;
    assert!((pts[0][0] - (latest - 0.5)).abs() < 1e-6);
    assert!((pts.back().unwrap()[0] - latest).abs() < 1e-6);
    assert_eq!(pts[0][0], pts[0][1]);
}

#[test]
fn xyz_and_time_view_flags_roundtrip_serde() {
    use liveplot::persistence::ScopeStateSerde;

    let mut bed = make_test_bed();
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYZScope;
        s.view_z_trace = true;
        s.view_time_trace = true;
    }
    let state = ScopeStateSerde::from(scope(&bed, 0));
    assert!(state.view_z_trace && state.view_time_trace);

    let mut restored = ScopeData::default();
    state.apply_to(&mut restored);
    assert!(restored.view_z_trace && restored.view_time_trace);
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
        s.view_x_trace = true;
        s.xyz_series.push(XyzSeriesBinding {
            x: Axis3DSource::Trace(TraceRef("x-Math3D".into())),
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
                expr: "sin({x-Math3D})".into(),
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
