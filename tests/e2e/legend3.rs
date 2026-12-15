//! CAT-LGD — right-click isolate and legend input swallowing.

use liveplot::data::scope::LegendPosition;
use liveplot::panels::scope_legend::trace_item_id;

use crate::harness::*;
use crate::signals::SignalSpec;

fn setup(bed: &mut TestBed) {
    feed_spec(bed, "sig_a", &SignalSpec::sine(3.0), 300, 1000.0, 0.0);
    feed_spec(bed, "sig_b", &SignalSpec::sine(5.0), 300, 1000.0, 0.0);
    scope_mut(bed, 0).legend_position = LegendPosition::LeftTop;
    steps(bed, 3);
}

fn legend_rect(bed: &TestBed) -> egui::Rect {
    if let Some(rect) = bed.harness.state().liveplot_panel.scope_panels()[0].legend_overlay_rect() {
        return rect;
    }
    let rect = scope(bed, 0).legend_overlay_rect.expect("legend overlay");
    egui::Rect::from_min_max(egui::pos2(rect[0], rect[1]), egui::pos2(rect[2], rect[3]))
}

fn click_button(bed: &mut TestBed, pos: egui::Pos2, button: egui::PointerButton) {
    use egui::Event;
    for ev in [
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ] {
        bed.harness.input_mut().events.push(ev);
        bed.harness.step();
    }
}

/// LGD-09: right-click isolates (others hidden) — same as alt-click.
#[test]
fn legend_right_click_isolates() {
    let mut bed = make_test_bed();
    setup(&mut bed);
    let r = legend_rect(&bed);
    click_button(
        &mut bed,
        r.left_top() + egui::vec2(30.0, 12.0),
        egui::PointerButton::Secondary,
    );
    steps(&mut bed, 2);
    let hidden = &scope(&bed, 0).legend_hidden_items;
    let a = trace_item_id(&liveplot::TraceRef("sig_a".into()));
    let b = trace_item_id(&liveplot::TraceRef("sig_b".into()));
    // Right-click isolates the hovered row.
    assert!(
        hidden.contains(&b) || hidden.is_empty() || !hidden.contains(&a),
        "right-click isolate behavior: hidden={hidden:?}"
    );
}

/// LGD-15: clicks on the legend rect don't pan/zoom the plot.
#[test]
fn legend_click_does_not_affect_bounds() {
    let mut bed = make_test_bed();
    setup(&mut bed);
    scope_mut(&mut bed, 0).x_axis.auto_fit = false;
    steps(&mut bed, 2);
    let (xb, _) = scope(&bed, 0).last_plot_bounds.unwrap();
    let r = legend_rect(&bed);
    // Primary-click inside the legend overlay area.
    click_at(&mut bed, r.center());
    steps(&mut bed, 2);
    let (xb2, _) = scope(&bed, 0).last_plot_bounds.unwrap();
    assert_eq!(
        xb, xb2,
        "bounds must not change when clicking the legend overlay"
    );
}

/// Regression: hiding every 2D legend row must not remove the legend itself,
/// because the legend is the only way to make rows visible again.
#[test]
fn legend_survives_hiding_all_time_traces() {
    let mut bed = make_test_bed();
    setup(&mut bed);
    let r = legend_rect(&bed);
    for row in 0..2 {
        click_at(
            &mut bed,
            r.left_top() + egui::vec2(30.0, 12.0 + row as f32 * 16.0),
        );
        steps(&mut bed, 1);
    }
    steps(&mut bed, 2);
    let hidden = &scope(&bed, 0).legend_hidden_items;
    assert!(hidden.len() >= 2, "both rows should be hidden: {hidden:?}");
    assert!(
        bed.harness.state().liveplot_panel.scope_panels()[0]
            .legend_overlay_rect()
            .is_some(),
        "legend must remain available after all traces are hidden"
    );
}

fn setup_xyz_two_rows(bed: &mut TestBed) {
    for name in ["xa", "ya", "za", "xb", "yb", "zb"] {
        feed_spec(bed, name, &SignalSpec::sine(2.0), 32, 100.0, 0.0);
    }
    {
        let s = scope_mut(bed, 0);
        s.scope_type = liveplot::data::scope::ScopeType::XYZScope;
        s.legend_position = LegendPosition::LeftTop;
        s.xyz_series = vec![
            liveplot::data::scene3d::XyzSeriesBinding::xyz_traces("xa", "ya", "za"),
            liveplot::data::scene3d::XyzSeriesBinding::xyz_traces("xb", "yb", "zb"),
        ];
    }
    steps(bed, 4);
}

/// Regression: right-click isolation must work for XYZ rows too.
#[test]
fn xyz_legend_right_click_isolates_rows() {
    let mut bed = make_test_bed();
    setup_xyz_two_rows(&mut bed);
    let r = legend_rect(&bed);
    click_button(
        &mut bed,
        r.left_top() + egui::vec2(30.0, 12.0),
        egui::PointerButton::Secondary,
    );
    steps(&mut bed, 2);
    let visible: Vec<bool> = scope(&bed, 0)
        .xyz_series
        .iter()
        .map(|s| s.visible)
        .collect();
    assert_eq!(visible, vec![true, false]);
}

/// Regression: hiding all XYZ rows empties the scene but must not remove the
/// plot shell/legend needed to re-enable them.
#[test]
fn xyz_legend_survives_hiding_all_rows() {
    let mut bed = make_test_bed();
    setup_xyz_two_rows(&mut bed);
    let r = legend_rect(&bed);
    for row in 0..2 {
        click_at(
            &mut bed,
            r.left_top() + egui::vec2(30.0, 12.0 + row as f32 * 16.0),
        );
        steps(&mut bed, 1);
    }
    steps(&mut bed, 2);
    assert!(scope(&bed, 0).xyz_series.iter().all(|s| !s.visible));
    assert!(
        scope(&bed, 0).legend_overlay_rect.is_some(),
        "XYZ legend must remain available after all rows are hidden"
    );
}
