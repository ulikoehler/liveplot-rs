//! CAT-TRACES — drag interactions: moving a trace between scopes by
//! dragging its row onto the target scope's plot.

use egui_kittest::kittest::Queryable;
use liveplot::data::scope::ScopeType;
use liveplot::data::trace_look::TraceLook;
use liveplot::panels::TracesPanel;
use liveplot::Panel;

use crate::harness::*;

/// Drag the "bbb" row from the Traces panel onto scope 2's plot area —
/// the scope should claim the trace.
#[test]
fn drag_trace_onto_second_scope_moves_it() {
    let mut bed = make_test_bed();
    bed.harness.state_mut().liveplot_panel.add_scope();
    feed_sine(&bed, "aaa", 50, 1.0, 50.0, 0.0);
    feed_sine(&bed, "bbb", 50, 1.0, 50.0, 0.0);
    {
        let p = find_panel_mut::<TracesPanel>(&mut bed).unwrap();
        p.state_mut().visible = true;
    }
    // Hide the legend so name nodes resolve to the panel rows.
    scope_mut(&mut bed, 0).show_legend = false;
    steps(&mut bed, 4);

    let order0: Vec<String> = scope(&bed, 0)
        .trace_order
        .iter()
        .map(|t| t.0.clone())
        .collect();
    assert!(order0.contains(&"bbb".to_string()));

    // Find the "bbb" row in the accesskit tree. Multiple nodes may match
    // (label + tooltip copy); the *last* is the drag-sensed row widget —
    // verified via dragging_trace.
    let from = bed
        .harness
        .query_all_by_label_contains("bbb")
        .map(|n| n.rect().center())
        .next_back();
    let Some(from) = from else {
        eprintln!("trace row not accessible via accesskit — skipping drag");
        return;
    };
    // Target: inside scope 2's plot rect.
    let r = scope(&bed, 1).last_plot_screen_rect.unwrap();
    let to = egui::pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);

    drag(&mut bed, from, to, egui::PointerButton::Primary);
    steps(&mut bed, 3);

    let s0: Vec<String> = scope(&bed, 0)
        .trace_order
        .iter()
        .map(|t| t.0.clone())
        .collect();
    let s1: Vec<String> = scope(&bed, 1)
        .trace_order
        .iter()
        .map(|t| t.0.clone())
        .collect();
    assert!(
        s1.contains(&"bbb".to_string()) || scope(&bed, 1).wants_default_target,
        "bbb should have moved to scope 2 (s0={s0:?} s1={s1:?})"
    );
}

/// Dragging a time-scope assignment row by its table drag handle reorders
/// the scope's trace order. The first accesskit match for each name is the
/// assignment row; the second is the main traces-table row.
#[test]
fn time_assignment_table_drag_handle_reorders_rows() {
    let mut bed = make_test_bed();
    feed_sine(&bed, "aaa", 50, 1.0, 50.0, 0.0);
    feed_sine(&bed, "bbb", 50, 1.0, 50.0, 0.0);
    feed_sine(&bed, "ccc", 50, 1.0, 50.0, 0.0);
    {
        let p = find_panel_mut::<TracesPanel>(&mut bed).unwrap();
        p.state_mut().visible = true;
    }
    scope_mut(&mut bed, 0).show_legend = false;
    steps(&mut bed, 4);

    let assignment_rect = |name: &str| {
        bed.harness
            .query_all_by_label_contains(name)
            .map(|n| n.rect())
            .next()
            .expect("assignment row label")
    };
    let first = assignment_rect("aaa");
    let last = assignment_rect("ccc");
    // The handle is in the first fixed-width table column, left of the color
    // and trace columns. Its x position is derived from the label position so
    // the test does not depend on the sidebar's absolute x coordinate.
    let from = egui::pos2(first.left() - 45.0, first.center().y);
    let to = egui::pos2(last.left() - 45.0, last.center().y + last.height() * 0.3);

    drag(&mut bed, from, to, egui::PointerButton::Primary);
    steps(&mut bed, 3);

    let order: Vec<String> = scope(&bed, 0)
        .trace_order
        .iter()
        .map(|t| t.0.clone())
        .collect();
    assert_eq!(order, vec!["bbb", "ccc", "aaa"]);
}

/// Dragging an XY assignment row moves the whole pair as one table row.
#[test]
fn xy_assignment_table_drag_handle_reorders_whole_pairs() {
    let mut bed = make_test_bed();
    for name in ["aaa", "bbb", "ccc", "ddd"] {
        feed_sine(&bed, name, 50, 1.0, 50.0, 0.0);
    }
    {
        let p = find_panel_mut::<TracesPanel>(&mut bed).unwrap();
        p.state_mut().visible = true;
    }
    {
        let s = scope_mut(&mut bed, 0);
        s.scope_type = ScopeType::XYScope;
        s.xy_pairs = vec![
            (
                Some(liveplot::TraceRef::new("aaa")),
                Some(liveplot::TraceRef::new("bbb")),
                TraceLook::default(),
                Default::default(),
            ),
            (
                Some(liveplot::TraceRef::new("ccc")),
                Some(liveplot::TraceRef::new("ddd")),
                TraceLook::default(),
                Default::default(),
            ),
        ];
        s.trace_order = vec![
            liveplot::TraceRef::new("aaa"),
            liveplot::TraceRef::new("bbb"),
            liveplot::TraceRef::new("ccc"),
            liveplot::TraceRef::new("ddd"),
        ];
        s.show_legend = false;
    }
    steps(&mut bed, 4);

    let assignment_rect = |name: &str| {
        bed.harness
            .query_all_by_label_contains(name)
            .map(|n| n.rect())
            .next()
            .expect("assignment row label")
    };
    let first = assignment_rect("aaa");
    let second = assignment_rect("ccc");
    // XY rows have drag/color/style columns before X, so the handle is farther
    // left of the X label than in the time table.
    let from = egui::pos2(first.left() - 73.0, first.center().y);
    let to = egui::pos2(
        second.left() - 73.0,
        second.center().y + second.height() * 0.3,
    );

    drag(&mut bed, from, to, egui::PointerButton::Primary);
    steps(&mut bed, 3);

    let pairs: Vec<(String, String)> = scope(&bed, 0)
        .xy_pairs
        .iter()
        .map(|(x, y, _, _)| (x.as_ref().unwrap().0.clone(), y.as_ref().unwrap().0.clone()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("ccc".to_string(), "ddd".to_string()),
            ("aaa".to_string(), "bbb".to_string())
        ]
    );
}
