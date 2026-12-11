//! Math traces: virtual signals derived from existing traces (oscilloscope-like "Math").
//!
//! This module exposes the data structures used to describe math traces (serializable via
//! serde) and a computation engine that derives new time-series from existing input traces.
//!
//! Design goals and behavior summary:
//! - Math traces are virtual and appear like regular traces in the UI. They can be
//!   recomputed on-demand (for stateless operations) or updated incrementally (for
//!   stateful operations like IIR filters, integrators and min/max trackers).
//! - Input traces are represented as time/value pairs with strictly non-decreasing
//!   timestamps. When combining multiple inputs we evaluate the result on the union of
//!   timestamps, using a last-sample-hold behaviour for channels that don't have a value
//!   exactly at a given timestamp.
//! - Stateful operations resume from the previously computed output (passed back in
//!   via `sources` under the trace's own name) so that only newly appended input
//!   samples are processed on every UI refresh. Stateless operations
//!   (Add/Multiply/Divide/Differentiate) recompute fully on the union grid.
//!
//! Numerical notes and conventions:
//! - Small epsilons (1e-9 .. 1e-15 depending on context) are used to avoid division by
//!   zero or degenerate comparator behavior for floating point timestamps.
//! - The biquad and first-order filters are implemented in Direct Form I and normalized
//!   by a0 when required. The RBJ cookbook formulas are used for the biquad sections.
//!
//! See individual functions and types for more detailed documentation and per-line notes.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// Identifier of a source trace by name.
///
/// This is just a thin wrapper around `String` used to make math trace definitions
/// more explicit. The inner string must match a key present in the `sources` map
/// passed to computation routines.
use crate::data::axis1d::GlobalAxis;
use crate::data::traces::TraceRef;
use crate::data::vector::{element_name_at, VectorRegistry, VectorShape};

/// Parameters describing a biquad / low-order IIR filter in direct form I.
///
/// The coefficients are stored as arrays following the conventional biquad
/// notation: feedforward numerator b = [b0, b1, b2] and feedback denominator
/// a = [a0, a1, a2]. Implementations using these parameters must divide the
/// b- and a-coefficients by a0 (if a0 != 1.0) before evaluating the filter to
/// obtain the normalized difference equation:
///
/// y[n] = (b0/a0)*x[n] + (b1/a0)*x[n-1] + (b2/a0)*x[n-2] - (a1/a0)*y[n-1] - (a2/a0)*y[n-2]
///
/// We intentionally keep the raw a0 here since some generator formulas (RBJ
/// cookbook) produce a0 != 1.0 and it is numerically preferable to normalize
/// in the step function rather than in each generator.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct BiquadParams {
    /// Feedforward coefficients b0,b1,b2
    pub b: [f64; 3],
    /// Feedback coefficients a0,a1,a2 (a0 typically 1.0)
    pub a: [f64; 3],
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum MinMaxMode {
    Min,
    Max,
}

/// Transitive dependency of a math result on the shared global axes.
///
/// The bits intentionally describe semantic dependency rather than syntax:
/// both a reference to the published axis trace (`{x}`) and the canonical
/// spatial variable (`x`) count as an x dependency. `t` is set either by the
/// published time axis or by the bare formula timestamp variable. Ordinary
/// streaming inputs are marked separately because they make a result
/// time-series-like even when no explicit global `t` axis is used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AxisDependency {
    pub x: bool,
    pub y: bool,
    pub z: bool,
    pub t: bool,
    /// The formula uses the bare timestamp variable `t` (rather than only the
    /// published `{t}` trace). Grid evaluation treats this as time-dependent.
    pub time_variable: bool,
    /// Depends on at least one ordinary streamed/user trace or stateful math
    /// operation input.
    pub streaming_data: bool,
}

impl AxisDependency {
    pub fn merge(&mut self, other: Self) {
        self.x |= other.x;
        self.y |= other.y;
        self.z |= other.z;
        self.t |= other.t;
        self.time_variable |= other.time_variable;
        self.streaming_data |= other.streaming_data;
    }

    /// Number of independent global axes referenced by the result. This is
    /// the primary input to automatic XYZ line/surface classification.
    pub fn axis_count(self) -> usize {
        self.x as usize + self.y as usize + self.z as usize + self.t as usize
    }

    /// True when the dependency set contains no global axes.
    pub fn is_time_series_only(self) -> bool {
        self.axis_count() == 0
    }
}

fn accumulate_intrinsic_expr_dependency(expr: &crate::data::expr::Expr, dep: &mut AxisDependency) {
    use crate::data::expr::{Expr, SpatialVar};
    match expr {
        Expr::Time => {
            dep.t = true;
            dep.time_variable = true;
        }
        Expr::Spatial(SpatialVar::X) => dep.x = true,
        Expr::Spatial(SpatialVar::Y) => dep.y = true,
        Expr::Spatial(SpatialVar::Z) => dep.z = true,
        Expr::Spatial(_) => {}
        Expr::Neg(inner) | Expr::Group(inner) => accumulate_intrinsic_expr_dependency(inner, dep),
        Expr::Bin(_, left, right) => {
            accumulate_intrinsic_expr_dependency(left, dep);
            accumulate_intrinsic_expr_dependency(right, dep);
        }
        Expr::Call(_, args) => {
            for arg in args {
                accumulate_intrinsic_expr_dependency(arg, dep);
            }
        }
        Expr::Num(_) | Expr::Const(_, _) | Expr::Trace(_) => {}
    }
}

/// Filter kind presets and custom option.
///
/// Presets are higher-level descriptions (cutoff frequency, Q, etc.) that are
/// translated to `BiquadParams` at runtime using the current sampling interval
/// (dt). This allows the same semantic filter (e.g. lowpass at 5 Hz) to work on
/// variable-rate input streams by recomputing coefficients per-sample.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FilterKind {
    /// First-order lowpass with cutoff Hz
    Lowpass { cutoff_hz: f64 },
    /// First-order highpass with cutoff Hz
    Highpass { cutoff_hz: f64 },
    /// Simple bandpass using cascaded 1st order HP and LP
    Bandpass { low_cut_hz: f64, high_cut_hz: f64 },
    /// Biquad lowpass with cutoff and Q
    BiquadLowpass { cutoff_hz: f64, q: f64 },
    /// Biquad highpass with cutoff and Q
    BiquadHighpass { cutoff_hz: f64, q: f64 },
    /// Biquad bandpass (constant skirt gain, peak gain = Q)
    BiquadBandpass { center_hz: f64, q: f64 },
    /// Raw custom biquad coefficients (advanced)
    Custom { params: BiquadParams },
}

/// Binary operator shared by vector ops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VectorBinOp {
    Add,
    Sub,
    Mul,
    Div,
}

impl VectorBinOp {
    fn apply(self, a: f64, b: f64) -> Option<f64> {
        match self {
            VectorBinOp::Add => Some(a + b),
            VectorBinOp::Sub => Some(a - b),
            VectorBinOp::Mul => Some(a * b),
            // Same convention as `MathKind::Divide`: skip near-zero divisors.
            VectorBinOp::Div => (b.abs() > 1e-12).then_some(a / b),
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            VectorBinOp::Add => "+",
            VectorBinOp::Sub => "-",
            VectorBinOp::Mul => "*",
            VectorBinOp::Div => "/",
        }
    }
}

/// Vector/matrix operation producing either a scalar output (under the
/// math trace's own name) or a group of element outputs (`name[i]` /
/// `name[r,c]`).
///
/// Operand references are the *declared base names*; the declared shapes
/// are stored alongside so computation needs no registry access. Shape
/// mismatches are errors (`validate`), never silent broadcasts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VectorOp {
    /// `out[k] = a[k] op b[k]` — same declared shape required.
    ElementWise {
        a: TraceRef,
        sa: VectorShape,
        b: TraceRef,
        sb: VectorShape,
        op: VectorBinOp,
    },
    /// `out[k] = a[k] op s(t)` — scalar trace broadcast over all elements.
    ScalarBroadcast {
        a: TraceRef,
        sa: VectorShape,
        s: TraceRef,
        op: VectorBinOp,
    },
    /// `out(t) = Σ_k a[k]·b[k]` — scalar output; same vector length required.
    Dot {
        a: TraceRef,
        sa: VectorShape,
        b: TraceRef,
        sb: VectorShape,
    },
    /// `out = a × b` — 3-vectors only; vector output of length 3.
    Cross {
        a: TraceRef,
        sa: VectorShape,
        b: TraceRef,
        sb: VectorShape,
    },
    /// `out(t) = ||a(t)||₂` — scalar output.
    Norm { a: TraceRef, sa: VectorShape },
    /// `out[r,c] = Σ_k A[r,k]·B[k,c]` — matrices; `A.cols == B.rows`;
    /// matrix output `A.rows × B.cols`.
    MatMul {
        a: TraceRef,
        sa: VectorShape,
        b: TraceRef,
        sb: VectorShape,
    },
    /// `out[c,r] = a[r,c]` — matrix output with swapped dims.
    Transpose { a: TraceRef, sa: VectorShape },
    /// `out(t) = a[k](t)` — scalar output (extract one element).
    ElementIndex {
        a: TraceRef,
        sa: VectorShape,
        index: usize,
    },
}

impl VectorOp {
    /// Declared input element names (both operands flattened) plus any
    /// scalar operand names.
    pub fn input_names(&self) -> Vec<TraceRef> {
        let mut out = Vec::new();
        let push_elems = |out: &mut Vec<TraceRef>, base: &TraceRef, s: &VectorShape| {
            for k in 0..s.len() {
                out.push(element_name_at(&base.0, *s, k));
            }
        };
        match self {
            VectorOp::ElementWise { a, sa, b, sb, .. }
            | VectorOp::Dot { a, sa, b, sb }
            | VectorOp::Cross { a, sa, b, sb }
            | VectorOp::MatMul { a, sa, b, sb } => {
                push_elems(&mut out, a, sa);
                push_elems(&mut out, b, sb);
            }
            VectorOp::ScalarBroadcast { a, sa, s, .. } => {
                push_elems(&mut out, a, sa);
                out.push(s.clone());
            }
            VectorOp::Norm { a, sa } | VectorOp::Transpose { a, sa } => {
                push_elems(&mut out, a, sa);
            }
            VectorOp::ElementIndex { a, sa, index } => {
                out.push(element_name_at(&a.0, *sa, *index));
            }
        }
        out
    }

    /// Declared output shape — `None` for scalar outputs (which land
    /// under the math trace's own name), `Some(shape)` for group outputs
    /// (`name[i]` / `name[r,c]` elements).
    pub fn output_shape(&self) -> Option<VectorShape> {
        match self {
            VectorOp::ElementWise { sa, .. } | VectorOp::ScalarBroadcast { sa, .. } => Some(*sa),
            VectorOp::Dot { .. } | VectorOp::Norm { .. } | VectorOp::ElementIndex { .. } => None,
            VectorOp::Cross { .. } => Some(VectorShape::Vector(3)),
            VectorOp::MatMul { sa, sb, .. } => match (sa, sb) {
                (VectorShape::Matrix { rows, .. }, VectorShape::Matrix { cols, .. }) => {
                    Some(VectorShape::Matrix {
                        rows: *rows,
                        cols: *cols,
                    })
                }
                _ => None,
            },
            VectorOp::Transpose { sa, .. } => match sa {
                VectorShape::Matrix { rows, cols } => Some(VectorShape::Matrix {
                    rows: *cols,
                    cols: *rows,
                }),
                _ => None,
            },
        }
    }

    /// Output trace names under `base` (the math def's name).
    pub fn output_names(&self, base: &TraceRef) -> Vec<TraceRef> {
        match self.output_shape() {
            Some(shape) => (0..shape.len())
                .map(|k| element_name_at(&base.0, shape, k))
                .collect(),
            None => vec![base.clone()],
        }
    }

    /// Static shape checks — errors are hard, never silently broadcast.
    pub fn validate(&self) -> Result<(), String> {
        let dims = |s: &VectorShape| match s {
            VectorShape::Vector(n) => format!("vector({n})"),
            VectorShape::Matrix { rows, cols } => format!("matrix({rows}×{cols})"),
        };
        match self {
            VectorOp::ElementWise { a, sa, b, sb, .. } => {
                if sa != sb {
                    return Err(format!(
                        "element-wise needs equal shapes: {} is {}, {} is {}",
                        a.0,
                        dims(sa),
                        b.0,
                        dims(sb)
                    ));
                }
            }
            VectorOp::Dot { a, sa, b, sb } => {
                let vectors =
                    matches!(sa, VectorShape::Vector(_)) && matches!(sb, VectorShape::Vector(_));
                if !vectors || sa != sb {
                    return Err(format!(
                        "dot product needs two equal-length vectors: {} is {}, {} is {}",
                        a.0,
                        dims(sa),
                        b.0,
                        dims(sb)
                    ));
                }
            }
            VectorOp::Cross { a, sa, b, sb } => {
                let ok = *sa == VectorShape::Vector(3) && *sb == VectorShape::Vector(3);
                if !ok {
                    return Err(format!(
                        "cross product needs two 3-vectors: {} is {}, {} is {}",
                        a.0,
                        dims(sa),
                        b.0,
                        dims(sb)
                    ));
                }
            }
            VectorOp::MatMul { a, sa, b, sb } => {
                let (VectorShape::Matrix { cols: ka, .. }, VectorShape::Matrix { rows: kb, .. }) =
                    (sa, sb)
                else {
                    return Err("matrix multiply needs two matrices".to_string());
                };
                if ka != kb {
                    return Err(format!(
                        "matrix multiply needs A.cols == B.rows: {} is {}, {} is {}",
                        a.0,
                        dims(sa),
                        b.0,
                        dims(sb)
                    ));
                }
            }
            VectorOp::Transpose { a, sa } => {
                if !matches!(sa, VectorShape::Matrix { .. }) {
                    return Err(format!("transpose needs a matrix: {} is {}", a.0, dims(sa)));
                }
            }
            VectorOp::ElementIndex { a, sa, index } => {
                if *index >= sa.len() {
                    return Err(format!(
                        "element index {index} out of range: {} has {} elements",
                        a.0,
                        sa.len()
                    ));
                }
            }
            VectorOp::Norm { a, sa } => {
                if !matches!(sa, VectorShape::Vector(_)) {
                    return Err(format!("norm needs a vector: {} is {}", a.0, dims(sa)));
                }
            }
            VectorOp::ScalarBroadcast { .. } => {}
        }
        Ok(())
    }
}

/// Mathematical operation that defines how a math trace is computed from inputs.
///
/// Each variant describes a different computation. Note which kinds are
/// stateless and can be fully recomputed on the union grid (Add, Multiply,
/// Divide, Differentiate) versus which require persistent runtime state and
/// incremental processing (Integrate, Filter, MinMax).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MathKind {
    /// Sum or difference of N traces: sum_i (sign_i * x_i)
    Add { inputs: Vec<(TraceRef, f64)> },
    /// Multiply two traces
    Multiply { a: TraceRef, b: TraceRef },
    /// Divide two traces (a/b)
    Divide { a: TraceRef, b: TraceRef },
    /// Numerical derivative of one trace (dy/dt)
    Differentiate { input: TraceRef },
    /// Numerical integral of one trace (∫ y dt), optional initial value
    Integrate { input: TraceRef, y0: f64 },
    /// IIR filter on one trace
    Filter { input: TraceRef, kind: FilterKind },
    /// Track min/max with optional exponential decay (per second)
    /// Track min or max with optional exponential decay (per second)
    MinMax {
        input: TraceRef,
        decay_per_sec: Option<f64>,
        mode: MinMaxMode,
    },
    /// Free-form expression over traces (`{name}`), `t`, `pi`, `e` and
    /// functions; see [`crate::data::expr`].
    Formula { expr: String },
    /// Vector/matrix operation over declared trace groups. Scalar-output
    /// ops (dot, norm, element pick) produce one trace under the def's
    /// name; group-output ops (element-wise, cross, matmul, transpose,
    /// scalar broadcast) produce `{name}[i]` / `{name}[r,c]` element
    /// traces — see [`MathTrace::compute_outputs`].
    VectorOp { op: VectorOp },
}

/// How the `t` variable in [`MathKind::Formula`] expressions is evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FormulaTimeMode {
    /// `t` is the absolute timestamp in seconds (the sample's x value).
    #[default]
    Absolute,
    /// `t` is seconds since a resettable origin — auto-initialized to the
    /// first buffered timestamp and moved to the newest sample by reset.
    Resettable,
}

/// Fully-defined math trace configuration.
///
/// This is the serializable description exposed to UI and persisted state. It
/// contains a human-facing name, an optional color hint and the `MathKind`
/// which specifies the actual computation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MathTrace {
    pub name: TraceRef,
    pub kind: MathKind,
    /// `t` semantics for [`MathKind::Formula`] (ignored by other kinds).
    #[serde(default)]
    pub time_mode: FormulaTimeMode,
    /// Runtime origin for [`FormulaTimeMode::Resettable`]: `t` evaluates to
    /// `timestamp - t_origin`. `None` auto-initializes to the first grid
    /// timestamp on the next compute. Not persisted.
    #[serde(skip)]
    pub t_origin: Option<f64>,
    /// Runtime accumulators for `minh`/`maxh` call sites in
    /// [`MathKind::Formula`] expressions (running extremes over the whole
    /// evaluated history). Not persisted.
    #[serde(skip)]
    pub hist_state: crate::data::expr::HistState,
    /// Last shape-validation error for [`MathKind::VectorOp`] defs (e.g.
    /// mismatched operand shapes). Surfaced in the math panel; not
    /// persisted.
    #[serde(skip)]
    pub compute_error: Option<String>,
    /// Global-axis generation at which this definition last performed a full
    /// rebuild. Runtime-only incremental evaluation state; not persisted.
    #[serde(skip)]
    pub last_axis_generation: Option<u64>,
}

/// Compute a math trace from the provided `sources`.
///
/// Each source trace is provided as a map entry of `[t, y]` pairs with
/// monotonically increasing timestamps. The result is densely sampled at the
/// union of timestamps across inputs, using last-sample hold for absent
/// channels at a time.
///
/// If `sources` contains an entry under this trace's own name it is used as the
/// previously computed output: stateful operations (Filter/Integrate/MinMax)
/// reconstruct their state from it so that only newly appended input samples
/// are processed. Stateless operations (Add/Multiply/Divide/Differentiate) are
/// recomputed fully on the union of timestamps each call.
impl MathTrace {
    pub fn new(name: TraceRef, kind: MathKind) -> Self {
        Self {
            name,
            kind,
            time_mode: FormulaTimeMode::Absolute,
            t_origin: None,
            hist_state: crate::data::expr::HistState::default(),
            compute_error: None,
            last_axis_generation: None,
        }
    }

    /// Reset the runtime state that isn't part of the persisted definition:
    /// the resettable-`t` origin (restarts `t` at 0 on next compute) and the
    /// `minh`/`maxh` accumulators.
    pub fn reset_runtime_state(&mut self) {
        self.t_origin = None;
        self.hist_state.slots.clear();
    }

    pub fn compute_math_trace(
        &mut self,
        sources: &HashMap<TraceRef, Vec<[f64; 2]>>,
    ) -> Vec<[f64; 2]> {
        // Multi-output vector ops go through `compute_vector`; scalar
        // outputs land under `self.name`, group ops produce no own-name
        // trace (their `name[i]` elements carry the data).
        if matches!(self.kind, MathKind::VectorOp { .. }) {
            return self
                .compute_vector(sources)
                .into_iter()
                .find(|(n, _)| *n == self.name)
                .map(|(_, pts)| pts)
                .unwrap_or_default();
        }

        let mut out = if let Some(points) = sources.get(&self.name) {
            points.clone()
        } else {
            Vec::new()
        };

        // Helper: find the first index in a sorted slice where timestamp > t.
        // Returns 0 if all elements are <= t (meaning nothing to skip).
        let skip_until = |data: &[[f64; 2]], t: f64| -> usize {
            if data.is_empty() {
                return 0;
            }
            data.partition_point(|p| p[0] <= t)
        };

        match &self.kind {
            MathKind::Add { inputs } => {
                let used_sources: Vec<&[[f64; 2]]> = inputs
                    .iter()
                    .filter_map(|(r, _k)| sources.get(r).map(|v| v.as_slice()))
                    .collect();

                if used_sources.is_empty() {
                    return out;
                }

                // Merge only timestamps after the last output point — the
                // incremental tail, not the whole history.
                let grid: Vec<f64> =
                    MathTrace::union_times(&used_sources, out.last().map(|p| p[0]));

                let mut idx_map: std::collections::HashMap<TraceRef, usize> = HashMap::new();
                for &t in &grid {
                    let mut sum = 0.0;
                    let mut all = true;
                    for (r, k) in inputs {
                        if let Some(src_data) = sources.get(r) {
                            let last_idx = if let Some(idx) = idx_map.get_mut(r) {
                                idx
                            } else {
                                idx_map.insert(r.clone(), 0);
                                idx_map.get_mut(r).unwrap()
                            };
                            if let Some(v) =
                                MathTrace::interpolate_value_at(t, src_data.as_slice(), last_idx)
                            {
                                sum += k * v;
                            } else {
                                all = false;
                                break;
                            }
                        }
                    }
                    if all {
                        out.push([t, sum]);
                    }
                }
            }
            MathKind::Multiply { a, b } => {
                if let (Some(src_a), Some(src_b)) = (sources.get(a), sources.get(b)) {
                    let grid: Vec<f64> = MathTrace::union_times(
                        &[src_a.as_slice(), src_b.as_slice()],
                        out.last().map(|p| p[0]),
                    );

                    let mut idx_a = 0usize;
                    let mut idx_b = 0usize;
                    for &t in &grid {
                        if let (Some(va), Some(vb)) = (
                            MathTrace::interpolate_value_at(t, src_a.as_slice(), &mut idx_a),
                            MathTrace::interpolate_value_at(t, src_b.as_slice(), &mut idx_b),
                        ) {
                            out.push([t, va * vb]);
                        }
                    }
                } else {
                    return out;
                }
            }
            MathKind::Divide { a, b } => {
                if let (Some(src_a), Some(src_b)) = (sources.get(a), sources.get(b)) {
                    let grid: Vec<f64> = MathTrace::union_times(
                        &[src_a.as_slice(), src_b.as_slice()],
                        out.last().map(|p| p[0]),
                    );

                    let mut idx_a = 0usize;
                    let mut idx_b = 0usize;
                    for &t in &grid {
                        if let (Some(va), Some(vb)) = (
                            MathTrace::interpolate_value_at(t, src_a.as_slice(), &mut idx_a),
                            MathTrace::interpolate_value_at(t, src_b.as_slice(), &mut idx_b),
                        ) {
                            if vb.abs() > 1e-12 {
                                out.push([t, va / vb]);
                            }
                        }
                    }
                } else {
                    return out;
                }
            }
            MathKind::Differentiate { input } => {
                if let Some(src) = sources.get(input) {
                    // Skip already-processed samples via binary search.
                    let start = if let Some(last) = out.last() {
                        skip_until(src.as_slice(), last[0])
                    } else {
                        0
                    };

                    // Initialize prev from the sample just before start, if available.
                    let mut prev: Option<(f64, f64)> = if start > 0 {
                        Some((src[start - 1][0], src[start - 1][1]))
                    } else {
                        None
                    };

                    for &p in src.iter().skip(start) {
                        let t = p[0];
                        let v = p[1];
                        if let Some((t0, v0)) = prev {
                            let dt = t - t0;
                            if dt > 0.0 {
                                out.push([t, (v - v0) / dt]);
                            }
                        }
                        prev = Some((t, v));
                    }
                } else {
                    return out;
                }
            }
            MathKind::Integrate { input, y0 } => {
                if let Some(src) = sources.get(input) {
                    let start = if let Some(last) = out.last() {
                        skip_until(src.as_slice(), last[0])
                    } else {
                        0
                    };

                    let mut prev: Option<(f64, f64)> = if start > 0 {
                        Some((src[start - 1][0], src[start - 1][1]))
                    } else {
                        None
                    };
                    let mut accum = if out.is_empty() {
                        *y0
                    } else {
                        out.last().unwrap()[1]
                    };
                    for &p in src.iter().skip(start) {
                        let t = p[0];
                        let v = p[1];
                        if let Some((t0, v0)) = prev {
                            let dt = t - t0;
                            if dt > 0.0 {
                                accum += 0.5 * (v + v0) * dt;
                                out.push([t, accum]);
                            }
                        } else if out.is_empty() {
                            out.push([t, accum]);
                        }
                        prev = Some((t, v));
                    }
                } else {
                    return out;
                }
            }
            MathKind::Filter { input, kind } => {
                let data: &Vec<[f64; 2]> = match sources.get(input) {
                    Some(v) => v,
                    None => return out,
                };
                // Reconstruct delay elements (x1,x2,y1,y2) and last processed time
                // from existing output `out` if available.
                let mut x1: f64 = 0.0;
                let mut x2: f64 = 0.0;
                let mut y1: f64 = 0.0;
                let mut y2: f64 = 0.0;
                let mut x1b: f64 = 0.0;
                let mut x2b: f64 = 0.0;
                let mut y1b: f64 = 0.0;
                let mut y2b: f64 = 0.0;
                let mut last_t: Option<f64> = None;
                let mut start_idx: usize = 0;

                if !out.is_empty() {
                    // Helper to find index of exact timestamp (or next greater) in `data`.
                    let find_idx = |t: f64, d: &Vec<[f64; 2]>| -> Option<usize> {
                        match d.binary_search_by(|p| p[0].partial_cmp(&t).unwrap()) {
                            Ok(i) => Some(i),
                            Err(i) => {
                                // If timestamp wasn't found exactly, try to align to previous if equal within epsilon
                                if i > 0 && (d[i - 1][0] - t).abs() < 1e-12 {
                                    Some(i - 1)
                                } else {
                                    None
                                }
                            }
                        }
                    };

                    // Use last output sample as y1 at time t1
                    let (t1, y1v) = {
                        let p = out.last().copied().unwrap();
                        (p[0], p[1])
                    };
                    if let Some(i1) = find_idx(t1, data) {
                        y1 = y1v;
                        x1 = data[i1][1];
                        last_t = Some(t1);
                        start_idx = i1.saturating_add(1);
                    }

                    // If we have at least two outputs, set y2/x2 from the previous one
                    if out.len() >= 2 {
                        let (t2, y2v) = {
                            let p = out[out.len() - 2];
                            (p[0], p[1])
                        };
                        if let Some(i2) = find_idx(t2, data) {
                            y2 = y2v;
                            x2 = data[i2][1];
                            // Ensure start index is beyond both recovered points
                            start_idx = start_idx.max(i2.saturating_add(1));
                        }
                    }
                }

                for p in data.iter().skip(start_idx) {
                    let t = p[0];
                    let x = p[1];

                    // Derive dt from last processed timestamp; if none exists use
                    // a small default dt to avoid divide-by-zero. We clamp dt to a
                    // minimum of 1e-9 to avoid super-large computed coefficients on
                    // nearly-zero intervals.
                    let dt = if let Some(t0) = last_t {
                        (t - t0).max(1e-9)
                    } else {
                        // Reasonable small dt for the first sample; exact value
                        // isn't critical because the first output is primarily
                        // driven by initial conditions.
                        1e-3
                    };

                    // Compute filter coefficients for the current dt and run one
                    // step of the direct-form I biquad.
                    let y = match kind {
                        FilterKind::Lowpass { cutoff_hz } => {
                            let p = MathTrace::first_order_lowpass(*cutoff_hz, dt);
                            MathTrace::biquad_step(p, x, x1, x2, y1, y2)
                        }
                        FilterKind::Highpass { cutoff_hz } => {
                            let p = MathTrace::first_order_highpass(*cutoff_hz, dt);
                            MathTrace::biquad_step(p, x, x1, x2, y1, y2)
                        }
                        FilterKind::Bandpass {
                            low_cut_hz,
                            high_cut_hz,
                        } => {
                            // Implement bandpass as cascade: highpass -> lowpass.
                            let p1 = MathTrace::first_order_highpass(*low_cut_hz, dt);
                            let z1 = MathTrace::biquad_step(p1, x, x1, x2, y1, y2);
                            let p2 = MathTrace::first_order_lowpass(*high_cut_hz, dt);
                            MathTrace::biquad_step(p2, z1, x1b, x2b, y1b, y2b)
                        }
                        FilterKind::BiquadLowpass { cutoff_hz, q } => {
                            let p = MathTrace::biquad_lowpass(*cutoff_hz, *q, dt);
                            MathTrace::biquad_step(p, x, x1, x2, y1, y2)
                        }
                        FilterKind::BiquadHighpass { cutoff_hz, q } => {
                            let p = MathTrace::biquad_highpass(*cutoff_hz, *q, dt);
                            MathTrace::biquad_step(p, x, x1, x2, y1, y2)
                        }
                        FilterKind::BiquadBandpass { center_hz, q } => {
                            let p = MathTrace::biquad_bandpass(*center_hz, *q, dt);
                            MathTrace::biquad_step(p, x, x1, x2, y1, y2)
                        }
                        FilterKind::Custom { params } => {
                            MathTrace::biquad_step(*params, x, x1, x2, y1, y2)
                        }
                    };

                    // Advance delay-line state. Bandpass uses a cascade so we must
                    // update both primary and secondary sections using the
                    // intermediate z1 value computed above.
                    match kind {
                        FilterKind::Bandpass { .. } => {
                            // Recompute the first section step to obtain the z1 used
                            // as input to the second section when updating the
                            // internal delay elements.
                            let p1 = if let FilterKind::Bandpass { low_cut_hz, .. } = kind {
                                MathTrace::first_order_highpass(*low_cut_hz, dt)
                            } else {
                                MathTrace::first_order_highpass(1.0, dt)
                            };
                            let z1 = MathTrace::biquad_step(p1, x, x1, x2, y1, y2);
                            x2 = x1;
                            x1 = x;
                            y2 = y1;
                            y1 = z1;
                            x2b = x1b;
                            x1b = z1;
                            y2b = y1b;
                            y1b = y;
                        }
                        _ => {
                            x2 = x1;
                            x1 = x;
                            y2 = y1;
                            y1 = y;
                        }
                    }

                    last_t = Some(t);
                    out.push([t, y]);
                }
                // No persistent state updates: this variant reconstructs state each call.
            }
            MathKind::MinMax {
                input,
                decay_per_sec,
                mode,
            } => {
                if let Some(src) = sources.get(input) {
                    let start = if let Some(last) = out.last() {
                        skip_until(src.as_slice(), last[0])
                    } else {
                        0
                    };

                    let mut prev: Option<(f64, f64)> = if start > 0 {
                        Some((src[start - 1][0], src[start - 1][1]))
                    } else {
                        None
                    };
                    let mut minmax = if out.is_empty() {
                        src.first().map(|p| p[1]).unwrap_or(0.0)
                    } else {
                        out.last().unwrap()[1]
                    };

                    for &p in src.iter().skip(start) {
                        let t = p[0];
                        let v = p[1];

                        minmax = match mode {
                            MinMaxMode::Min => minmax.min(v),
                            MinMaxMode::Max => minmax.max(v),
                        };

                        if let (Some((t0, _v0)), Some(decay)) = (prev, decay_per_sec) {
                            let dt = t - t0;
                            if dt > 0.0 {
                                let k = (-decay * dt).exp();
                                minmax = match mode {
                                    MinMaxMode::Min => minmax * k + v * (1.0 - k),
                                    MinMaxMode::Max => minmax * k + v * (1.0 - k),
                                };
                            }
                        }

                        out.push([t, minmax]);
                        prev = Some((t, v));
                    }
                } else {
                    return out;
                }
            }
            MathKind::Formula { expr } => {
                let ast = match crate::data::expr::parse(expr) {
                    Ok(ast) => ast,
                    // Invalid formulas produce no output; the panel surfaces
                    // the parse error while editing.
                    Err(_) => return out,
                };
                let refs = ast.referenced_traces();

                // Sample on the union of the referenced traces' timestamps.
                // For formulas without trace references (e.g. `sin(2*pi*t)`),
                // fall back to the union of all provided sources so pure f(t)
                // expressions still produce a meaningful grid. Only
                // timestamps after the last output point are merged — the
                // incremental tail, not the whole history.
                let slices: Vec<&[[f64; 2]]> = if refs.is_empty() {
                    let s: Vec<_> = sources
                        .iter()
                        .filter(|(k, _)| **k != self.name)
                        .map(|(_, v)| v.as_slice())
                        .collect();
                    if s.is_empty() {
                        return out;
                    }
                    s
                } else {
                    let s: Vec<_> = refs
                        .iter()
                        .filter_map(|r| sources.get(r).map(|v| v.as_slice()))
                        .collect();
                    if s.is_empty() {
                        return out;
                    }
                    s
                };
                let grid: Vec<f64> = MathTrace::union_times(&slices, out.last().map(|p| p[0]));

                // `t` is either the absolute timestamp (mode Absolute) or
                // seconds since `t_origin` (mode Resettable). A missing origin
                // lazily initializes to the first source timestamp so t
                // starts at 0; "reset" moves it to the newest sample.
                let t_offset = match self.time_mode {
                    FormulaTimeMode::Absolute => 0.0,
                    FormulaTimeMode::Resettable => match self.t_origin {
                        Some(o) => o,
                        None => {
                            let first = slices
                                .iter()
                                .filter_map(|s| s.first().map(|p| p[0]))
                                .fold(f64::INFINITY, f64::min);
                            let o = if first.is_finite() { first } else { 0.0 };
                            self.t_origin = Some(o);
                            o
                        }
                    },
                };

                let mut idx_map: std::collections::HashMap<TraceRef, usize> = HashMap::new();
                let hist = &mut self.hist_state;
                for &t in &grid {
                    let v = ast.eval_ctx(
                        t - t_offset,
                        &mut |name: &TraceRef| {
                            let src = sources.get(name)?;
                            let idx = idx_map.entry(name.clone()).or_insert(0);
                            MathTrace::interpolate_value_at(t, src.as_slice(), idx)
                        },
                        hist,
                    );
                    if v.is_finite() {
                        out.push([t, v]);
                    }
                }
            }
            MathKind::VectorOp { .. } => unreachable!("handled above"),
        }

        out
    }

    /// Trace names this def produces under its own name — one scalar
    /// output for regular kinds and scalar-output vector ops, or the
    /// `{name}[i]` / `{name}[r,c]` element list for group-output vector
    /// ops and vector/matrix-valued formulas.
    pub fn output_trace_names(&self, vectors: &VectorRegistry) -> Vec<TraceRef> {
        match self.output_group_shape(vectors) {
            Some(shape) => (0..shape.len())
                .map(|k| element_name_at(&self.name.0, shape, k))
                .collect(),
            None => vec![self.name.clone()],
        }
    }

    /// The declared output group shape this def produces, if any.
    ///
    /// Vector ops report their static output shape; formulas infer theirs
    /// from the declared shapes of the groups they reference. `None` means
    /// a single scalar output under `self.name`.
    pub fn output_group_shape(&self, vectors: &VectorRegistry) -> Option<VectorShape> {
        match &self.kind {
            MathKind::VectorOp { op } => op.output_shape(),
            MathKind::Formula { expr } => crate::data::expr::parse(expr).ok().and_then(|ast| {
                ast.infer_shape(&|n| vectors.group(n).map(|g| g.shape))
                    .to_vector_shape()
            }),
            _ => None,
        }
    }

    /// Compute every output this def produces. For scalar kinds this is a
    /// single `(name, points)` pair (same as [`Self::compute_math_trace`]);
    /// vector ops and vector/matrix-valued formulas produce several element
    /// outputs, each appending incrementally from its previous output found
    /// in `sources`.
    pub fn compute_outputs(
        &mut self,
        sources: &HashMap<TraceRef, Vec<[f64; 2]>>,
        vectors: &VectorRegistry,
    ) -> Vec<(TraceRef, Vec<[f64; 2]>)> {
        if matches!(self.kind, MathKind::VectorOp { .. }) {
            self.compute_vector(sources)
        } else if matches!(self.kind, MathKind::Formula { .. }) {
            self.compute_formula_outputs(sources, vectors)
        } else {
            vec![(self.name.clone(), self.compute_math_trace(sources))]
        }
    }

    /// Formula evaluation with [`crate::data::expr::Value`] semantics:
    /// references to declared group bases assemble vectors/matrices from
    /// their element traces, so `{pos} * {vel}` is element-wise and
    /// `dot({pos}, {vel})` yields a scalar.
    ///
    /// Scalar results land under `self.name`; vector/matrix results fan out
    /// to `name[i]` / `name[r,c]` element traces (the shape comes from
    /// [`Expr::infer_shape`], matching the names `output_trace_names`
    /// reports). Each element resumes from its previous output in
    /// `sources`, like [`Self::compute_vector`].
    fn compute_formula_outputs(
        &mut self,
        sources: &HashMap<TraceRef, Vec<[f64; 2]>>,
        vectors: &VectorRegistry,
    ) -> Vec<(TraceRef, Vec<[f64; 2]>)> {
        let MathKind::Formula { expr } = self.kind.clone() else {
            return Vec::new();
        };
        let ast = match crate::data::expr::parse(&expr) {
            Ok(ast) => ast,
            // Invalid formulas produce no output; the panel surfaces the
            // parse error while editing.
            Err(_) => {
                return vec![(
                    self.name.clone(),
                    sources.get(&self.name).cloned().unwrap_or_default(),
                )];
            }
        };

        let inferred = ast.infer_shape(&|n| vectors.group(n).map(|g| g.shape));
        let out_shape = inferred.to_vector_shape().unwrap_or(VectorShape::Vector(1));
        let is_scalar_out = inferred.to_vector_shape().is_none();
        let out_names: Vec<TraceRef> = if is_scalar_out {
            vec![self.name.clone()]
        } else {
            (0..out_shape.len())
                .map(|k| element_name_at(&self.name.0, out_shape, k))
                .collect()
        };
        let mut outs: Vec<Vec<[f64; 2]>> = out_names
            .iter()
            .map(|n| sources.get(n).cloned().unwrap_or_default())
            .collect();

        // Union grid over referenced traces. Group bases expand to their
        // element traces; with no references at all (pure f(t)), fall back
        // to every source except this def's own outputs.
        let refs = ast.referenced_traces();
        let slices: Vec<&[[f64; 2]]> = if refs.is_empty() {
            let s: Vec<_> = sources
                .iter()
                .filter(|(k, _)| {
                    **k != self.name
                        && crate::data::vector::parse_element_name(k.as_str())
                            .is_none_or(|(b, _)| b != self.name.0)
                })
                .map(|(_, v)| v.as_slice())
                .collect();
            if s.is_empty() {
                return out_names.into_iter().zip(outs).collect();
            }
            s
        } else {
            let s: Vec<_> = refs
                .iter()
                .flat_map(|r| {
                    if let Some(g) = vectors.group(r) {
                        g.elements
                            .iter()
                            .filter_map(|e| sources.get(e).map(|v| v.as_slice()))
                            .collect::<Vec<_>>()
                    } else {
                        sources
                            .get(r)
                            .map(|v| vec![v.as_slice()])
                            .unwrap_or_default()
                    }
                })
                .collect();
            if s.is_empty() {
                return out_names.into_iter().zip(outs).collect();
            }
            s
        };
        // Recompute from the earliest output tail so every element stays
        // aligned even when one output ran ahead.
        let after = outs
            .iter()
            .filter_map(|o| o.last().map(|p| p[0]))
            .reduce(f64::min);
        let grid = Self::union_times(&slices, after);

        // `t` is either the absolute timestamp (mode Absolute) or seconds
        // since `t_origin` (mode Resettable) — same convention as the
        // scalar formula path in `compute_math_trace`.
        let t_offset = match self.time_mode {
            FormulaTimeMode::Absolute => 0.0,
            FormulaTimeMode::Resettable => match self.t_origin {
                Some(o) => o,
                None => {
                    let first = slices
                        .iter()
                        .filter_map(|s| s.first().map(|p| p[0]))
                        .fold(f64::INFINITY, f64::min);
                    let o = if first.is_finite() { first } else { 0.0 };
                    self.t_origin = Some(o);
                    o
                }
            },
        };

        let mut idx_map: HashMap<TraceRef, usize> = HashMap::new();
        let hist = &mut self.hist_state;
        for &t in &grid {
            let v = ast.eval_value_ctx(
                t - t_offset,
                &mut |name: &TraceRef, t: f64| {
                    // Declared group base → assemble the vector/matrix from
                    // its element traces; missing elements become NaN so
                    // only the affected elements gap out.
                    if let Some(g) = vectors.group(name) {
                        let vals: Vec<f64> = g
                            .elements
                            .iter()
                            .map(|el| {
                                sources
                                    .get(el)
                                    .and_then(|s| {
                                        let idx = idx_map.entry(el.clone()).or_insert(0);
                                        Self::interpolate_value_at(t, s.as_slice(), idx)
                                    })
                                    .unwrap_or(f64::NAN)
                            })
                            .collect();
                        return Some(match g.shape {
                            VectorShape::Vector(_) => crate::data::expr::Value::Vector(vals),
                            VectorShape::Matrix { rows, cols } => {
                                crate::data::expr::Value::Matrix {
                                    rows,
                                    cols,
                                    data: vals,
                                }
                            }
                        });
                    }
                    let src = sources.get(name)?;
                    let idx = idx_map.entry(name.clone()).or_insert(0);
                    Self::interpolate_value_at(t, src.as_slice(), idx)
                        .map(crate::data::expr::Value::Scalar)
                },
                hist,
            );
            match v {
                crate::data::expr::Value::Scalar(x) => {
                    if is_scalar_out && x.is_finite() {
                        let out = &mut outs[0];
                        if out.last().is_none_or(|p| p[0] < t) {
                            out.push([t, x]);
                        }
                    }
                }
                crate::data::expr::Value::Vector(vals) => {
                    for (k, out) in outs.iter_mut().enumerate() {
                        if let Some(&x) = vals.get(k) {
                            if x.is_finite() && out.last().is_none_or(|p| p[0] < t) {
                                out.push([t, x]);
                            }
                        }
                    }
                }
                crate::data::expr::Value::Matrix { data, .. } => {
                    for (k, out) in outs.iter_mut().enumerate() {
                        if let Some(&x) = data.get(k) {
                            if x.is_finite() && out.last().is_none_or(|p| p[0] < t) {
                                out.push([t, x]);
                            }
                        }
                    }
                }
            }
        }

        out_names.into_iter().zip(outs).collect()
    }

    /// Stateless union-grid evaluation shared by all [`VectorOp`] kinds:
    /// inputs are interpolated per timestamp; elements whose operands are
    /// absent at `t` simply emit no point at `t`.
    fn compute_vector(
        &mut self,
        sources: &HashMap<TraceRef, Vec<[f64; 2]>>,
    ) -> Vec<(TraceRef, Vec<[f64; 2]>)> {
        let MathKind::VectorOp { op } = self.kind.clone() else {
            return Vec::new();
        };
        let out_names = op.output_names(&self.name);
        if let Err(e) = op.validate() {
            self.compute_error = Some(e);
            return out_names.into_iter().map(|n| (n, Vec::new())).collect();
        }
        self.compute_error = None;

        // Previous outputs let each element resume from its own tail.
        let mut outs: Vec<Vec<[f64; 2]>> = out_names
            .iter()
            .map(|n| sources.get(n).cloned().unwrap_or_default())
            .collect();

        let input_names = op.input_names();
        let slices: Vec<&[[f64; 2]]> = input_names
            .iter()
            .filter_map(|n| sources.get(n).map(|v| v.as_slice()))
            .collect();
        if slices.is_empty() {
            return out_names.into_iter().zip(outs).collect();
        }
        // Recompute from the earliest output tail so every element stays
        // aligned even when one output ran ahead.
        let after = outs
            .iter()
            .filter_map(|o| o.last().map(|p| p[0]))
            .reduce(f64::min);
        let grid = Self::union_times(&slices, after);

        let mut idx_map: HashMap<TraceRef, usize> = HashMap::new();
        let mut eval_at = |t: f64, name: &TraceRef| -> Option<f64> {
            let src = sources.get(name)?;
            let idx = idx_map.entry(name.clone()).or_insert(0);
            MathTrace::interpolate_value_at(t, src.as_slice(), idx)
        };
        // Only append strictly-newer timestamps — an output whose tail
        // was already past `t` keeps its points (grid starts at min tail).
        let push = |out: &mut Vec<[f64; 2]>, t: f64, v: f64| {
            if out.last().is_none_or(|p| p[0] < t) {
                out.push([t, v]);
            }
        };

        let vec_at = |t: f64,
                      base: &TraceRef,
                      shape: &VectorShape,
                      eval_at: &mut dyn FnMut(f64, &TraceRef) -> Option<f64>| {
            (0..shape.len())
                .map(|k| eval_at(t, &element_name_at(&base.0, *shape, k)))
                .collect::<Vec<Option<f64>>>()
        };

        for &t in &grid {
            match &op {
                VectorOp::ElementWise {
                    a,
                    sa,
                    b,
                    sb,
                    op: bop,
                } => {
                    for (k, out) in outs.iter_mut().enumerate().take(sa.len()) {
                        let va = eval_at(t, &element_name_at(&a.0, *sa, k));
                        let vb = eval_at(t, &element_name_at(&b.0, *sb, k));
                        if let (Some(x), Some(y)) = (va, vb) {
                            if let Some(v) = bop.apply(x, y) {
                                push(out, t, v);
                            }
                        }
                    }
                }
                VectorOp::ScalarBroadcast { a, sa, s, op: bop } => {
                    if let Some(vs) = eval_at(t, s) {
                        for (k, out) in outs.iter_mut().enumerate().take(sa.len()) {
                            if let Some(x) = eval_at(t, &element_name_at(&a.0, *sa, k)) {
                                if let Some(v) = bop.apply(x, vs) {
                                    push(out, t, v);
                                }
                            }
                        }
                    }
                }
                VectorOp::Dot { a, sa, b, sb } => {
                    let va = vec_at(t, a, sa, &mut eval_at);
                    let vb = vec_at(t, b, sb, &mut eval_at);
                    if va.iter().all(Option::is_some) && vb.iter().all(Option::is_some) {
                        let dot = va
                            .iter()
                            .zip(vb.iter())
                            .map(|(x, y)| x.unwrap() * y.unwrap())
                            .sum();
                        push(&mut outs[0], t, dot);
                    }
                }
                VectorOp::Cross { a, sa, b, sb } => {
                    let va = vec_at(t, a, sa, &mut eval_at);
                    let vb = vec_at(t, b, sb, &mut eval_at);
                    if va.iter().all(Option::is_some) && vb.iter().all(Option::is_some) {
                        let (ax, ay, az) = (va[0].unwrap(), va[1].unwrap(), va[2].unwrap());
                        let (bx, by, bz) = (vb[0].unwrap(), vb[1].unwrap(), vb[2].unwrap());
                        let c = [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx];
                        for (k, v) in c.into_iter().enumerate() {
                            push(&mut outs[k], t, v);
                        }
                    }
                }
                VectorOp::Norm { a, sa } => {
                    let va = vec_at(t, a, sa, &mut eval_at);
                    if va.iter().all(Option::is_some) {
                        let n2: f64 = va.iter().map(|x| x.unwrap() * x.unwrap()).sum();
                        push(&mut outs[0], t, n2.sqrt());
                    }
                }
                VectorOp::MatMul { a, sa, b, sb } => {
                    let (
                        VectorShape::Matrix { rows: ra, cols: ka },
                        VectorShape::Matrix { rows: kb, cols: cb },
                    ) = (*sa, *sb)
                    else {
                        unreachable!("validate() guarantees matrix shapes");
                    };
                    debug_assert_eq!(ka, kb);
                    let va = vec_at(t, a, sa, &mut eval_at);
                    let vb = vec_at(t, b, sb, &mut eval_at);
                    if va.iter().all(Option::is_some) && vb.iter().all(Option::is_some) {
                        for r in 0..ra {
                            for c in 0..cb {
                                let mut acc = 0.0;
                                for k in 0..ka {
                                    acc += va[r * ka + k].unwrap() * vb[k * cb + c].unwrap();
                                }
                                push(&mut outs[r * cb + c], t, acc);
                            }
                        }
                    }
                }
                VectorOp::Transpose { a, sa } => {
                    let VectorShape::Matrix { rows, cols } = *sa else {
                        unreachable!("validate() guarantees a matrix shape");
                    };
                    for r in 0..rows {
                        for c in 0..cols {
                            if let Some(x) = eval_at(t, &element_name_at(&a.0, *sa, r * cols + c)) {
                                push(&mut outs[c * rows + r], t, x);
                            }
                        }
                    }
                }
                VectorOp::ElementIndex { a, sa, index } => {
                    if let Some(x) = eval_at(t, &element_name_at(&a.0, *sa, *index)) {
                        push(&mut outs[0], t, x);
                    }
                }
            }
        }

        out_names.into_iter().zip(outs).collect()
    }

    /// Union of the timestamps of `sources` that are `> after`, sorted
    /// ascending. `None` merges all timestamps.
    ///
    /// Each input is individually sorted by x, so this is a k-way merge —
    /// O(total_points × num_sources) instead of the previous
    /// collect+sort+dedup (O(total log total) plus a large allocation churn),
    /// which ran every frame for stateless math traces. Passing the last
    /// output timestamp as `after` skips straight to the new tail via
    /// binary search — incremental computes stay O(new_points × num_sources).
    /// Timestamps closer than 1e-15 are treated as equal (first wins).
    fn union_times(sources: &[&[[f64; 2]]], after: Option<f64>) -> Vec<f64> {
        let mut idxs = vec![0usize; sources.len()];
        // Skip straight to the tail beyond `after` — inputs are sorted.
        if let Some(after) = after {
            for (i, s) in sources.iter().enumerate() {
                idxs[i] = s.partition_point(|p| p[0] <= after);
            }
        }
        let total: usize = sources
            .iter()
            .enumerate()
            .map(|(i, s)| s.len() - idxs[i])
            .sum();
        let mut v = Vec::with_capacity(total);
        loop {
            let mut min_t = f64::INFINITY;
            let mut min_i = usize::MAX;
            for (i, s) in sources.iter().enumerate() {
                let idx = idxs[i];
                if idx < s.len() && s[idx][0] < min_t {
                    min_t = s[idx][0];
                    min_i = i;
                }
            }
            if min_i == usize::MAX {
                break;
            }
            idxs[min_i] += 1;
            if v.last()
                .is_none_or(|&last: &f64| (min_t - last).abs() >= 1e-15)
            {
                v.push(min_t);
            }
        }
        v
    }

    fn interpolate_value_at(t: f64, data: &[[f64; 2]], last_idx: &mut usize) -> Option<f64> {
        if data.is_empty() {
            return None;
        }
        // Return None if out of range
        let n = data.len();
        if n == 0 {
            return None;
        }
        let first_t = data[0][0];
        let last_t = data[n - 1][0];
        if t < first_t || t > last_t {
            return None;
        }

        // Clamp last_idx into valid range
        if *last_idx >= n {
            *last_idx = n - 1;
        }

        // If our cached index is ahead of the requested time, use binary search
        // to find the first index j where time[j] >= t, then interpolate with j-1.
        if data[*last_idx][0] > t {
            // upper_bound: first j such that data[j][0] >= t
            let mut lo = 0usize;
            let mut hi = n; // exclusive
            while lo < hi {
                let mid = (lo + hi) / 2;
                let tm = data[mid][0];
                if tm < t {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let j = lo;
            if j == 0 {
                // t <= first_t and we already handled t < first_t; so t == first_t here
                return Some(data[0][1]);
            }
            if j == n {
                // t >= last_t and we already handled t > last_t; so t == last_t here
                return Some(data[n - 1][1]);
            }
            let i = j - 1;
            *last_idx = i;
            let t0 = data[i][0];
            let v0 = data[i][1];
            let t1 = data[j][0];
            let v1 = data[j][1];
            if t1 == t0 {
                return Some(v0);
            }
            let alpha = (t - t0) / (t1 - t0);
            return Some(v0 + alpha * (v1 - v0));
        }

        // Move forward while the next sample time is still before t
        while *last_idx + 1 < n && data[*last_idx + 1][0] < t {
            *last_idx += 1;
        }

        // Exact match at current or next index
        if data[*last_idx][0] == t {
            return Some(data[*last_idx][1]);
        }
        if *last_idx + 1 < n && data[*last_idx + 1][0] == t {
            *last_idx += 1;
            return Some(data[*last_idx][1]);
        }

        // Interpolate between last_idx and last_idx + 1 if possible
        if *last_idx + 1 < n {
            let t0 = data[*last_idx][0];
            let v0 = data[*last_idx][1];
            let t1 = data[*last_idx + 1][0];
            let v1 = data[*last_idx + 1][1];
            if t1 == t0 {
                return Some(v0);
            }
            let alpha = (t - t0) / (t1 - t0);
            Some(v0 + alpha * (v1 - v0))
        } else {
            // No next point; since t <= last_t and not equal, return None
            None
        }
    }

    /// Return the names of all source traces referenced by this math trace.
    pub fn input_trace_names(&self) -> Vec<TraceRef> {
        match &self.kind {
            MathKind::Add { inputs } => inputs.iter().map(|(r, _)| r.clone()).collect(),
            MathKind::Multiply { a, b } => vec![a.clone(), b.clone()],
            MathKind::Divide { a, b } => vec![a.clone(), b.clone()],
            MathKind::Differentiate { input } => vec![input.clone()],
            MathKind::Integrate { input, .. } => vec![input.clone()],
            MathKind::Filter { input, .. } => vec![input.clone()],
            MathKind::MinMax { input, .. } => vec![input.clone()],
            MathKind::Formula { expr } => crate::data::expr::parse(expr)
                .map(|ast| ast.referenced_traces())
                .unwrap_or_default(),
            MathKind::VectorOp { op } => op.input_names(),
        }
    }

    /// Compute the transitive global-axis dependency set for this math trace.
    ///
    /// `all_defs` is the complete math definition list, allowing references
    /// to other math traces to be resolved recursively. `axis_names` maps the
    /// canonical global axes to their currently published display names; this
    /// preserves correct classification when a user trace collision forces the
    /// `axis-x`/`axis-y`/`axis-z`/`axis-t` fallback names.
    ///
    /// Dependency cycles are cut rather than recursing forever. Unknown or
    /// non-math inputs conservatively count as ordinary streaming data.
    pub fn axis_dependency(
        &self,
        all_defs: &[MathTrace],
        axis_names: &HashMap<GlobalAxis, TraceRef>,
    ) -> AxisDependency {
        let defs: HashMap<TraceRef, &MathTrace> =
            all_defs.iter().map(|def| (def.name.clone(), def)).collect();
        let mut visiting = HashSet::new();
        self.axis_dependency_recursive(&defs, axis_names, &mut visiting)
    }

    fn axis_dependency_recursive(
        &self,
        defs: &HashMap<TraceRef, &MathTrace>,
        axis_names: &HashMap<GlobalAxis, TraceRef>,
        visiting: &mut HashSet<TraceRef>,
    ) -> AxisDependency {
        if !visiting.insert(self.name.clone()) {
            return AxisDependency::default();
        }

        let mut dep = AxisDependency::default();
        let inputs = self.input_trace_names();
        if let MathKind::Formula { expr } = &self.kind {
            if let Ok(ast) = crate::data::expr::parse(expr) {
                accumulate_intrinsic_expr_dependency(&ast, &mut dep);
            }
        }

        for input in inputs {
            if let Some((axis, _)) = axis_names.iter().find(|(_, name)| **name == input) {
                match axis {
                    GlobalAxis::X => dep.x = true,
                    GlobalAxis::Y => dep.y = true,
                    GlobalAxis::Z => dep.z = true,
                    GlobalAxis::T => dep.t = true,
                }
            } else if let Some(math_input) = defs.get(&input) {
                let nested = math_input.axis_dependency_recursive(defs, axis_names, visiting);
                dep.merge(nested);
            } else {
                dep.streaming_data = true;
            }
        }

        visiting.remove(&self.name);
        dep
    }

    /// Build a human-readable formula description for a math trace.
    pub fn math_formula_string(&self) -> String {
        match &self.kind {
            MathKind::Add { inputs } => {
                if inputs.is_empty() {
                    "0".to_string()
                } else {
                    let mut s = String::new();
                    for (i, (r, g)) in inputs.iter().enumerate() {
                        if i > 0 {
                            s.push_str(" + ");
                        }
                        if (*g - 1.0).abs() < 1e-12 {
                            s.push_str(&r.0);
                        } else {
                            s.push_str(&format!("{:.3}*{}", g, r.0));
                        }
                    }
                    s
                }
            }
            MathKind::Multiply { a, b } => format!("{} * {}", a.0, b.0),
            MathKind::Divide { a, b } => format!("{} / {}", a.0, b.0),
            MathKind::Differentiate { input } => format!("d({})/dt", input.0),
            MathKind::Integrate { input, y0 } => format!("∫ {} dt  (y0={:.3})", input.0, y0),
            MathKind::Filter { input, kind } => {
                let k = match kind {
                    FilterKind::Lowpass { cutoff_hz } => format!("LP fc={:.3} Hz", cutoff_hz),
                    FilterKind::Highpass { cutoff_hz } => format!("HP fc={:.3} Hz", cutoff_hz),
                    FilterKind::Bandpass {
                        low_cut_hz,
                        high_cut_hz,
                    } => format!("BP [{:.3},{:.3}] Hz", low_cut_hz, high_cut_hz),
                    FilterKind::BiquadLowpass { cutoff_hz, q } => {
                        format!("BQ-LP fc={:.3} Q={:.3}", cutoff_hz, q)
                    }
                    FilterKind::BiquadHighpass { cutoff_hz, q } => {
                        format!("BQ-HP fc={:.3} Q={:.3}", cutoff_hz, q)
                    }
                    FilterKind::BiquadBandpass { center_hz, q } => {
                        format!("BQ-BP f0={:.3} Q={:.3}", center_hz, q)
                    }
                    FilterKind::Custom { .. } => "Custom biquad".to_string(),
                };
                format!("{} -> {}", input.0, k)
            }
            MathKind::MinMax {
                input,
                decay_per_sec,
                mode,
            } => {
                let mm = match mode {
                    MinMaxMode::Min => "Min",
                    MinMaxMode::Max => "Max",
                };
                match decay_per_sec {
                    Some(d) => format!("{}({}) with decay {:.3} 1/s", mm, input.0, d),
                    None => format!("{}({})", mm, input.0),
                }
            }
            MathKind::Formula { expr } => expr.clone(),
            MathKind::VectorOp { op } => match op {
                VectorOp::ElementWise { a, b, op: bop, .. } => {
                    format!("{}[k] {} {}[k]", a.0, bop.symbol(), b.0)
                }
                VectorOp::ScalarBroadcast { a, s, op: bop, .. } => {
                    format!("{}[k] {} {}", a.0, bop.symbol(), s.0)
                }
                VectorOp::Dot { a, b, .. } => format!("dot({}, {})", a.0, b.0),
                VectorOp::Cross { a, b, .. } => format!("{} × {}", a.0, b.0),
                VectorOp::Norm { a, .. } => format!("‖{}‖", a.0),
                VectorOp::MatMul { a, b, .. } => format!("{} · {}", a.0, b.0),
                VectorOp::Transpose { a, .. } => format!("{}ᵀ", a.0),
                VectorOp::ElementIndex { a, index, .. } => format!("{}[{}]", a.0, index),
            },
        }
    }

    // =============================================================================
    // Filter helper functions (biquad and first-order IIR)
    // =============================================================================

    /// First-order lowpass mapped to a biquad-like parameterization.
    ///
    /// The transform derives a simple one-pole lowpass performed via a direct-form
    /// I biquad with the returned coefficients. `fc` is the cutoff frequency in Hz
    /// and `dt` the sample interval in seconds.
    #[inline]
    fn first_order_lowpass(fc: f64, dt: f64) -> BiquadParams {
        // Bilinear transform of RC lowpass: alpha = dt / (RC + dt), with RC = 1/(2*pi*fc)
        let rc = 1.0 / (2.0 * std::f64::consts::PI * fc.max(1e-9));
        let alpha = dt / (rc + dt);
        // y[n] = y[n-1] + alpha*(x[n] - y[n-1])
        // As biquad: b0=alpha, b1=0, b2=0; a0=1, a1=-(1-alpha), a2=0 (implemented in DF-I helper)
        BiquadParams {
            b: [alpha, 0.0, 0.0],
            a: [1.0, -(1.0 - alpha), 0.0],
        }
    }

    /// First-order highpass mapped to a biquad-like parameterization.
    ///
    /// The transform derives a simple one-pole highpass performed via a direct-form
    /// I biquad with the returned coefficients. `fc` is the cutoff frequency in Hz
    /// and `dt` the sample interval in seconds.
    #[inline]
    fn first_order_highpass(fc: f64, dt: f64) -> BiquadParams {
        let rc = 1.0 / (2.0 * std::f64::consts::PI * fc.max(1e-9));
        let alpha = rc / (rc + dt);
        // y[n] = alpha*(y[n-1] + x[n] - x[n-1])
        BiquadParams {
            b: [alpha, -alpha, 0.0],
            a: [1.0, -alpha, 0.0],
        }
    }

    /// Evaluate one sample of a biquad (Direct Form I) given parameters and
    /// previous delay-line values.
    ///
    /// The function normalizes by `a0` (unless it is extremely close to zero) to
    /// produce the standard difference equation. The caller is responsible for
    /// shifting delay-line values after calling this function (i.e. updating x1,
    /// x2, y1, y2 as appropriate).
    #[inline]
    fn biquad_step(p: BiquadParams, x0: f64, x1: f64, x2: f64, y1: f64, y2: f64) -> f64 {
        let a0 = if p.a[0].abs() < 1e-15 { 1.0 } else { p.a[0] };
        let b0 = p.b[0] / a0;
        let b1 = p.b[1] / a0;
        let b2 = p.b[2] / a0;
        let a1 = p.a[1] / a0;
        let a2 = p.a[2] / a0;
        b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2
    }

    /// RBJ audio EQ cookbook biquad lowpass coefficient generator.
    ///
    /// Uses the RBJ audio EQ cookbook formula adapted to a sampling rate derived
    /// from `dt` (fs = 1/dt). The returned coefficients are in the same [b,a]
    /// layout as `BiquadParams` and should be normalized by a0 when used.
    #[inline]
    fn biquad_lowpass(fc: f64, q: f64, dt: f64) -> BiquadParams {
        let fs = (1.0 / dt).max(1.0);
        let w0 = 2.0 * std::f64::consts::PI * (fc.max(1e-9) / fs);
        let cosw0 = w0.cos();
        let sinw0 = w0.sin();
        let q = q.max(1e-6);
        let alpha = sinw0 / (2.0 * q);
        let b0 = (1.0 - cosw0) * 0.5;
        let b1 = 1.0 - cosw0;
        let b2 = (1.0 - cosw0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cosw0;
        let a2 = 1.0 - alpha;
        BiquadParams {
            b: [b0, b1, b2],
            a: [a0, a1, a2],
        }
    }

    /// RBJ biquad highpass coefficient generator.
    ///
    /// Uses the RBJ audio EQ cookbook formula adapted to a sampling rate derived
    /// from `dt` (fs = 1/dt). The returned coefficients are in the same [b,a]
    /// layout as `BiquadParams` and should be normalized by a0 when used.
    #[inline]
    fn biquad_highpass(fc: f64, q: f64, dt: f64) -> BiquadParams {
        let fs = (1.0 / dt).max(1.0);
        let w0 = 2.0 * std::f64::consts::PI * (fc.max(1e-9) / fs);
        let cosw0 = w0.cos();
        let sinw0 = w0.sin();
        let q = q.max(1e-6);
        let alpha = sinw0 / (2.0 * q);
        let b0 = (1.0 + cosw0) * 0.5;
        let b1 = -(1.0 + cosw0);
        let b2 = (1.0 + cosw0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cosw0;
        let a2 = 1.0 - alpha;
        BiquadParams {
            b: [b0, b1, b2],
            a: [a0, a1, a2],
        }
    }

    /// RBJ biquad bandpass coefficient generator.
    ///
    /// Produces coefficients that implement a band-pass with center frequency `fc`
    /// and quality factor `q` (constant skirt gain, peak gain = Q). As with the
    /// other biquad generators the caller should normalize the coefficients by a0.
    #[inline]
    fn biquad_bandpass(fc: f64, q: f64, dt: f64) -> BiquadParams {
        let fs = (1.0 / dt).max(1.0);
        let w0 = 2.0 * std::f64::consts::PI * (fc.max(1e-9) / fs);
        let cosw0 = w0.cos();
        let sinw0 = w0.sin();
        let q = q.max(1e-6);
        let alpha = sinw0 / (2.0 * q);
        let b0 = alpha;
        let b1 = 0.0;
        let b2 = -alpha;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cosw0;
        let a2 = 1.0 - alpha;
        BiquadParams {
            b: [b0, b1, b2],
            a: [a0, a1, a2],
        }
    }
}

#[cfg(test)]
mod axis_dependency_tests {
    use super::*;

    fn axis_names() -> HashMap<GlobalAxis, TraceRef> {
        [
            (GlobalAxis::X, TraceRef("x".into())),
            (GlobalAxis::Y, TraceRef("axis-y".into())),
            (GlobalAxis::Z, TraceRef("z".into())),
            (GlobalAxis::T, TraceRef("t".into())),
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn transitive_formula_dependency_uses_canonical_and_fallback_names() {
        let defs = vec![
            MathTrace::new(
                TraceRef("g".into()),
                MathKind::Formula {
                    expr: "2*{x} + {axis-y}".into(),
                },
            ),
            MathTrace::new(
                TraceRef("f".into()),
                MathKind::Formula {
                    expr: "sin({g}) + z".into(),
                },
            ),
        ];
        let dep = defs[1].axis_dependency(&defs, &axis_names());
        assert!(dep.x && dep.y && dep.z);
        assert!(!dep.t);
        assert!(!dep.streaming_data);
        assert_eq!(dep.axis_count(), 3);
    }

    #[test]
    fn bare_time_and_streaming_inputs_are_classified() {
        let defs = vec![MathTrace::new(
            TraceRef("f".into()),
            MathKind::Formula {
                expr: "{sensor} + sin(t)".into(),
            },
        )];
        let dep = defs[0].axis_dependency(&defs, &axis_names());
        assert!(dep.t && dep.time_variable && dep.streaming_data);
        assert_eq!(dep.axis_count(), 1);
    }

    #[test]
    fn dependency_cycles_do_not_recurse_forever() {
        let defs = vec![
            MathTrace::new(
                TraceRef("a".into()),
                MathKind::Formula {
                    expr: "{b}+1".into(),
                },
            ),
            MathTrace::new(
                TraceRef("b".into()),
                MathKind::Formula {
                    expr: "{a}+{x}".into(),
                },
            ),
        ];
        let dep = defs[0].axis_dependency(&defs, &axis_names());
        assert!(dep.x);
    }
}
