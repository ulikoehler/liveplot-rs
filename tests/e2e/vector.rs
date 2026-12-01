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
    assert_eq!(names, ["m[0,0]", "m[0,1]", "m[0,2]", "m[1,0]", "m[1,1]", "m[1,2]"]);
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
    scope.plot_id = Some(egui::Id::new("vec_hide_plot"));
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
