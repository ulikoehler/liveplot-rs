use liveplot::data::math::{MathKind, MathTrace, MinMaxMode};
use liveplot::data::traces::TraceRef;
use std::collections::HashMap;

fn make_sources(pairs: &[(&str, Vec<[f64; 2]>)]) -> HashMap<TraceRef, Vec<[f64; 2]>> {
    let mut m = HashMap::new();
    for (name, data) in pairs {
        m.insert(TraceRef::new(*name), data.clone());
    }
    m
}

#[test]
fn test_add_incremental_preserves_old_points() {
    let mut trace = MathTrace::new(
        TraceRef::new("sum"),
        MathKind::Add {
            inputs: vec![(TraceRef::new("a"), 1.0), (TraceRef::new("b"), 1.0)],
        },
    );

    // Initial data
    let sources = make_sources(&[
        ("a", vec![[0.0, 1.0], [1.0, 2.0], [2.0, 3.0]]),
        ("b", vec![[0.0, 10.0], [1.0, 20.0], [2.0, 30.0]]),
        ("sum", vec![]),
    ]);
    let out1 = trace.compute_math_trace(&sources);
    assert_eq!(out1.len(), 3);
    assert_eq!(out1[0], [0.0, 11.0]);
    assert_eq!(out1[1], [1.0, 22.0]);
    assert_eq!(out1[2], [2.0, 33.0]);

    // New data arrives — only append new points to sources
    let sources2 = make_sources(&[
        (
            "a",
            vec![[0.0, 1.0], [1.0, 2.0], [2.0, 3.0], [3.0, 4.0], [4.0, 5.0]],
        ),
        (
            "b",
            vec![
                [0.0, 10.0],
                [1.0, 20.0],
                [2.0, 30.0],
                [3.0, 40.0],
                [4.0, 50.0],
            ],
        ),
        ("sum", out1.clone()),
    ]);
    let out2 = trace.compute_math_trace(&sources2);

    // Old points must be preserved exactly
    assert_eq!(out2.len(), 5);
    assert_eq!(out2[0], [0.0, 11.0]);
    assert_eq!(out2[1], [1.0, 22.0]);
    assert_eq!(out2[2], [2.0, 33.0]);
    // New points computed correctly
    assert_eq!(out2[3], [3.0, 44.0]);
    assert_eq!(out2[4], [4.0, 55.0]);
}

#[test]
fn test_multiply_incremental() {
    let mut trace = MathTrace::new(
        TraceRef::new("prod"),
        MathKind::Multiply {
            a: TraceRef::new("x"),
            b: TraceRef::new("y"),
        },
    );

    let sources = make_sources(&[
        ("x", vec![[0.0, 2.0], [1.0, 3.0]]),
        ("y", vec![[0.0, 4.0], [1.0, 5.0]]),
        ("prod", vec![]),
    ]);
    let out1 = trace.compute_math_trace(&sources);
    assert_eq!(out1.len(), 2);
    assert_eq!(out1[0], [0.0, 8.0]);
    assert_eq!(out1[1], [1.0, 15.0]);

    let sources2 = make_sources(&[
        ("x", vec![[0.0, 2.0], [1.0, 3.0], [2.0, 6.0]]),
        ("y", vec![[0.0, 4.0], [1.0, 5.0], [2.0, 7.0]]),
        ("prod", out1.clone()),
    ]);
    let out2 = trace.compute_math_trace(&sources2);
    assert_eq!(out2.len(), 3);
    assert_eq!(out2[0], [0.0, 8.0]);
    assert_eq!(out2[1], [1.0, 15.0]);
    assert_eq!(out2[2], [2.0, 42.0]);
}

#[test]
fn test_differentiate_incremental() {
    let mut trace = MathTrace::new(
        TraceRef::new("deriv"),
        MathKind::Differentiate {
            input: TraceRef::new("sig"),
        },
    );

    let sources = make_sources(&[
        ("sig", vec![[0.0, 0.0], [1.0, 1.0], [2.0, 4.0]]),
        ("deriv", vec![]),
    ]);
    let out1 = trace.compute_math_trace(&sources);
    assert_eq!(out1.len(), 2);
    assert_eq!(out1[0], [1.0, 1.0]);
    assert_eq!(out1[1], [2.0, 3.0]);

    let sources2 = make_sources(&[
        ("sig", vec![[0.0, 0.0], [1.0, 1.0], [2.0, 4.0], [3.0, 9.0]]),
        ("deriv", out1.clone()),
    ]);
    let out2 = trace.compute_math_trace(&sources2);
    assert_eq!(out2.len(), 3);
    assert_eq!(out2[0], [1.0, 1.0]);
    assert_eq!(out2[1], [2.0, 3.0]);
    assert_eq!(out2[2], [3.0, 5.0]);
}

#[test]
fn test_integrate_incremental() {
    let mut trace = MathTrace::new(
        TraceRef::new("integral"),
        MathKind::Integrate {
            input: TraceRef::new("sig"),
            y0: 0.0,
        },
    );

    let sources = make_sources(&[
        ("sig", vec![[0.0, 1.0], [1.0, 1.0], [2.0, 1.0]]),
        ("integral", vec![]),
    ]);
    let out1 = trace.compute_math_trace(&sources);
    assert_eq!(out1.len(), 3);
    // Trapezoidal: first sample = y0 = 0, then +0.5*(1+1)*1=1, then +0.5*(1+1)*1=2
    assert_eq!(out1[0], [0.0, 0.0]);
    assert!((out1[1][1] - 1.0).abs() < 1e-9);
    assert!((out1[2][1] - 2.0).abs() < 1e-9);

    let sources2 = make_sources(&[
        ("sig", vec![[0.0, 1.0], [1.0, 1.0], [2.0, 1.0], [3.0, 1.0]]),
        ("integral", out1.clone()),
    ]);
    let out2 = trace.compute_math_trace(&sources2);
    assert_eq!(out2.len(), 4);
    // Old values preserved
    assert_eq!(out2[0], [0.0, 0.0]);
    assert!((out2[1][1] - 1.0).abs() < 1e-9);
    assert!((out2[2][1] - 2.0).abs() < 1e-9);
    // New value: 2.0 + 0.5*(1+1)*1 = 3.0
    assert!((out2[3][1] - 3.0).abs() < 1e-9);
}

#[test]
fn test_minmax_incremental() {
    let mut trace = MathTrace::new(
        TraceRef::new("maxtrace"),
        MathKind::MinMax {
            input: TraceRef::new("sig"),
            decay_per_sec: None,
            mode: MinMaxMode::Max,
        },
    );

    let sources = make_sources(&[
        ("sig", vec![[0.0, 3.0], [1.0, 7.0], [2.0, 5.0]]),
        ("maxtrace", vec![]),
    ]);
    let out1 = trace.compute_math_trace(&sources);
    assert_eq!(out1.len(), 3);
    assert_eq!(out1[0], [0.0, 3.0]);
    assert_eq!(out1[1], [1.0, 7.0]);
    assert_eq!(out1[2], [2.0, 7.0]);

    let sources2 = make_sources(&[
        (
            "sig",
            vec![[0.0, 3.0], [1.0, 7.0], [2.0, 5.0], [3.0, 9.0], [4.0, 2.0]],
        ),
        ("maxtrace", out1.clone()),
    ]);
    let out2 = trace.compute_math_trace(&sources2);
    assert_eq!(out2.len(), 5);
    assert_eq!(out2[0], [0.0, 3.0]);
    assert_eq!(out2[1], [1.0, 7.0]);
    assert_eq!(out2[2], [2.0, 7.0]);
    assert_eq!(out2[3], [3.0, 9.0]);
    assert_eq!(out2[4], [4.0, 9.0]);
}

#[test]
fn test_divide_incremental() {
    let mut trace = MathTrace::new(
        TraceRef::new("ratio"),
        MathKind::Divide {
            a: TraceRef::new("num"),
            b: TraceRef::new("den"),
        },
    );

    let sources = make_sources(&[
        ("num", vec![[0.0, 10.0], [1.0, 20.0]]),
        ("den", vec![[0.0, 2.0], [1.0, 4.0]]),
        ("ratio", vec![]),
    ]);
    let out1 = trace.compute_math_trace(&sources);
    assert_eq!(out1.len(), 2);
    assert_eq!(out1[0], [0.0, 5.0]);
    assert_eq!(out1[1], [1.0, 5.0]);

    let sources2 = make_sources(&[
        ("num", vec![[0.0, 10.0], [1.0, 20.0], [2.0, 30.0]]),
        ("den", vec![[0.0, 2.0], [1.0, 4.0], [2.0, 6.0]]),
        ("ratio", out1.clone()),
    ]);
    let out2 = trace.compute_math_trace(&sources2);
    assert_eq!(out2.len(), 3);
    assert_eq!(out2[0], [0.0, 5.0]);
    assert_eq!(out2[1], [1.0, 5.0]);
    assert_eq!(out2[2], [2.0, 5.0]);
}

#[test]
fn test_no_math_traces_no_crash() {
    // Verify that compute_math_trace with empty inputs doesn't panic
    let mut trace = MathTrace::new(TraceRef::new("empty"), MathKind::Add { inputs: vec![] });
    let sources = make_sources(&[("empty", vec![])]);
    let out = trace.compute_math_trace(&sources);
    assert!(out.is_empty());
}

#[test]
fn test_input_trace_names() {
    let trace = MathTrace::new(
        TraceRef::new("result"),
        MathKind::Add {
            inputs: vec![(TraceRef::new("a"), 1.0), (TraceRef::new("b"), -1.0)],
        },
    );
    let names = trace.input_trace_names();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&TraceRef::new("a")));
    assert!(names.contains(&TraceRef::new("b")));
}

#[test]
fn test_formula_trace() {
    let mut trace = MathTrace::new(
        TraceRef::new("f"),
        MathKind::Formula {
            expr: "{a} * 2 + {b}".to_string(),
        },
    );
    let sources = make_sources(&[
        ("a", vec![[0.0, 1.0], [1.0, 2.0], [2.0, 3.0]]),
        ("b", vec![[0.0, 10.0], [2.0, 30.0]]),
        ("f", vec![]),
    ]);
    let out = trace.compute_math_trace(&sources);
    // Union grid of a and b: t = 0,1,2; b interpolates to 20 at t=1.
    assert_eq!(out, vec![[0.0, 12.0], [1.0, 24.0], [2.0, 36.0]]);
}

#[test]
fn test_formula_time_only() {
    // Pure f(t) formula: evaluates on the union of all source timestamps.
    let mut trace = MathTrace::new(
        TraceRef::new("ramp"),
        MathKind::Formula {
            expr: "2 * t".to_string(),
        },
    );
    let sources = make_sources(&[
        ("a", vec![[0.0, 1.0], [1.0, 2.0], [2.0, 3.0]]),
        ("ramp", vec![]),
    ]);
    let out = trace.compute_math_trace(&sources);
    assert_eq!(out, vec![[0.0, 0.0], [1.0, 2.0], [2.0, 4.0]]);
}

#[test]
fn test_formula_invalid_keeps_old_output() {
    let mut trace = MathTrace::new(
        TraceRef::new("bad"),
        MathKind::Formula {
            expr: "sqrt(".to_string(),
        },
    );
    let sources = make_sources(&[("a", vec![[0.0, 1.0]]), ("bad", vec![[5.0, 9.0]])]);
    let out = trace.compute_math_trace(&sources);
    assert_eq!(out, vec![[5.0, 9.0]]);
}

#[test]
fn test_formula_input_trace_names() {
    let trace = MathTrace::new(
        TraceRef::new("f"),
        MathKind::Formula {
            expr: "{sig 1} + t * sin({sig.2}) + {sig 1}".to_string(),
        },
    );
    let names = trace.input_trace_names();
    assert_eq!(names, vec![TraceRef::new("sig 1"), TraceRef::new("sig.2")]);
}

#[test]
fn test_formula_serde_roundtrip() {
    let trace = MathTrace::new(
        TraceRef::new("f"),
        MathKind::Formula {
            expr: "log({a}, 2) ^ 2".to_string(),
        },
    );
    let s = serde_json::to_string(&trace).unwrap();
    let back: MathTrace = serde_json::from_str(&s).unwrap();
    assert!(matches!(back.kind, MathKind::Formula { .. }));
}

#[test]
fn test_set_live_points_updates_render_caches() {
    use liveplot::data::traces::TraceData;

    let mut tr = TraceData::default();
    for i in 0..100 {
        tr.live.push_back([i as f64, i as f64]);
    }
    // Build the render caches like a zoomed-out render would (len > screen
    // width / max_pts).
    let live = tr.live.clone();
    tr.recompute_envelope_from(&live, 10, 100.0, Some((0.0, 100.0)));
    tr.recompute_decimation_from(false, 10);
    assert!(!tr.envelope_needs_recompute(10, 100.0, (0.0, 100.0)));

    // A math-trace update is a pure tail extension — the caches must be
    // updated incrementally, otherwise the drawn trace freezes once the
    // point count exceeds the screen width.
    let mut next: Vec<[f64; 2]> = tr.live.iter().copied().collect();
    next.push([100.0, 5.0]);
    next.push([101.0, 999.0]);
    tr.set_live_points(&next);

    assert_eq!(tr.live.len(), 102);
    assert!(!tr.envelope_needs_recompute(10, 100.0, (0.0, 100.0)));
    let cache = tr.envelope_cache.as_ref().unwrap();
    let total: usize = cache.buckets.iter().map(|b| b.count).sum();
    assert_eq!(total, 102);
    let last = cache.buckets.iter().rev().find(|b| b.count > 0).unwrap();
    assert_eq!(last.y_max, 999.0);
    assert_eq!(tr.decimation_cache.as_ref().unwrap().add_counter, 102);
}

#[test]
fn test_set_live_points_rewrite_invalidates_caches() {
    use liveplot::data::traces::TraceData;

    let mut tr = TraceData::default();
    for i in 0..100 {
        tr.live.push_back([i as f64, i as f64]);
    }
    let live = tr.live.clone();
    tr.recompute_envelope_from(&live, 10, 100.0, Some((0.0, 100.0)));
    tr.recompute_decimation_from(false, 10);

    // Rewritten history is not a tail extension → caches are invalidated so
    // the next render rebuilds them.
    let different: Vec<[f64; 2]> = (0..100).map(|i| [i as f64, -(i as f64)]).collect();
    tr.set_live_points(&different);

    assert!(tr.envelope_cache.is_none());
    assert!(tr.decimation_cache.is_none());
    assert!(tr.density_cache.is_none());
}

#[test]
fn test_set_snap_points_noop_when_unchanged() {
    use liveplot::data::traces::TraceData;

    let mut tr = TraceData {
        snap: Some([[0.0, 1.0], [1.0, 2.0]].into_iter().collect()),
        ..Default::default()
    };
    let mut sentinel = TraceData::default();
    for i in 0..100 {
        sentinel.live.push_back([i as f64, i as f64]);
    }
    let live = sentinel.live.clone();
    sentinel.recompute_envelope_from(&live, 10, 100.0, Some((0.0, 100.0)));
    tr.envelope_cache = sentinel.envelope_cache.take();

    // Identical rewrite → no cache invalidation (steady state while paused).
    tr.set_snap_points(&[[0.0, 1.0], [1.0, 2.0]]);
    assert!(tr.envelope_cache.is_some());

    // Changed content → caches invalidated.
    tr.set_snap_points(&[[0.0, 1.0], [1.0, 3.0]]);
    assert!(tr.envelope_cache.is_none());
}

#[test]
fn test_formula_time_offset() {
    use liveplot::data::math::FormulaTimeMode;

    // Resettable mode: `t` evaluates to `timestamp - t_origin` (seconds since
    // the origin); output timestamps stay absolute.
    let mut trace = MathTrace {
        time_mode: FormulaTimeMode::Resettable,
        t_origin: Some(10.0),
        ..MathTrace::new(
            TraceRef::new("f"),
            MathKind::Formula {
                expr: "t".to_string(),
            },
        )
    };
    let sources = make_sources(&[("a", vec![[10.0, 0.0], [11.0, 0.0], [12.0, 0.0]])]);
    let out = trace.compute_math_trace(&sources);
    assert_eq!(out, vec![[10.0, 0.0], [11.0, 1.0], [12.0, 2.0]]);

    // Resettable with no origin auto-initializes at the first grid timestamp.
    let mut trace_auto = MathTrace {
        time_mode: FormulaTimeMode::Resettable,
        ..MathTrace::new(
            TraceRef::new("h"),
            MathKind::Formula {
                expr: "t".to_string(),
            },
        )
    };
    let out_auto = trace_auto.compute_math_trace(&sources);
    assert_eq!(out_auto, vec![[10.0, 0.0], [11.0, 1.0], [12.0, 2.0]]);
    assert_eq!(trace_auto.t_origin, Some(10.0));

    // Absolute mode: `t` is the timestamp itself.
    let mut trace2 = MathTrace::new(
        TraceRef::new("g"),
        MathKind::Formula {
            expr: "t".to_string(),
        },
    );
    let out2 = trace2.compute_math_trace(&sources);
    assert_eq!(out2, vec![[10.0, 10.0], [11.0, 11.0], [12.0, 12.0]]);
}

#[test]
fn test_formula_min_max_variadic() {
    // `min`/`max` evaluate the extreme of all arguments per grid point.
    let mut trace = MathTrace::new(
        TraceRef::new("m"),
        MathKind::Formula {
            expr: "min({a}, {b}, 0)".to_string(),
        },
    );
    let sources = make_sources(&[
        ("a", vec![[0.0, 1.0], [1.0, -2.0], [2.0, 3.0]]),
        ("b", vec![[0.0, 5.0], [2.0, 4.0]]),
        ("m", vec![]),
    ]);
    let out = trace.compute_math_trace(&sources);
    // t=0: min(1, 5, 0)=0; t=1: min(-2, interp b=4.5, 0)=-2; t=2: min(3, 4, 0)=0
    assert_eq!(out, vec![[0.0, 0.0], [1.0, -2.0], [2.0, 0.0]]);
}

#[test]
fn test_formula_history_maxh() {
    // `maxh` keeps the running maximum across the whole evaluated history,
    // including across incremental compute calls.
    let mut trace = MathTrace::new(
        TraceRef::new("h"),
        MathKind::Formula {
            expr: "maxh({a})".to_string(),
        },
    );
    let sources = make_sources(&[("a", vec![[0.0, 3.0], [1.0, 1.0]]), ("h", vec![])]);
    let out = trace.compute_math_trace(&sources);
    assert_eq!(out, vec![[0.0, 3.0], [1.0, 3.0]]);

    // A second compute with more input continues the running extreme — the
    // accumulator carries over through `hist_state`, so old points aren't
    // re-evaluated but the extreme persists.
    let sources2 = make_sources(&[
        ("a", vec![[0.0, 3.0], [1.0, 1.0], [2.0, 2.0], [3.0, 7.0]]),
        ("h", out.clone()),
    ]);
    let out2 = trace.compute_math_trace(&sources2);
    assert_eq!(out2, vec![[0.0, 3.0], [1.0, 3.0], [2.0, 3.0], [3.0, 7.0]]);

    // reset_runtime_state clears the accumulators: recompute restarts the
    // running extreme.
    trace.reset_runtime_state();
    let sources3 = make_sources(&[("a", vec![[0.0, 3.0], [1.0, 1.0], [2.0, 2.0], [3.0, 7.0]])]);
    let out3 = trace.compute_math_trace(&sources3);
    assert_eq!(out3, vec![[0.0, 3.0], [1.0, 3.0], [2.0, 3.0], [3.0, 7.0]]);
}

#[test]
fn test_formula_minh_multi_arg() {
    // `minh` with several args: running min of the per-sample minimum.
    let mut trace = MathTrace::new(
        TraceRef::new("m"),
        MathKind::Formula {
            expr: "minh({a}, {b})".to_string(),
        },
    );
    let sources = make_sources(&[
        ("a", vec![[0.0, 5.0], [1.0, 4.0], [2.0, 6.0]]),
        ("b", vec![[0.0, 3.0], [1.0, 2.0], [2.0, 8.0]]),
        ("m", vec![]),
    ]);
    let out = trace.compute_math_trace(&sources);
    // per-sample min: 3, 2, 6 → running min: 3, 2, 2
    assert_eq!(out, vec![[0.0, 3.0], [1.0, 2.0], [2.0, 2.0]]);
}

// ── Vector/matrix ops ──────────────────────────────────────────────────────

use liveplot::data::math::{VectorBinOp, VectorOp};
use liveplot::data::vector::VectorShape;

fn vec3_sources(base: &str, vals: &[[f64; 4]]) -> HashMap<TraceRef, Vec<[f64; 2]>> {
    let mut m = HashMap::new();
    for row in vals.iter() {
        for i in 0..3 {
            m.entry(TraceRef::new(format!("{base}[{i}]")))
                .or_insert_with(Vec::new)
                .push([row[0], row[i + 1]]);
        }
    }
    m
}

#[test]
fn vector_elementwise_mul_produces_element_outputs() {
    let mut trace = MathTrace::new(
        TraceRef::new("prod"),
        MathKind::VectorOp {
            op: VectorOp::ElementWise {
                a: TraceRef::new("a"),
                sa: VectorShape::Vector(2),
                b: TraceRef::new("b"),
                sb: VectorShape::Vector(2),
                op: VectorBinOp::Mul,
            },
        },
    );
    let sources = make_sources(&[
        ("a[0]", vec![[0.0, 2.0], [1.0, 4.0]]),
        ("a[1]", vec![[0.0, 3.0], [1.0, 5.0]]),
        ("b[0]", vec![[0.0, 10.0], [1.0, 20.0]]),
        ("b[1]", vec![[0.0, 30.0], [1.0, 50.0]]),
    ]);
    let outs = trace.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs.len(), 2);
    assert_eq!(outs[0].0, TraceRef::new("prod[0]"));
    assert_eq!(outs[0].1, vec![[0.0, 20.0], [1.0, 80.0]]);
    assert_eq!(outs[1].0, TraceRef::new("prod[1]"));
    assert_eq!(outs[1].1, vec![[0.0, 90.0], [1.0, 250.0]]);
    assert!(trace.compute_error.is_none());
}

#[test]
fn vector_dot_produces_scalar_output() {
    let mut trace = MathTrace::new(
        TraceRef::new("d"),
        MathKind::VectorOp {
            op: VectorOp::Dot {
                a: TraceRef::new("a"),
                sa: VectorShape::Vector(2),
                b: TraceRef::new("b"),
                sb: VectorShape::Vector(2),
            },
        },
    );
    let sources = make_sources(&[
        ("a[0]", vec![[0.0, 1.0], [1.0, 2.0]]),
        ("a[1]", vec![[0.0, 3.0], [1.0, 4.0]]),
        ("b[0]", vec![[0.0, 5.0], [1.0, 6.0]]),
        ("b[1]", vec![[0.0, 7.0], [1.0, 8.0]]),
    ]);
    let outs = trace.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs.len(), 1);
    assert_eq!(outs[0].0, TraceRef::new("d"));
    assert_eq!(outs[0].1, vec![[0.0, 1.0 * 5.0 + 3.0 * 7.0], [1.0, 2.0 * 6.0 + 4.0 * 8.0]]);
}

#[test]
fn vector_scalar_broadcast_multiplies_every_element() {
    let mut trace = MathTrace::new(
        TraceRef::new("scaled"),
        MathKind::VectorOp {
            op: VectorOp::ScalarBroadcast {
                a: TraceRef::new("v"),
                sa: VectorShape::Vector(2),
                s: TraceRef::new("gain"),
                op: VectorBinOp::Mul,
            },
        },
    );
    let sources = make_sources(&[
        ("v[0]", vec![[0.0, 2.0], [1.0, 3.0]]),
        ("v[1]", vec![[0.0, 4.0], [1.0, 5.0]]),
        ("gain", vec![[0.0, 10.0], [1.0, 0.5]]),
    ]);
    let outs = trace.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs[0].1, vec![[0.0, 20.0], [1.0, 1.5]]);
    assert_eq!(outs[1].1, vec![[0.0, 40.0], [1.0, 2.5]]);
}

#[test]
fn vector_norm_and_cross() {
    let mut norm = MathTrace::new(
        TraceRef::new("n"),
        MathKind::VectorOp {
            op: VectorOp::Norm {
                a: TraceRef::new("v"),
                sa: VectorShape::Vector(3),
            },
        },
    );
    let sources = vec3_sources("v", &[[0.0, 3.0, 4.0, 0.0]]);
    let outs = norm.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs[0].1, vec![[0.0, 5.0]]);

    let mut cross = MathTrace::new(
        TraceRef::new("c"),
        MathKind::VectorOp {
            op: VectorOp::Cross {
                a: TraceRef::new("x"),
                sa: VectorShape::Vector(3),
                b: TraceRef::new("y"),
                sb: VectorShape::Vector(3),
            },
        },
    );
    let mut sources = vec3_sources("x", &[[0.0, 1.0, 0.0, 0.0]]);
    for (k, row) in vec3_sources("y", &[[0.0, 0.0, 1.0, 0.0]]) {
        sources.insert(k, row);
    }
    let outs = cross.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    // x̂ × ŷ = ẑ
    assert_eq!(outs[0].1, vec![[0.0, 0.0]]);
    assert_eq!(outs[1].1, vec![[0.0, 0.0]]);
    assert_eq!(outs[2].1, vec![[0.0, 1.0]]);
}

#[test]
fn matrix_matmul_and_transpose() {
    // A = [[1,2],[3,4]], B = [[5,6],[7,8]] → A·B = [[19,22],[43,50]]
    let mut mm = MathTrace::new(
        TraceRef::new("m"),
        MathKind::VectorOp {
            op: VectorOp::MatMul {
                a: TraceRef::new("A"),
                sa: VectorShape::Matrix { rows: 2, cols: 2 },
                b: TraceRef::new("B"),
                sb: VectorShape::Matrix { rows: 2, cols: 2 },
            },
        },
    );
    let sources = make_sources(&[
        ("A[0,0]", vec![[0.0, 1.0]]),
        ("A[0,1]", vec![[0.0, 2.0]]),
        ("A[1,0]", vec![[0.0, 3.0]]),
        ("A[1,1]", vec![[0.0, 4.0]]),
        ("B[0,0]", vec![[0.0, 5.0]]),
        ("B[0,1]", vec![[0.0, 6.0]]),
        ("B[1,0]", vec![[0.0, 7.0]]),
        ("B[1,1]", vec![[0.0, 8.0]]),
    ]);
    let outs = mm.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs.len(), 4);
    assert_eq!(outs[0].0, TraceRef::new("m[0,0]"));
    assert_eq!(outs[0].1, vec![[0.0, 19.0]]);
    assert_eq!(outs[1].1, vec![[0.0, 22.0]]);
    assert_eq!(outs[2].1, vec![[0.0, 43.0]]);
    assert_eq!(outs[3].1, vec![[0.0, 50.0]]);

    let mut tr = MathTrace::new(
        TraceRef::new("t"),
        MathKind::VectorOp {
            op: VectorOp::Transpose {
                a: TraceRef::new("A"),
                sa: VectorShape::Matrix { rows: 2, cols: 2 },
            },
        },
    );
    let outs = tr.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs[0].0, TraceRef::new("t[0,0]"));
    assert_eq!(outs[0].1, vec![[0.0, 1.0]]); // A[0,0]
    assert_eq!(outs[1].0, TraceRef::new("t[0,1]"));
    assert_eq!(outs[1].1, vec![[0.0, 3.0]]); // A[1,0]
    assert_eq!(outs[2].0, TraceRef::new("t[1,0]"));
    assert_eq!(outs[2].1, vec![[0.0, 2.0]]); // A[0,1]
    assert_eq!(outs[3].1, vec![[0.0, 4.0]]); // A[1,1]
}

#[test]
fn vector_element_index_and_incremental() {
    let mut trace = MathTrace::new(
        TraceRef::new("pick"),
        MathKind::VectorOp {
            op: VectorOp::ElementIndex {
                a: TraceRef::new("v"),
                sa: VectorShape::Vector(3),
                index: 1,
            },
        },
    );
    let sources = make_sources(&[("v[1]", vec![[0.0, 7.0], [1.0, 8.0]])]);
    let outs = trace.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs[0].0, TraceRef::new("pick"));
    assert_eq!(outs[0].1, vec![[0.0, 7.0], [1.0, 8.0]]);

    // Second call with grown input + previous output present appends only.
    let mut sources2 = sources.clone();
    sources2
        .get_mut(&TraceRef::new("v[1]"))
        .unwrap()
        .push([2.0, 9.0]);
    sources2.insert(TraceRef::new("pick"), outs[0].1.clone());
    let outs2 = trace.compute_outputs(&sources2, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs2[0].1, vec![[0.0, 7.0], [1.0, 8.0], [2.0, 9.0]]);
}

#[test]
fn vector_shape_mismatch_is_error() {
    let mut trace = MathTrace::new(
        TraceRef::new("bad"),
        MathKind::VectorOp {
            op: VectorOp::Dot {
                a: TraceRef::new("a"),
                sa: VectorShape::Vector(3),
                b: TraceRef::new("b"),
                sb: VectorShape::Vector(2),
            },
        },
    );
    let sources = make_sources(&[("a[0]", vec![[0.0, 1.0]]), ("b[0]", vec![[0.0, 2.0]])]);
    let outs = trace.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert!(trace.compute_error.is_some());
    assert!(outs.iter().all(|(_, pts)| pts.is_empty()));
}

#[test]
fn vector_outputs_incrementally_append_per_element() {
    let mut trace = MathTrace::new(
        TraceRef::new("prod"),
        MathKind::VectorOp {
            op: VectorOp::ElementWise {
                a: TraceRef::new("a"),
                sa: VectorShape::Vector(2),
                b: TraceRef::new("b"),
                sb: VectorShape::Vector(2),
                op: VectorBinOp::Add,
            },
        },
    );
    let sources = make_sources(&[
        ("a[0]", vec![[0.0, 1.0]]),
        ("a[1]", vec![[0.0, 10.0]]),
        ("b[0]", vec![[0.0, 2.0]]),
        ("b[1]", vec![[0.0, 20.0]]),
    ]);
    let outs1 = trace.compute_outputs(&sources, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs1[0].1, vec![[0.0, 3.0]]);

    // Feed outputs back plus new input tail — elements keep history.
    let mut sources2 = sources.clone();
    sources2.get_mut(&TraceRef::new("a[0]")).unwrap().push([1.0, 5.0]);
    sources2.get_mut(&TraceRef::new("b[0]")).unwrap().push([1.0, 6.0]);
    for (n, pts) in &outs1 {
        sources2.insert(n.clone(), pts.clone());
    }
    let outs2 = trace.compute_outputs(&sources2, &liveplot::data::vector::VectorRegistry::default());
    assert_eq!(outs2[0].1, vec![[0.0, 3.0], [1.0, 11.0]]);
    // prod[1] got no new input at t=1 → stays at its old tail.
    assert_eq!(outs2[1].1, vec![[0.0, 30.0]]);
}

// ── Formula vector/matrix outputs ──────────────────────────────────────────

use liveplot::data::vector::VectorRegistry;

fn declared_registry(groups: &[(&str, VectorShape)]) -> VectorRegistry {
    let mut reg = VectorRegistry::default();
    for (name, shape) in groups {
        reg.declare(name, *shape);
    }
    reg
}

#[test]
fn formula_vector_mul_is_elementwise() {
    let mut trace = MathTrace::new(
        TraceRef::new("prod"),
        MathKind::Formula {
            expr: "{a} * {b}".to_string(),
        },
    );
    let reg = declared_registry(&[
        ("a", VectorShape::Vector(2)),
        ("b", VectorShape::Vector(2)),
    ]);
    let sources = make_sources(&[
        ("a[0]", vec![[0.0, 2.0], [1.0, 4.0]]),
        ("a[1]", vec![[0.0, 3.0], [1.0, 5.0]]),
        ("b[0]", vec![[0.0, 10.0], [1.0, 20.0]]),
        ("b[1]", vec![[0.0, 30.0], [1.0, 50.0]]),
    ]);
    let outs = trace.compute_outputs(&sources, &reg);
    assert_eq!(outs.len(), 2);
    assert_eq!(outs[0].0, TraceRef::new("prod[0]"));
    assert_eq!(outs[0].1, vec![[0.0, 20.0], [1.0, 80.0]]);
    assert_eq!(outs[1].0, TraceRef::new("prod[1]"));
    assert_eq!(outs[1].1, vec![[0.0, 90.0], [1.0, 250.0]]);
    // Output group shape matches what the sidebar will declare.
    assert_eq!(
        trace.output_group_shape(&reg),
        Some(VectorShape::Vector(2))
    );
    assert_eq!(
        trace.output_trace_names(&reg),
        vec![TraceRef::new("prod[0]"), TraceRef::new("prod[1]")]
    );
}

#[test]
fn formula_scalar_broadcast_and_scalar_funcs() {
    // {v} * 2 → element-wise; sqrt({v}) → element-wise; len({v}) → scalar.
    let reg = declared_registry(&[("v", VectorShape::Vector(2))]);
    let sources = make_sources(&[
        ("v[0]", vec![[0.0, 4.0]]),
        ("v[1]", vec![[0.0, 9.0]]),
    ]);

    let mut scaled = MathTrace::new(
        TraceRef::new("s"),
        MathKind::Formula {
            expr: "{v} * 2".to_string(),
        },
    );
    let outs = scaled.compute_outputs(&sources, &reg);
    assert_eq!(outs[0].1, vec![[0.0, 8.0]]);
    assert_eq!(outs[1].1, vec![[0.0, 18.0]]);

    let mut root = MathTrace::new(
        TraceRef::new("r"),
        MathKind::Formula {
            expr: "sqrt({v})".to_string(),
        },
    );
    let outs = root.compute_outputs(&sources, &reg);
    assert_eq!(outs[0].1, vec![[0.0, 2.0]]);
    assert_eq!(outs[1].1, vec![[0.0, 3.0]]);

    let mut len = MathTrace::new(
        TraceRef::new("n"),
        MathKind::Formula {
            expr: "len({v})".to_string(),
        },
    );
    let outs = len.compute_outputs(&sources, &reg);
    assert_eq!(outs.len(), 1);
    assert_eq!(outs[0].0, TraceRef::new("n"));
    assert_eq!(outs[0].1, vec![[0.0, 2.0]]);
}

#[test]
fn formula_vector_reduction_funcs() {
    let reg = declared_registry(&[("v", VectorShape::Vector(3))]);
    let sources = vec3_sources("v", &[[0.0, 1.0, 2.0, 2.0]]);

    for (expr, expected) in [
        ("dot({v}, {v})", 1.0 + 4.0 + 4.0),
        ("norm({v})", (1.0 + 4.0 + 4.0_f64).sqrt()),
        ("sum({v})", 5.0),
        ("elem({v}, 1)", 2.0),
    ] {
        let mut trace = MathTrace::new(
            TraceRef::new("out"),
            MathKind::Formula {
                expr: expr.to_string(),
            },
        );
        let outs = trace.compute_outputs(&sources, &reg);
        assert_eq!(outs.len(), 1, "{expr}");
        assert_eq!(outs[0].0, TraceRef::new("out"), "{expr}");
        assert_eq!(outs[0].1, vec![[0.0, expected]], "{expr}");
    }
}

#[test]
fn formula_cross_and_matmul() {
    let reg = declared_registry(&[
        ("x", VectorShape::Vector(3)),
        ("y", VectorShape::Vector(3)),
        ("A", VectorShape::Matrix { rows: 2, cols: 2 }),
        ("B", VectorShape::Matrix { rows: 2, cols: 2 }),
    ]);
    let mut sources = vec3_sources("x", &[[0.0, 1.0, 0.0, 0.0]]);
    for (k, row) in vec3_sources("y", &[[0.0, 0.0, 1.0, 0.0]]) {
        sources.insert(k, row);
    }
    for (k, v) in [
        ("A[0,0]", 1.0), ("A[0,1]", 2.0),
        ("A[1,0]", 3.0), ("A[1,1]", 4.0),
        ("B[0,0]", 5.0), ("B[0,1]", 6.0),
        ("B[1,0]", 7.0), ("B[1,1]", 8.0),
    ] {
        sources.insert(TraceRef::new(k), vec![[0.0, v]]);
    }

    // x̂ × ŷ = ẑ → group output of 3 elements.
    let mut cross = MathTrace::new(
        TraceRef::new("c"),
        MathKind::Formula {
            expr: "cross({x}, {y})".to_string(),
        },
    );
    let outs = cross.compute_outputs(&sources, &reg);
    assert_eq!(outs.len(), 3);
    assert_eq!(outs[0].0, TraceRef::new("c[0]"));
    assert_eq!(outs[2].1, vec![[0.0, 1.0]]);

    // A·B = [[19,22],[43,50]] → 2×2 matrix output `m[r,c]`.
    let mut mm = MathTrace::new(
        TraceRef::new("m"),
        MathKind::Formula {
            expr: "matmul({A}, {B})".to_string(),
        },
    );
    let outs = mm.compute_outputs(&sources, &reg);
    assert_eq!(outs.len(), 4);
    assert_eq!(outs[0].0, TraceRef::new("m[0,0]"));
    assert_eq!(outs[0].1, vec![[0.0, 19.0]]);
    assert_eq!(outs[3].0, TraceRef::new("m[1,1]"));
    assert_eq!(outs[3].1, vec![[0.0, 50.0]]);
    assert_eq!(
        mm.output_group_shape(&reg),
        Some(VectorShape::Matrix { rows: 2, cols: 2 })
    );
}

#[test]
fn formula_transpose_and_scalar_formula_still_scalar() {
    let reg = declared_registry(&[("A", VectorShape::Matrix { rows: 2, cols: 3 })]);
    let mut sources = HashMap::new();
    let vals = [
        ("A[0,0]", 1.0), ("A[0,1]", 2.0), ("A[0,2]", 3.0),
        ("A[1,0]", 4.0), ("A[1,1]", 5.0), ("A[1,2]", 6.0),
    ];
    for (k, v) in vals {
        sources.insert(TraceRef::new(k), vec![[0.0, v]]);
    }
    sources.insert(TraceRef::new("t"), vec![[0.0, 1.0]]);

    let mut tr = MathTrace::new(
        TraceRef::new("at"),
        MathKind::Formula {
            expr: "transpose({A})".to_string(),
        },
    );
    let outs = tr.compute_outputs(&sources, &reg);
    assert_eq!(outs.len(), 6);
    assert_eq!(outs[0].0, TraceRef::new("at[0,0]"));
    assert_eq!(outs[0].1, vec![[0.0, 1.0]]);
    // Transposed: at[0,1] = A[1,0] = 4
    assert_eq!(outs[1].0, TraceRef::new("at[0,1]"));
    assert_eq!(outs[1].1, vec![[0.0, 4.0]]);

    // Ordinary scalar formula unaffected.
    let mut scalar = MathTrace::new(
        TraceRef::new("s"),
        MathKind::Formula {
            expr: "sin({t}) + 1".to_string(),
        },
    );
    let outs = scalar.compute_outputs(&sources, &reg);
    assert_eq!(outs.len(), 1);
    assert_eq!(outs[0].0, TraceRef::new("s"));
    assert_eq!(outs[0].1, vec![[0.0, 1.0 + 1.0_f64.sin()]]);
}

#[test]
fn formula_vector_mismatch_produces_no_group() {
    // {a} * {b} with different declared lengths → scalar NaN fallback.
    let reg = declared_registry(&[
        ("a", VectorShape::Vector(2)),
        ("b", VectorShape::Vector(3)),
    ]);
    let mut trace = MathTrace::new(
        TraceRef::new("bad"),
        MathKind::Formula {
            expr: "{a} * {b}".to_string(),
        },
    );
    let sources = make_sources(&[
        ("a[0]", vec![[0.0, 1.0]]),
        ("b[0]", vec![[0.0, 2.0]]),
    ]);
    let outs = trace.compute_outputs(&sources, &reg);
    assert_eq!(trace.output_group_shape(&reg), None);
    assert!(outs.iter().all(|(_, pts)| pts.is_empty()));
}

#[test]
fn formula_vector_outputs_resume_incrementally() {
    let reg = declared_registry(&[("v", VectorShape::Vector(2))]);
    let mut trace = MathTrace::new(
        TraceRef::new("dbl"),
        MathKind::Formula {
            expr: "{v} * 2".to_string(),
        },
    );
    let sources = make_sources(&[
        ("v[0]", vec![[0.0, 1.0]]),
        ("v[1]", vec![[0.0, 10.0]]),
    ]);
    let outs1 = trace.compute_outputs(&sources, &reg);
    assert_eq!(outs1[0].1, vec![[0.0, 2.0]]);

    // Grow inputs and feed previous element outputs back — only new
    // timestamps append.
    let mut sources2 = sources.clone();
    sources2.get_mut(&TraceRef::new("v[0]")).unwrap().push([1.0, 5.0]);
    sources2.get_mut(&TraceRef::new("v[1]")).unwrap().push([1.0, 20.0]);
    for (n, pts) in &outs1 {
        sources2.insert(n.clone(), pts.clone());
    }
    let outs2 = trace.compute_outputs(&sources2, &reg);
    assert_eq!(outs2[0].1, vec![[0.0, 2.0], [1.0, 10.0]]);
    assert_eq!(outs2[1].1, vec![[0.0, 20.0], [1.0, 40.0]]);
}
