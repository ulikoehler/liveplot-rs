//! Shared e2e harness: builds a `LivePlotPanel` inside an `egui_kittest`
//! `Harness` and feeds it synthetic trace data through the public sink API.

use liveplot::data::scope::ScopeData;
use liveplot::panels::Panel;
use liveplot::{channel_plot, LivePlotPanel, PlotSink};

use crate::signals::{gen, SignalSpec};

pub const W: f32 = 1200.0;
pub const H: f32 = 800.0;

pub struct TestBed {
    pub harness: egui_kittest::Harness<'static, LivePlotPanel>,
    pub sink: PlotSink,
}

pub fn make_test_bed() -> TestBed {
    make_test_bed_with(egui::vec2(W, H))
}

/// Optional wgpu-backed test bed for pixel-level rendering regressions.
/// Returns `None` when no GPU adapter is available on the host.
pub fn make_wgpu_test_bed() -> Option<TestBed> {
    let (sink, rx) = channel_plot();
    let panel = LivePlotPanel::new(rx);
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        egui_kittest::Harness::builder()
            .with_size(egui::vec2(W, H))
            .wgpu()
            .with_context_setup(|ctx| {
                liveplot::icons::initialize(ctx);
            })
            .with_accessibility_check(false)
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                move |ui, panel| {
                    panel.apply_controllers_embedded(ui.ctx());
                    panel.update(ui);
                },
                panel,
            )
    }));
    match built {
        Ok(mut harness) => {
            harness.step();
            Some(TestBed { harness, sink })
        }
        Err(_) => {
            eprintln!("wgpu test bed: no adapter — skipping pixel check");
            None
        }
    }
}

pub fn make_test_bed_with(size: egui::Vec2) -> TestBed {
    let (sink, rx) = channel_plot();
    let panel = LivePlotPanel::new(rx);
    let mut harness = egui_kittest::Harness::builder()
        .with_size(size)
        // Font setup must happen before the first pass — the builder runs
        // one frame immediately.
        .with_context_setup(|ctx| {
            liveplot::icons::initialize(ctx);
        })
        // Several scope toolbar widgets (sliders, drag values) have no
        // accessible name today — that's tracked as a follow-up (CAT-A11Y),
        // not an e2e failure condition.
        .with_accessibility_check(false)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            move |ui, panel| {
                // Embedders' real pattern: apply external controllers
                // (no-op when none are attached) then render. Hotkeys are
                // handled inside `update`.
                panel.apply_controllers_embedded(ui.ctx());
                panel.update(ui);
            },
            panel,
        );
    harness.step();
    TestBed { harness, sink }
}

/// App-level harness: runs the full `LivePlotApp` (eframe::App), so
/// postprocess logic — event emission, save/load state, screenshot
/// capture routing — is covered too.
pub struct AppBed {
    pub harness: egui_kittest::Harness<'static, liveplot::LivePlotApp>,
    pub sink: PlotSink,
}

pub fn make_app_bed() -> AppBed {
    let (sink, rx) = channel_plot();
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(W, H))
        .with_context_setup(|ctx| {
            liveplot::icons::initialize(ctx);
        })
        .with_accessibility_check(false)
        .with_step_dt(1.0 / 60.0)
        .build_eframe(move |_cc| liveplot::LivePlotApp::new(rx));
    harness.step();
    AppBed { harness, sink }
}

// ── Steps ───────────────────────────────────────────────────────────────────

pub fn steps(bed: &mut TestBed, n: usize) {
    for _ in 0..n {
        bed.harness.step();
    }
}

/// Step until `frames_rendered` exceeds `prev` or `timeout` elapses —
/// the wait shape for "the surface kept rendering after X" tests.
/// Harness steps are wall-clock-instant, so a busy render worker (GPU
/// contention under parallel tests) needs real sleeps to make
/// progress — plain `steps(n)` can starve it forever.
/// Returns `true` when a new frame landed.
#[cfg(feature = "volcano")]
pub fn wait_for_frame(
    bed: &mut TestBed,
    idx: usize,
    prev: u64,
    timeout: std::time::Duration,
) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        bed.harness.step();
        let now = scope(bed, idx)
            .volcano_surface
            .as_ref()
            .map(|s| s.frames_rendered)
            .unwrap_or(prev);
        if now > prev {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

// ── Feeding ─────────────────────────────────────────────────────────────────

pub fn feed_spec(bed: &TestBed, name: &str, spec: &SignalSpec, n: usize, fs: f64, t0: f64) {
    let trace = bed.sink.create_trace(name, None);
    bed.sink.send_points(&trace, gen(spec, n, fs, t0)).unwrap();
}

pub fn feed_sine(bed: &TestBed, name: &str, n: usize, freq: f64, fs: f64, t0: f64) {
    feed_spec(bed, name, &SignalSpec::sine(freq), n, fs, t0);
}

pub fn feed_n_traces(bed: &TestBed, count: usize, n: usize, fs: f64) {
    for i in 0..count {
        feed_spec(
            bed,
            &format!("sig_{i:03}"),
            &SignalSpec::SumOfSines(vec![(1.0 + i as f64, 1.0)]),
            n,
            fs,
            0.0,
        );
    }
}

// ── State accessors ─────────────────────────────────────────────────────────

pub fn scopes(bed: &TestBed) -> Vec<&ScopeData> {
    bed.harness.state().liveplot_panel.get_data()
}

pub fn scope(bed: &TestBed, idx: usize) -> &ScopeData {
    let data = scopes(bed);
    data[idx]
}

pub fn scope_mut(bed: &mut TestBed, idx: usize) -> &mut ScopeData {
    bed.harness
        .state_mut()
        .liveplot_panel
        .get_data_mut()
        .remove(idx)
}

/// Find a panel of type `T` in any dock list.
pub fn find_panel<T: liveplot::Panel + 'static>(bed: &TestBed) -> Option<&T> {
    for p in bed
        .harness
        .state()
        .left_side_panels
        .iter()
        .chain(bed.harness.state().right_side_panels.iter())
        .chain(bed.harness.state().bottom_panels.iter())
        .chain(bed.harness.state().detached_panels.iter())
        .chain(bed.harness.state().empty_panels.iter())
    {
        if let Some(t) = p.downcast_ref::<T>() {
            return Some(t);
        }
    }
    None
}

pub fn find_panel_mut<T: liveplot::Panel + 'static>(bed: &mut TestBed) -> Option<&mut T> {
    let panel = bed.harness.state_mut();
    for p in panel
        .left_side_panels
        .iter_mut()
        .chain(panel.right_side_panels.iter_mut())
        .chain(panel.bottom_panels.iter_mut())
        .chain(panel.detached_panels.iter_mut())
        .chain(panel.empty_panels.iter_mut())
    {
        if let Some(t) = p.downcast_mut::<T>() {
            return Some(t);
        }
    }
    None
}

pub fn panel_visible<T: 'static + Panel>(bed: &TestBed) -> bool {
    find_panel::<T>(bed).is_some_and(|p| p.state().visible)
}

// ── Input helpers ───────────────────────────────────────────────────────────

/// Click whatever node label-contains `label`. Panics if there is no match.
#[allow(dead_code)]
pub fn click_label_contains(bed: &mut TestBed, label: &str) {
    use egui_kittest::kittest::Queryable;
    let node = bed
        .harness
        .get_all_by_label_contains(label)
        .next()
        .unwrap_or_else(|| panic!("no node label-containing {label:?}"));
    node.click();
    bed.harness.step();
}

/// Simulate a primary click at a raw screen position (for painted widgets
/// like legend rows that have no accesskit node).
pub fn click_at(bed: &mut TestBed, pos: egui::Pos2) {
    use egui::Event;
    let events = vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    for ev in events {
        bed.harness.input_mut().events.push(ev);
        bed.harness.step();
    }
}

/// Plot widget rect `[l,t,r,b]` of scope `idx` — includes margins.
pub fn plot_rect(bed: &TestBed, idx: usize) -> egui::Rect {
    let r = scope(bed, idx).last_plot_screen_rect.expect("plot rect");
    egui::Rect::from_min_max(egui::pos2(r[0], r[1]), egui::pos2(r[2], r[3]))
}

/// Axes (inner) rect `[l,t,r,b]` — data coords map onto this rect.
/// Pointer targets for plot interactions should land inside it.
pub fn axes_rect(bed: &TestBed, idx: usize) -> egui::Rect {
    let r = scope(bed, idx).last_axes_screen_rect.expect("axes rect");
    egui::Rect::from_min_max(egui::pos2(r[0], r[1]), egui::pos2(r[2], r[3]))
}

/// `last_plot_bounds` (view-space) of scope `idx`.
pub fn view_bounds(bed: &TestBed, idx: usize) -> ([f64; 2], [f64; 2]) {
    scope(bed, idx).last_plot_bounds.expect("plot bounds")
}

/// Move the pointer to `pos` without pressing (one frame).
pub fn hover_at(bed: &mut TestBed, pos: egui::Pos2) {
    bed.harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(pos));
    bed.harness.step();
}

/// `n` wheel-scroll steps of `(dx, dy)` logical px at `pos`.
/// Positive `dy` = scroll up = zoom in (egui convention).
pub fn scroll_at(bed: &mut TestBed, pos: egui::Pos2, dx: f32, dy: f32, n: usize) {
    bed.harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(pos));
    for _ in 0..n {
        bed.harness
            .input_mut()
            .events
            .push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(dx, dy),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            });
        bed.harness.step();
    }
}

/// Two click cycles at `pos` — registers as a double-click.
/// All four events go in ONE input batch so egui's multi-click timer
/// sees them back-to-back (separate steps are too slow).
pub fn double_click_at(bed: &mut TestBed, pos: egui::Pos2) {
    use egui::Event;
    let ev = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for e in [
        Event::PointerMoved(pos),
        ev(true),
        ev(false),
        ev(true),
        ev(false),
    ] {
        bed.harness.input_mut().events.push(e);
    }
    bed.harness.step();
}

/// Multi-segment drag: press at `from`, move through `path`, release.
/// Needed for box-zoom — intermediate moves keep `dragged` alive.
pub fn drag_path(
    bed: &mut TestBed,
    from: egui::Pos2,
    path: &[egui::Pos2],
    button: egui::PointerButton,
) {
    use egui::Event;
    let ev = |pos, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for e in [Event::PointerMoved(from), ev(from, true)] {
        bed.harness.input_mut().events.push(e);
        bed.harness.step();
    }
    for &p in path {
        bed.harness.input_mut().events.push(Event::PointerMoved(p));
        bed.harness.step();
    }
    let last = *path.last().unwrap_or(&from);
    bed.harness.input_mut().events.push(ev(last, false));
    bed.harness.step();
}

/// `true` when the scope's volcano surface initialized (i.e. Vulkan is
/// available on this box). Volcano-arm tests call this after enabling
/// the flag + a few steps; `false` → skip arm gracefully.
#[cfg(feature = "volcano")]
pub fn vol_available(bed: &mut TestBed, idx: usize) -> bool {
    steps(bed, 4);
    scope(bed, idx)
        .volcano_surface
        .as_ref()
        .is_some_and(|s| s.initialized())
}

/// Drag with the given pointer button between two screen positions.
pub fn drag(bed: &mut TestBed, from: egui::Pos2, to: egui::Pos2, button: egui::PointerButton) {
    use egui::Event;
    let ev = |pos, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for e in [
        Event::PointerMoved(from),
        ev(from, true),
        Event::PointerMoved(to),
        ev(to, false),
    ] {
        bed.harness.input_mut().events.push(e);
        bed.harness.step();
    }
}

pub fn key_press(bed: &mut TestBed, key: egui::Key) {
    key_press_mod(bed, egui::Modifiers::NONE, key);
}

pub fn key_press_mod(bed: &mut TestBed, modifiers: egui::Modifiers, key: egui::Key) {
    use egui::Event;
    // egui tracks modifier state via ModifiersChanged events — a Key event's
    // `modifiers` field alone doesn't update `input.modifiers`.
    bed.harness
        .input_mut()
        .events
        .push(Event::ModifiersChanged(modifiers));
    bed.harness.step();
    bed.harness.input_mut().events.push(Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    bed.harness.step();
    bed.harness.input_mut().events.push(Event::Key {
        key,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    });
    bed.harness.step();
    bed.harness
        .input_mut()
        .events
        .push(Event::ModifiersChanged(egui::Modifiers::NONE));
    bed.harness.step();
}
