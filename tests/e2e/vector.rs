//! CAT-VEC — vector/matrix trace declaration and element ingestion.

use liveplot::data::data::{LivePlotData, LivePlotRequests};
use liveplot::data::scope::ScopeData;
use liveplot::data::traces::{TraceRef, TracesCollection};
use liveplot::data::vector::VectorShape;
use liveplot::panels::scope_legend::trace_item_id;
use liveplot::panels::TracesPanel;

use crate::harness::*;

fn registry(bed: &TestBed) -> &liveplot::data::vector::VectorRegistry {
    &bed.harness.state().traces_data.vectors
}

fn make_live<'a>(
    scopes: Vec<&'a mut ScopeData>,
    traces: &'a mut TracesCollection,
    requests: &'a mut LivePlotRequests,
) -> LivePlotData<'a> {
    LivePlotData {
        scope_data: scopes,
        traces,
        pending_requests: requests,
        event_ctrl: None,
        settings_changed: false,
    }
}

#[test]
fn vector_declaration_groups_elements() {
    let mut bed = make_test_bed();
    let v = bed.sink.create_vector_trace("pos", 3, None);
    steps(&mut bed, 3);

    let group = registry(&bed).group(&TraceRef::new("pos")).unwrap();
    assert_eq!(group.elements.len(), 3);
    assert_eq!(group.elements[1].as_str(), "pos[1]");
    assert!(registry(&bed).is_element(&TraceRef::new("pos[0]")));
    assert!(!registry(&bed).is_element(&TraceRef::new("pos[9]")));
    // Element traces registered as ordinary traces.
    for el in &v.elements {
        assert!(bed
            .harness
            .state()
            .traces_data
            .contains_key(&TraceRef::new(el.name.clone())));
    }
}

#[test]
fn send_vector_point_fans_out_in_order() {
    let mut bed = make_test_bed();
    let v = bed.sink.create_vector_trace("pos", 4, None);
    bed.sink
        .send_vector_point(&v, 1.0, &[10.0, 20.0, 30.0, 40.0])
        .unwrap();
    steps(&mut bed, 3);

    let y = |i: usize| {
        bed.harness
            .state()
            .traces_data
            .get_points(&TraceRef::new(format!("pos[{i}]")), false)
            .unwrap()
            .back()
            .copied()
            .unwrap()
    };
    assert_eq!(y(0), [1.0, 10.0]);
    assert_eq!(y(3), [1.0, 40.0]);
}

#[test]
fn matrix_declaration_names_row_major() {
    let mut bed = make_test_bed();
    let _m = bed.sink.create_matrix_trace("m", 2, 3, None);
    steps(&mut bed, 3);

    let group = registry(&bed).group(&TraceRef::new("m")).unwrap();
    let names: Vec<&str> = group.elements.iter().map(|t| t.as_str()).collect();
    assert_eq!(
        names,
        ["m[0,0]", "m[0,1]", "m[0,2]", "m[1,0]", "m[1,1]", "m[1,2]"]
    );
}

#[test]
fn undeclared_element_names_stay_plain() {
    let mut bed = make_test_bed();
    feed_sine(&bed, "pos[3]", 100, 1.0, 100.0, 0.0);
    steps(&mut bed, 3);

    assert!(registry(&bed).group(&TraceRef::new("pos")).is_none());
    assert!(!registry(&bed).is_element(&TraceRef::new("pos[3]")));
}

#[test]
fn unregister_vector_keeps_elements() {
    let mut bed = make_test_bed();
    let v = bed.sink.create_vector_trace("pos", 2, None);
    bed.sink.send_vector_point(&v, 0.0, &[1.0, 2.0]).unwrap();
    bed.sink.unregister_vector("pos");
    steps(&mut bed, 3);

    assert!(registry(&bed).group(&TraceRef::new("pos")).is_none());
    assert!(!registry(&bed).is_element(&TraceRef::new("pos[0]")));
    // Element traces still exist with their data.
    let pts = bed
        .harness
        .state()
        .traces_data
        .get_points(&TraceRef::new("pos[0]"), false)
        .unwrap();
    assert_eq!(pts.len(), 1);
}

#[test]
fn group_hide_all_writes_legend_state() {
    let mut traces = TracesCollection::default();
    traces.vectors.declare("pos", VectorShape::Vector(3));
    let elements = traces
        .vectors
        .group(&TraceRef::new("pos"))
        .unwrap()
        .elements
        .clone();
    for el in &elements {
        traces.get_trace_or_new(el);
    }
    let mut scope = ScopeData::default();
    scope.plot_id = Some(egui::Id::unique("vec_hide_plot"));
    let mut requests = LivePlotRequests::default();
    let ctx = egui::Context::default();

    {
        let mut live = make_live(vec![&mut scope], &mut traces, &mut requests);
        TracesPanel::set_group_hidden(&ctx, &mut live, &elements, true);
    }
    for el in &elements {
        // legend_hidden_items drives both the volcano path and
        // observability; PlotMemory only exists after a real render so
        // it can't be exercised without a harness.
        assert!(
            scope.legend_hidden_items.contains(&trace_item_id(el)),
            "{el} not hidden"
        );
    }

    {
        let mut live = make_live(vec![&mut scope], &mut traces, &mut requests);
        TracesPanel::set_group_hidden(&ctx, &mut live, &elements, false);
    }
    for el in &elements {
        assert!(!scope.legend_hidden_items.contains(&trace_item_id(el)));
    }
}

#[test]
fn group_recolor_fans_out_over_palette() {
    let mut traces = TracesCollection::default();
    traces.vectors.declare("pos", VectorShape::Vector(3));
    let elements = traces
        .vectors
        .group(&TraceRef::new("pos"))
        .unwrap()
        .elements
        .clone();
    for el in &elements {
        traces.get_trace_or_new(el);
    }

    traces.recolor_group(&elements);

    let palette = liveplot::color_scheme::global_palette();
    for (i, el) in elements.iter().enumerate() {
        let c = traces.get_trace(el).unwrap().look.color;
        assert_eq!(c, palette[i % palette.len()], "{el} wrong palette slot");
    }
}

#[test]
fn collapse_state_lives_on_panel() {
    let mut panel = TracesPanel::default();
    let base = TraceRef::new("pos");
    assert!(!panel.collapsed_groups.contains(&base));
    panel.collapse_group(&base);
    assert!(panel.collapsed_groups.contains(&base));
    panel.expand_group(&base);
    assert!(!panel.collapsed_groups.contains(&base));
}

#[test]
fn declared_elements_count_as_pending() {
    let mut traces = TracesCollection::default();
    traces.vectors.declare("pos", VectorShape::Vector(4));
    // No data sent yet — declared element names still count as pending so
    // scope assignments made by a split survive until data arrives.
    assert!(traces.is_pending(&TraceRef::new("pos[0]")));
    assert!(traces.is_pending(&TraceRef::new("pos[3]")));
    assert!(!traces.is_pending(&TraceRef::new("pos[4]")));
    assert!(!traces.is_pending(&TraceRef::new("other[0]")));
}

#[test]
fn split_vector_groups_tabs_assigns_element_i_per_scope() {
    let mut traces = TracesCollection::default();
    traces.vectors.declare("a", VectorShape::Vector(3));
    traces.vectors.declare("b", VectorShape::Vector(3));
    for base in ["a", "b"] {
        for i in 0..3 {
            traces.get_trace_or_new(&TraceRef::new(format!("{base}[{i}]")));
        }
    }

    let mut panel = liveplot::panels::LiveplotPanel::default();
    let ids = panel.split_vector_groups(
        &[TraceRef::new("a"), TraceRef::new("b")],
        liveplot::data::data::SplitLayout::Tabs,
        false,
        &traces,
    );
    assert_eq!(ids.len(), 3);

    let scopes = panel.get_data();
    assert_eq!(scopes.len(), 4); // original + 3 split scopes
    for (i, id) in ids.iter().enumerate() {
        let scope = scopes.iter().find(|s| s.id == *id).unwrap();
        let expected = vec![
            TraceRef::new(format!("a[{i}]")),
            TraceRef::new(format!("b[{i}]")),
        ];
        assert_eq!(scope.trace_order, expected, "scope {id} wrong elements");
        assert_eq!(scope.name, format!("elem {i}"));
    }
}

#[test]
fn split_single_group_names_scopes_after_elements() {
    let mut traces = TracesCollection::default();
    traces.vectors.declare("pos", VectorShape::Vector(2));
    let mut panel = liveplot::panels::LiveplotPanel::default();
    let ids = panel.split_vector_groups(
        &[TraceRef::new("pos")],
        liveplot::data::data::SplitLayout::Tabs,
        false,
        &traces,
    );
    assert_eq!(ids.len(), 2);
    let scopes = panel.get_data();
    let names: Vec<&str> = scopes
        .iter()
        .filter(|s| ids.contains(&s.id))
        .map(|s| s.name.as_str())
        .collect();
    assert!(names.contains(&"pos[0]"));
    assert!(names.contains(&"pos[1]"));
}

#[test]
fn split_remove_from_original_clears_existing_scopes() {
    let mut traces = TracesCollection::default();
    traces.vectors.declare("a", VectorShape::Vector(2));
    for i in 0..2 {
        traces.get_trace_or_new(&TraceRef::new(format!("a[{i}]")));
    }
    let mut panel = liveplot::panels::LiveplotPanel::default();
    // Original scope holds the whole vector.
    panel.get_data_mut()[0].assign_new_traces(
        vec![
            TraceRef::new("a[0]"),
            TraceRef::new("a[1]"),
            TraceRef::new("plain"),
        ],
        &traces,
    );

    panel.split_vector_groups(
        &[TraceRef::new("a")],
        liveplot::data::data::SplitLayout::Grid,
        true,
        &traces,
    );

    let original = &panel.get_data()[0];
    assert_eq!(original.trace_order, vec![TraceRef::new("plain")]);
}

#[test]
fn split_layout_serde_shape() {
    let mut traces = TracesCollection::default();
    traces.vectors.declare("a", VectorShape::Vector(4));

    // Tabs: root Tabs gains one nested Tabs node holding the 4 panes.
    let mut panel = liveplot::panels::LiveplotPanel::default();
    panel.split_vector_groups(
        &[TraceRef::new("a")],
        liveplot::data::data::SplitLayout::Tabs,
        false,
        &traces,
    );
    let layout = panel.scope_layout_state().unwrap();
    let liveplot::persistence::ScopeLayoutNodeSerde::Tabs { children, .. } = layout else {
        panic!("expected root Tabs");
    };
    let nested = children
        .iter()
        .find(|c| matches!(c, liveplot::persistence::ScopeLayoutNodeSerde::Tabs { .. }));
    let Some(liveplot::persistence::ScopeLayoutNodeSerde::Tabs {
        children: panes, ..
    }) = nested
    else {
        panic!("expected nested split Tabs");
    };
    assert_eq!(panes.len(), 4);

    // Grid: root Tabs gains a vertical Linear of horizontal Linear rows.
    let mut panel = liveplot::panels::LiveplotPanel::default();
    panel.split_vector_groups(
        &[TraceRef::new("a")],
        liveplot::data::data::SplitLayout::Grid,
        false,
        &traces,
    );
    let layout = panel.scope_layout_state().unwrap();
    let liveplot::persistence::ScopeLayoutNodeSerde::Tabs { children, .. } = layout else {
        panic!("expected root Tabs");
    };
    let grid = children.iter().find(|c| {
        matches!(
            c,
            liveplot::persistence::ScopeLayoutNodeSerde::Linear { .. }
        )
    });
    let Some(liveplot::persistence::ScopeLayoutNodeSerde::Linear {
        direction,
        children: rows,
    }) = grid
    else {
        panic!("expected vertical Linear grid");
    };
    assert_eq!(
        direction,
        &liveplot::persistence::ScopeLayoutDirectionSerde::Vertical
    );
    assert_eq!(rows.len(), 2); // 4 elements → 2×2
}

#[test]
fn auto_pair_vector_elements_pairs_by_declared_index() {
    use liveplot::data::scope::ScopeType;

    let mut traces = TracesCollection::default();
    traces.vectors.declare("x", VectorShape::Vector(3));
    traces.vectors.declare("y", VectorShape::Vector(3));
    for base in ["x", "y"] {
        for i in 0..3 {
            traces.get_trace_or_new(&TraceRef::new(format!("{base}[{i}]")));
        }
    }
    let mut scope = ScopeData::default();
    scope.scope_type = ScopeType::XYScope;
    // Deliberately interleaved order — pairing must follow declared index.
    scope.trace_order = vec![
        TraceRef::new("x[0]"),
        TraceRef::new("x[2]"),
        TraceRef::new("y[0]"),
        TraceRef::new("y[1]"),
        TraceRef::new("y[2]"),
        TraceRef::new("x[1]"),
    ];

    let n = scope.auto_pair_vector_elements(&traces);
    assert_eq!(n, 3);
    let pairs: Vec<(String, String)> = scope
        .xy_pairs
        .iter()
        .map(|(x, y, _, _)| (x.as_ref().unwrap().0.clone(), y.as_ref().unwrap().0.clone()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("x[0]".to_string(), "y[0]".to_string()),
            ("x[1]".to_string(), "y[1]".to_string()),
            ("x[2]".to_string(), "y[2]".to_string()),
        ]
    );
}

#[test]
fn auto_pair_ignores_undeclared_and_single_group() {
    use liveplot::data::scope::ScopeType;

    let mut traces = TracesCollection::default();
    traces.vectors.declare("x", VectorShape::Vector(2));
    for i in 0..2 {
        traces.get_trace_or_new(&TraceRef::new(format!("x[{i}]")));
    }
    traces.get_trace_or_new(&TraceRef::new("plain"));

    // Only one declared group → nothing to pair.
    let mut scope = ScopeData::default();
    scope.scope_type = ScopeType::XYScope;
    scope.trace_order = vec![
        TraceRef::new("x[0]"),
        TraceRef::new("x[1]"),
        TraceRef::new("plain"),
    ];
    assert_eq!(scope.auto_pair_vector_elements(&traces), 0);
    assert!(scope.xy_pairs.is_empty());

    // Time scopes never auto-pair.
    let mut scope = ScopeData::default();
    scope.trace_order = vec![TraceRef::new("x[0]"), TraceRef::new("x[1]")];
    assert_eq!(scope.auto_pair_vector_elements(&traces), 0);
}

#[test]
fn vector_groups_serde_roundtrip() {
    use liveplot::persistence::{state_from_json, state_to_json, AppStateSerde};

    let mut state = AppStateSerde::default();
    state.vectors = vec![
        liveplot::persistence::VectorGroupSerde {
            base: "pos".to_string(),
            shape: VectorShape::Vector(7),
        },
        liveplot::persistence::VectorGroupSerde {
            base: "m".to_string(),
            shape: VectorShape::Matrix { rows: 2, cols: 3 },
        },
    ];
    state.collapsed_vector_groups = vec!["pos".to_string()];

    let json = state_to_json(&state).unwrap();
    let back = state_from_json(&json).unwrap();
    assert_eq!(back.vectors.len(), 2);
    assert_eq!(back.vectors[0].base, "pos");
    assert_eq!(back.vectors[0].shape, VectorShape::Vector(7));
    assert_eq!(
        back.vectors[1].shape,
        VectorShape::Matrix { rows: 2, cols: 3 }
    );
    assert_eq!(back.collapsed_vector_groups, vec!["pos".to_string()]);

    // Old saves without the fields still load.
    let legacy = r#"{"panels":[],"traces_style":[],"thresholds":[],"triggers":[]}"#;
    let back = state_from_json(legacy).unwrap();
    assert!(back.vectors.is_empty());
    assert!(back.collapsed_vector_groups.is_empty());
}
