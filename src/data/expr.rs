//! Formula expressions for math traces: lexer, parser, AST and evaluator.
//!
//! Formulas are free-text math expressions evaluated per-sample on the union of
//! the referenced traces' timestamps. Trace references are written in braces
//! (`{trace name}`) so names may contain spaces or other special characters.
//! Bare words are reserved for the builtins `t` (sample timestamp), `pi`, `e`
//! and the function names listed in [`Func`].
//!
//! Supported syntax:
//! - Binary operators `+ - * / ^` and parentheses. `^` is right-associative and
//!   binds tighter than unary minus (`-x^2 == -(x^2)`).
//! - Implicit multiplication: `2{t}`, `{a}{b}`, `2(t+1)`, `(a)(b)`.
//! - Function calls `name(expr, ...)`: sqrt, root(x,n), exp, sin, cos, tan,
//!   asin, acos, atan, atan2(y,x), sinh, cosh, tanh, asinh, acosh, atanh,
//!   abs, ln, log10, log2, log(x) [=log10] and log(x,b) [arbitrary base].
//!
//! Evaluation produces `f64` values; NaN/Inf propagate and are filtered out by
//! the caller, which turns domain errors (e.g. `sqrt(-1)`, `x/0`) into gaps in
//! the output trace — consistent with `MathKind::Divide`.
//!
//! [`Expr::eval_value_ctx`] evaluates with [`Value`] semantics instead:
//! references to declared vector/matrix group bases (`{pos}`) yield
//! `Value::Vector`/`Value::Matrix` assembled from the group's element
//! traces, binary operators broadcast scalars element-wise, and the
//! vector functions (`dot`, `cross`, `norm`, `matmul`, `transpose`,
//! `elem`, `sum`, `len`) perform real algebra. [`Expr::infer_shape`]
//! statically predicts the result shape from declared group shapes so
//! callers can name multi-element outputs before evaluating.

use crate::data::traces::TraceRef;
use crate::data::vector::VectorShape;

/// A formula value: scalar, 1-D vector or row-major matrix.
///
/// Trace references to a *declared group base* (`{pos}`) evaluate to a
/// `Vector`/`Matrix` assembled from the group's element traces at the
/// sample time; references to ordinary traces (including `name[i]`
/// elements) evaluate to `Scalar`.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Scalar(f64),
    /// 1-D vector — flat element values in index order.
    Vector(Vec<f64>),
    /// Row-major matrix.
    Matrix {
        rows: usize,
        cols: usize,
        data: Vec<f64>,
    },
}

impl Value {
    /// Total element count (1 for scalars).
    pub fn len(&self) -> usize {
        match self {
            Value::Scalar(_) => 1,
            Value::Vector(v) => v.len(),
            Value::Matrix { data, .. } => data.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_scalar(&self) -> bool {
        matches!(self, Value::Scalar(_))
    }

    /// Declared shape equivalent, for group registration.
    pub fn shape(&self) -> VectorShape {
        match self {
            Value::Scalar(_) => VectorShape::Vector(1),
            Value::Vector(v) => VectorShape::Vector(v.len()),
            Value::Matrix { rows, cols, .. } => VectorShape::Matrix {
                rows: *rows,
                cols: *cols,
            },
        }
    }

    fn scalar(self) -> f64 {
        match self {
            Value::Scalar(v) => v,
            _ => f64::NAN,
        }
    }

    /// Element-wise binary op with scalar broadcast. Non-scalar operands
    /// must have identical shapes; a mismatch yields `NaN` (a gap).
    fn bin(self, other: Value, f: impl Fn(f64, f64) -> f64) -> Value {
        match (self, other) {
            (Value::Scalar(a), Value::Scalar(b)) => Value::Scalar(f(a, b)),
            (Value::Scalar(a), v) => v.map_scalar(|b| f(a, b)),
            (v, Value::Scalar(b)) => v.map_scalar(|a| f(a, b)),
            (Value::Vector(a), Value::Vector(b)) if a.len() == b.len() => {
                Value::Vector(a.iter().zip(b.iter()).map(|(x, y)| f(*x, *y)).collect())
            }
            (
                Value::Matrix {
                    rows: r1,
                    cols: c1,
                    data: a,
                },
                Value::Matrix {
                    rows: r2,
                    cols: c2,
                    data: b,
                },
            ) if r1 == r2 && c1 == c2 => Value::Matrix {
                rows: r1,
                cols: c1,
                data: a.iter().zip(b.iter()).map(|(x, y)| f(*x, *y)).collect(),
            },
            _ => Value::Scalar(f64::NAN),
        }
    }

    /// Element-wise unary op over every element.
    fn map_scalar(self, f: impl Fn(f64) -> f64) -> Value {
        match self {
            Value::Scalar(v) => Value::Scalar(f(v)),
            Value::Vector(v) => Value::Vector(v.into_iter().map(f).collect()),
            Value::Matrix { rows, cols, data } => Value::Matrix {
                rows,
                cols,
                data: data.into_iter().map(f).collect(),
            },
        }
    }

    /// Flatten to row-major element list (scalar → 1-element vec).
    fn flat(&self) -> Vec<f64> {
        match self {
            Value::Scalar(v) => vec![*v],
            Value::Vector(v) => v.clone(),
            Value::Matrix { data, .. } => data.clone(),
        }
    }
}

/// Statically inferred result shape of an [`Expr`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExprShape {
    Scalar,
    Vector(usize),
    Matrix { rows: usize, cols: usize },
}

impl ExprShape {
    /// The declared [`VectorShape`] for non-scalar shapes.
    pub fn to_vector_shape(self) -> Option<VectorShape> {
        match self {
            ExprShape::Scalar => None,
            ExprShape::Vector(n) => Some(VectorShape::Vector(n)),
            ExprShape::Matrix { rows, cols } => Some(VectorShape::Matrix { rows, cols }),
        }
    }
}

/// Broadcast shape rules for binary operators, mirroring [`Value::bin`].
fn bin_shape(a: ExprShape, b: ExprShape) -> ExprShape {
    use ExprShape::*;
    match (a, b) {
        (Scalar, s) | (s, Scalar) => s,
        (Vector(x), Vector(y)) if x == y => Vector(x),
        (Matrix { rows: r1, cols: c1 }, Matrix { rows: r2, cols: c2 })
            if r1 == r2 && c1 == c2 =>
        {
            Matrix { rows: r1, cols: c1 }
        }
        _ => Scalar,
    }
}

/// Result shape for a function call, mirroring [`Func::eval_value`].
fn call_shape(f: Func, args: &[ExprShape]) -> ExprShape {
    use ExprShape::*;
    match f {
        // Vector/matrix algebra.
        Func::Dot | Func::Norm | Func::Elem | Func::Sum | Func::Len => Scalar,
        Func::Cross => match args {
            [Vector(3), Vector(3)] => Vector(3),
            _ => Scalar,
        },
        Func::MatMul => match args {
            [Matrix { rows: ra, cols: ka }, Matrix { rows: kb, cols: cb }] if ka == kb => {
                Matrix { rows: *ra, cols: *cb }
            }
            _ => Scalar,
        },
        Func::Transpose => match args.first() {
            Some(Matrix { rows, cols }) => Matrix {
                rows: *cols,
                cols: *rows,
            },
            Some(s @ (Vector(_) | Scalar)) => *s,
            _ => Scalar,
        },
        // History functions are scalar-only.
        Func::MinH | Func::MaxH => Scalar,
        // Scalar functions map element-wise: the result takes the shared
        // non-scalar argument shape, or Scalar when all args are scalar or
        // shapes disagree (runtime eval yields NaN → Scalar fallback).
        _ => {
            let mut non_scalar = args.iter().copied().filter(|s| *s != Scalar);
            match non_scalar.next() {
                None => Scalar,
                Some(first) => {
                    if non_scalar.all(|s| s == first) {
                        first
                    } else {
                        Scalar
                    }
                }
            }
        }
    }
}

/// Spatial variables available to multidimensional (3D) math expressions.
///
/// They are intentionally separate from ordinary trace references: `u`/`v`
/// are surface-domain coordinates and `x`/`y`/`z` are the current spatial
/// coordinates while dependent fields are evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialVar {
    U,
    V,
    X,
    Y,
    Z,
}

impl SpatialVar {
    pub fn name(self) -> &'static str {
        match self {
            SpatialVar::U => "u",
            SpatialVar::V => "v",
            SpatialVar::X => "x",
            SpatialVar::Y => "y",
            SpatialVar::Z => "z",
        }
    }
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

/// Supported function names with fixed or variable arity.
///
/// `Root(x, n)` is the n-th root of x. `Log` accepts one argument (base-10) or
/// two arguments (`log(x, b)` = arbitrary base `b`). `Atan2(y, x)` follows the
/// conventional argument order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Func {
    Sqrt,
    Root,
    Exp,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Abs,
    Ln,
    Log10,
    Log2,
    Log,
    /// `min(a, b, …)` — per-sample minimum over all arguments.
    Min,
    /// `max(a, b, …)` — per-sample maximum over all arguments.
    Max,
    /// `minh(a, b, …)` — running minimum over the evaluation history
    /// (stateful; the accumulator lives on the `MathTrace`).
    MinH,
    /// `maxh(a, b, …)` — running maximum over the evaluation history.
    MaxH,
    /// `dot(a, b)` — dot product of two equal-length vectors → scalar.
    Dot,
    /// `cross(a, b)` — cross product of two 3-vectors → vector.
    Cross,
    /// `norm(a)` — L2 norm (Frobenius for matrices) → scalar.
    Norm,
    /// `matmul(a, b)` — matrix product → matrix.
    MatMul,
    /// `transpose(a)` — matrix/vector transpose.
    Transpose,
    /// `elem(a, i)` — i-th element (row-major) of a vector/matrix → scalar.
    Elem,
    /// `sum(a)` — sum of all elements → scalar.
    Sum,
    /// `len(a)` — element count of a vector/matrix → scalar.
    Len,
    /// `at({trace}, time_expr)` — sample a trace at an explicit time in
    /// multidimensional expressions. Ordinary scalar evaluation returns NaN;
    /// the 3D evaluator interprets this special form.
    At,
    /// `at_elem({vector}, index_expr, time_expr)` — sample one element of a
    /// declared vector/matrix group at an explicit time in 3D expressions.
    AtElem,
}

impl Func {
    /// All supported functions, for UI listing and documentation.
    pub const ALL: &'static [Func] = &[
        Func::Sqrt,
        Func::Root,
        Func::Exp,
        Func::Sin,
        Func::Cos,
        Func::Tan,
        Func::Asin,
        Func::Acos,
        Func::Atan,
        Func::Atan2,
        Func::Sinh,
        Func::Cosh,
        Func::Tanh,
        Func::Asinh,
        Func::Acosh,
        Func::Atanh,
        Func::Abs,
        Func::Ln,
        Func::Log10,
        Func::Log2,
        Func::Log,
        Func::Min,
        Func::Max,
        Func::MinH,
        Func::MaxH,
        Func::Dot,
        Func::Cross,
        Func::Norm,
        Func::MatMul,
        Func::Transpose,
        Func::Elem,
        Func::Sum,
        Func::Len,
        // `at`/`at_elem` are intentionally not listed here: they are parsed
        // for multidimensional spatial expressions but are not valid ordinary
        // scalar math-trace functions.
    ];

    /// Look up a function by name.
    pub fn from_name(name: &str) -> Option<Func> {
        Some(match name {
            "sqrt" => Func::Sqrt,
            "root" => Func::Root,
            "exp" => Func::Exp,
            "sin" => Func::Sin,
            "cos" => Func::Cos,
            "tan" => Func::Tan,
            "asin" => Func::Asin,
            "acos" => Func::Acos,
            "atan" => Func::Atan,
            "atan2" => Func::Atan2,
            "sinh" => Func::Sinh,
            "cosh" => Func::Cosh,
            "tanh" => Func::Tanh,
            "asinh" => Func::Asinh,
            "acosh" => Func::Acosh,
            "atanh" => Func::Atanh,
            "abs" => Func::Abs,
            "ln" => Func::Ln,
            "log10" => Func::Log10,
            "log2" => Func::Log2,
            "log" => Func::Log,
            "min" => Func::Min,
            "max" => Func::Max,
            "minh" => Func::MinH,
            "maxh" => Func::MaxH,
            "dot" => Func::Dot,
            "cross" => Func::Cross,
            "norm" => Func::Norm,
            "matmul" => Func::MatMul,
            "transpose" => Func::Transpose,
            "elem" => Func::Elem,
            "sum" => Func::Sum,
            "len" => Func::Len,
            "at" => Func::At,
            "at_elem" => Func::AtElem,
            _ => return None,
        })
    }

    /// Canonical name used for display and chip insertion.
    pub fn name(self) -> &'static str {
        match self {
            Func::Sqrt => "sqrt",
            Func::Root => "root",
            Func::Exp => "exp",
            Func::Sin => "sin",
            Func::Cos => "cos",
            Func::Tan => "tan",
            Func::Asin => "asin",
            Func::Acos => "acos",
            Func::Atan => "atan",
            Func::Atan2 => "atan2",
            Func::Sinh => "sinh",
            Func::Cosh => "cosh",
            Func::Tanh => "tanh",
            Func::Asinh => "asinh",
            Func::Acosh => "acosh",
            Func::Atanh => "atanh",
            Func::Abs => "abs",
            Func::Ln => "ln",
            Func::Log10 => "log10",
            Func::Log2 => "log2",
            Func::Log => "log",
            Func::Min => "min",
            Func::Max => "max",
            Func::MinH => "minh",
            Func::MaxH => "maxh",
            Func::Dot => "dot",
            Func::Cross => "cross",
            Func::Norm => "norm",
            Func::MatMul => "matmul",
            Func::Transpose => "transpose",
            Func::Elem => "elem",
            Func::Sum => "sum",
            Func::Len => "len",
            Func::At => "at",
            Func::AtElem => "at_elem",
        }
    }

    /// Whether `n` is an accepted argument count for this function.
    fn arity_ok(self, n: usize) -> bool {
        match self {
            Func::AtElem => n == 3,
            Func::Root
            | Func::Atan2
            | Func::Elem
            | Func::Dot
            | Func::Cross
            | Func::MatMul
            | Func::At => n == 2,
            Func::Log => n == 1 || n == 2,
            Func::Min | Func::Max | Func::MinH | Func::MaxH => n >= 1,
            _ => n == 1,
        }
    }

    /// Human-readable accepted-argument-count description for error messages.
    fn arity_desc(self) -> &'static str {
        match self {
            Func::AtElem => "3",
            Func::Root
            | Func::Atan2
            | Func::Elem
            | Func::Dot
            | Func::Cross
            | Func::MatMul
            | Func::At => "2",
            Func::Log => "1 or 2",
            Func::Min | Func::Max | Func::MinH | Func::MaxH => "1 or more",
            _ => "1",
        }
    }

    pub(crate) fn eval(self, args: &[f64]) -> f64 {
        match self {
            Func::Sqrt => args[0].sqrt(),
            Func::Root => {
                // n-th root; supports negative x for odd integer n.
                let (x, n) = (args[0], args[1]);
                if x < 0.0 && n.fract() == 0.0 && (n as i64) % 2 != 0 {
                    -(-x).powf(1.0 / n)
                } else {
                    x.powf(1.0 / n)
                }
            }
            Func::Exp => args[0].exp(),
            Func::Sin => args[0].sin(),
            Func::Cos => args[0].cos(),
            Func::Tan => args[0].tan(),
            Func::Asin => args[0].asin(),
            Func::Acos => args[0].acos(),
            Func::Atan => args[0].atan(),
            Func::Atan2 => args[0].atan2(args[1]),
            Func::Sinh => args[0].sinh(),
            Func::Cosh => args[0].cosh(),
            Func::Tanh => args[0].tanh(),
            Func::Asinh => args[0].asinh(),
            Func::Acosh => args[0].acosh(),
            Func::Atanh => args[0].atanh(),
            Func::Abs => args[0].abs(),
            Func::Ln => args[0].ln(),
            Func::Log10 => args[0].log10(),
            Func::Log2 => args[0].log2(),
            Func::Log => {
                if args.len() == 2 {
                    args[0].log(args[1])
                } else {
                    args[0].log10()
                }
            }
            // NaN-propagating extremes: a missing input makes the whole call
            // NaN so the caller can skip the point (same as binary ops).
            // `MinH`/`MaxH` get the same stateless fold here — the real
            // running accumulation happens in `Expr::eval_rec` where the
            // `HistState` accumulators live.
            Func::Min | Func::MinH => extremum(args, f64::INFINITY, f64::min),
            Func::Max | Func::MaxH => extremum(args, f64::NEG_INFINITY, f64::max),
            // Vector/matrix functions need `Value` operands — scalar args
            // here mean "not applicable", yielding NaN.
            Func::Dot
            | Func::Cross
            | Func::Norm
            | Func::MatMul
            | Func::Transpose
            | Func::Elem
            | Func::Sum
            | Func::Len
            | Func::At
            | Func::AtElem => f64::NAN,
        }
    }

    /// Whether this function operates on `Value`s (vector/matrix aware)
    /// rather than plain scalars.
    fn is_vector_func(self) -> bool {
        matches!(
            self,
            Func::Dot
                | Func::Cross
                | Func::Norm
                | Func::MatMul
                | Func::Transpose
                | Func::Elem
                | Func::Sum
                | Func::Len
        )
    }

    /// Evaluate with `Value` operands — used by [`Expr::eval_value_ctx`].
    /// Scalar functions map element-wise over vectors/matrices; the
    /// vector functions implement real algebra. `NaN` on shape errors.
    fn eval_value(self, args: &[Value]) -> Value {
        if self.is_vector_func() {
            return self.eval_vector_func(args);
        }
        // History functions are scalar-only — a vector arg yields NaN.
        if matches!(self, Func::MinH | Func::MaxH) && args.iter().any(|a| !a.is_scalar()) {
            return Value::Scalar(f64::NAN);
        }
        // Element-wise application of single-argument scalar functions.
        if args.len() == 1 {
            return args[0].clone().map_scalar(|v| self.eval(&[v]));
        }
        // Multi-arg scalar funcs (atan2, log(x,b), min, max): broadcast
        // scalars over the non-scalar args — all non-scalar args must
        // share the same shape.
        let shape_key = |v: &Value| match v {
            Value::Scalar(_) => None,
            Value::Vector(x) => Some((x.len(), 0usize)),
            Value::Matrix { rows, cols, .. } => Some((*rows * *cols, *cols)),
        };
        let non_scalar_shapes: Vec<_> = args.iter().filter_map(shape_key).collect();
        let uniform = non_scalar_shapes.windows(2).all(|w| w[0] == w[1]);
        if !uniform {
            return Value::Scalar(f64::NAN);
        }
        match args.iter().find(|a| !a.is_scalar()) {
            None => {
                let scalars: Vec<f64> = args.iter().map(|a| a.clone().scalar()).collect();
                Value::Scalar(self.eval(&scalars))
            }
            Some(first) => {
                // Broadcast: for each element index, gather scalar args
                // (same for all indices) and the per-index element values.
                let flat_args: Vec<Vec<f64>> = args.iter().map(|a| a.flat()).collect();
                let n = flat_args.iter().map(|f| f.len()).max().unwrap_or(0);
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    let vals: Vec<f64> = flat_args
                        .iter()
                        .map(|f| if f.len() == 1 { f[0] } else { f[i] })
                        .collect();
                    out.push(self.eval(&vals));
                }
                match first {
                    Value::Vector(_) => Value::Vector(out),
                    Value::Matrix { rows, cols, .. } => Value::Matrix {
                        rows: *rows,
                        cols: *cols,
                        data: out,
                    },
                    Value::Scalar(_) => unreachable!(),
                }
            }
        }
    }

    /// Vector/matrix algebra functions.
    fn eval_vector_func(self, args: &[Value]) -> Value {
        let nan = || Value::Scalar(f64::NAN);
        match self {
            Func::Dot => {
                let (Value::Vector(a), Value::Vector(b)) = (&args[0], &args[1]) else {
                    return nan();
                };
                if a.len() != b.len() {
                    return nan();
                }
                Value::Scalar(a.iter().zip(b.iter()).map(|(x, y)| x * y).sum())
            }
            Func::Cross => {
                let (Value::Vector(a), Value::Vector(b)) = (&args[0], &args[1]) else {
                    return nan();
                };
                if a.len() != 3 || b.len() != 3 {
                    return nan();
                }
                Value::Vector(vec![
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ])
            }
            Func::Norm => {
                let flat = args[0].flat();
                if flat.iter().any(|v| v.is_nan()) {
                    return nan();
                }
                Value::Scalar(flat.iter().map(|v| v * v).sum::<f64>().sqrt())
            }
            Func::MatMul => {
                let (
                    Value::Matrix {
                        rows: ra,
                        cols: ka,
                        data: a,
                    },
                    Value::Matrix {
                        rows: kb,
                        cols: cb,
                        data: b,
                    },
                ) = (&args[0], &args[1])
                else {
                    return nan();
                };
                if ka != kb {
                    return nan();
                }
                let mut out = vec![0.0; ra * cb];
                for r in 0..*ra {
                    for c in 0..*cb {
                        let mut acc = 0.0;
                        for k in 0..*ka {
                            acc += a[r * ka + k] * b[k * cb + c];
                        }
                        out[r * cb + c] = acc;
                    }
                }
                Value::Matrix {
                    rows: *ra,
                    cols: *cb,
                    data: out,
                }
            }
            Func::Transpose => match &args[0] {
                Value::Matrix { rows, cols, data } => {
                    let mut out = vec![0.0; data.len()];
                    for r in 0..*rows {
                        for c in 0..*cols {
                            out[c * rows + r] = data[r * cols + c];
                        }
                    }
                    Value::Matrix {
                        rows: *cols,
                        cols: *rows,
                        data: out,
                    }
                }
                Value::Vector(_) | Value::Scalar(_) => args[0].clone(),
            },
            Func::Elem => {
                let idx = args[1].clone().scalar();
                if !idx.is_finite() || idx < 0.0 || idx.fract() != 0.0 {
                    return nan();
                }
                let flat = args[0].flat();
                match flat.get(idx as usize) {
                    Some(v) => Value::Scalar(*v),
                    None => nan(),
                }
            }
            Func::Sum => {
                let flat = args[0].flat();
                if flat.iter().any(|v| v.is_nan()) {
                    return nan();
                }
                Value::Scalar(flat.iter().sum())
            }
            Func::Len => Value::Scalar(args[0].len() as f64),
            _ => unreachable!("not a vector func"),
        }
    }
}

/// Extreme of `args` with NaN propagation: any NaN argument yields NaN.
fn extremum(args: &[f64], init: f64, f: fn(f64, f64) -> f64) -> f64 {
    if args.iter().any(|v| v.is_nan()) {
        f64::NAN
    } else {
        args.iter().copied().fold(init, f)
    }
}

/// Running accumulators for `minh`/`maxh` call sites.
///
/// One `f64` slot per history-function call site in pre-order AST traversal
/// (the slot index is assigned deterministically during evaluation). Stored on
/// `MathTrace` so incremental `compute_math_trace` calls continue the running
/// extreme instead of restarting it. `NaN` means "no valid sample yet".
#[derive(Debug, Clone, Default)]
pub struct HistState {
    /// Running extreme per `minh`/`maxh` call site, in pre-order traversal.
    pub slots: Vec<f64>,
}

/// Parsed expression AST.
///
/// `Group` records explicit parentheses from the source text; it is a no-op for
/// evaluation but the preview renderer uses it to decide between inline slashes
/// and stacked fractions.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// Numeric literal.
    Num(f64),
    /// The sample timestamp `t`.
    Time,
    /// A multidimensional spatial variable (`u`, `v`, `x`, `y`, or `z`).
    /// Outside the spatial evaluator this evaluates to NaN.
    Spatial(SpatialVar),
    /// Named constant: `pi`, `e`.
    Const(&'static str, f64),
    /// Reference to a trace `{name}`.
    Trace(TraceRef),
    /// Unary minus.
    Neg(Box<Expr>),
    /// Binary operation.
    Bin(BinOp, Box<Expr>, Box<Expr>),
    /// Function call.
    Call(Func, Vec<Expr>),
    /// Explicitly parenthesized sub-expression.
    Group(Box<Expr>),
}

/// Parse error with a character offset into the source string (for UI hints).
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    /// Character offset where the error occurred.
    pub pos: usize,
    /// Human-readable description.
    pub msg: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "position {}: {}", self.pos, self.msg)
    }
}

impl std::error::Error for ParseError {}

/// Parse a formula string into an [`Expr`] AST.
pub fn parse(src: &str) -> Result<Expr, ParseError> {
    let mut p = Parser {
        chars: src.chars().collect(),
        pos: 0,
    };
    let e = p.parse_expr()?;
    p.skip_ws();
    if p.pos < p.chars.len() {
        return Err(ParseError {
            pos: p.pos,
            msg: format!("unexpected character `{}`", p.chars[p.pos]),
        });
    }
    Ok(e)
}

impl Expr {
    /// Evaluate the expression at time `t`.
    ///
    /// `get` resolves a trace reference to its value at `t` (interpolation is
    /// the caller's job). A missing trace value yields `NaN`, which propagates
    /// through the whole expression so callers can simply skip non-finite
    /// results.
    pub fn eval(&self, t: f64, get: &mut dyn FnMut(&TraceRef) -> Option<f64>) -> f64 {
        self.eval_ctx(t, get, &mut HistState::default())
    }

    /// Evaluate with persistent history state.
    ///
    /// `state` carries the `minh`/`maxh` accumulators across calls — the
    /// `MathTrace` keeps one and passes it in on every grid point and every
    /// incremental compute, so the running extreme spans the whole history.
    /// Accumulation is idempotent: re-evaluating the same inputs (snapshot
    /// pass, full recompute) leaves the accumulators unchanged.
    pub fn eval_ctx(
        &self,
        t: f64,
        get: &mut dyn FnMut(&TraceRef) -> Option<f64>,
        state: &mut HistState,
    ) -> f64 {
        let mut slot = 0usize;
        self.eval_rec(t, get, state, &mut slot)
    }

    fn eval_rec(
        &self,
        t: f64,
        get: &mut dyn FnMut(&TraceRef) -> Option<f64>,
        state: &mut HistState,
        slot: &mut usize,
    ) -> f64 {
        match self {
            Expr::Num(v) => *v,
            Expr::Time => t,
            Expr::Spatial(_) => f64::NAN,
            Expr::Const(_, v) => *v,
            Expr::Trace(name) => get(name).unwrap_or(f64::NAN),
            Expr::Neg(inner) => -inner.eval_rec(t, get, state, slot),
            Expr::Bin(op, l, r) => {
                let (a, b) = (
                    l.eval_rec(t, get, state, slot),
                    r.eval_rec(t, get, state, slot),
                );
                match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => a / b,
                    BinOp::Pow => a.powf(b),
                }
            }
            Expr::Call(f, args) => {
                if matches!(f, Func::MinH | Func::MaxH) {
                    // Claim the accumulator slot before evaluating args so the
                    // mapping is a stable pre-order traversal index — nested
                    // `minh`/`maxh` in the args get later slots.
                    let idx = *slot;
                    *slot += 1;
                    if state.slots.len() <= idx {
                        state.slots.resize(idx + 1, f64::NAN);
                    }
                    let vals: Vec<f64> = args
                        .iter()
                        .map(|a| a.eval_rec(t, get, state, slot))
                        .collect();
                    let cur = f.eval(&vals);
                    if cur.is_nan() {
                        // Missing input → skip the point, keep the extreme.
                        return f64::NAN;
                    }
                    let acc = &mut state.slots[idx];
                    *acc = if acc.is_nan() {
                        cur
                    } else if *f == Func::MinH {
                        acc.min(cur)
                    } else {
                        acc.max(cur)
                    };
                    *acc
                } else {
                    let vals: Vec<f64> = args
                        .iter()
                        .map(|a| a.eval_rec(t, get, state, slot))
                        .collect();
                    f.eval(&vals)
                }
            }
            Expr::Group(inner) => inner.eval_rec(t, get, state, slot),
        }
    }

    /// Evaluate with `Value` semantics — group-base trace references
    /// yield vectors/matrices instead of scalars.
    ///
    /// `get` resolves a trace name to a [`Value`]; the caller decides
    /// whether a name is an ordinary trace (`Scalar`) or a declared
    /// group base (`Vector`/`Matrix` assembled from its elements).
    /// A missing value yields `Scalar(NaN)`, which propagates like the
    /// scalar evaluator's missing-trace handling.
    pub fn eval_value_ctx(
        &self,
        t: f64,
        get: &mut dyn FnMut(&TraceRef, f64) -> Option<Value>,
        state: &mut HistState,
    ) -> Value {
        let mut slot = 0usize;
        self.eval_value_rec(t, get, state, &mut slot)
    }

    fn eval_value_rec(
        &self,
        t: f64,
        get: &mut dyn FnMut(&TraceRef, f64) -> Option<Value>,
        state: &mut HistState,
        slot: &mut usize,
    ) -> Value {
        match self {
            Expr::Num(v) => Value::Scalar(*v),
            Expr::Time => Value::Scalar(t),
            Expr::Spatial(_) => Value::Scalar(f64::NAN),
            Expr::Const(_, v) => Value::Scalar(*v),
            Expr::Trace(name) => get(name, t).unwrap_or(Value::Scalar(f64::NAN)),
            Expr::Neg(inner) => {
                inner
                    .eval_value_rec(t, get, state, slot)
                    .map_scalar(|v| -v)
            }
            Expr::Bin(op, l, r) => {
                let (a, b) = (
                    l.eval_value_rec(t, get, state, slot),
                    r.eval_value_rec(t, get, state, slot),
                );
                match op {
                    BinOp::Add => a.bin(b, |x, y| x + y),
                    BinOp::Sub => a.bin(b, |x, y| x - y),
                    BinOp::Mul => a.bin(b, |x, y| x * y),
                    BinOp::Div => a.bin(b, |x, y| x / y),
                    BinOp::Pow => a.bin(b, |x, y| x.powf(y)),
                }
            }
            Expr::Call(f, args) => {
                let vals: Vec<Value> = args
                    .iter()
                    .map(|a| a.eval_value_rec(t, get, state, slot))
                    .collect();
                if matches!(f, Func::MinH | Func::MaxH) {
                    // History functions are scalar-only; a non-scalar
                    // result is NaN (the point is skipped by the caller).
                    if vals.iter().any(|v| !v.is_scalar()) {
                        return Value::Scalar(f64::NAN);
                    }
                    let idx = *slot;
                    *slot += 1;
                    if state.slots.len() <= idx {
                        state.slots.resize(idx + 1, f64::NAN);
                    }
                    let scalars: Vec<f64> =
                        vals.into_iter().map(|v| v.scalar()).collect();
                    let cur = f.eval(&scalars);
                    if cur.is_nan() {
                        return Value::Scalar(f64::NAN);
                    }
                    let acc = &mut state.slots[idx];
                    *acc = if acc.is_nan() {
                        cur
                    } else if *f == Func::MinH {
                        acc.min(cur)
                    } else {
                        acc.max(cur)
                    };
                    Value::Scalar(*acc)
                } else {
                    f.eval_value(&vals)
                }
            }
            Expr::Group(inner) => inner.eval_value_rec(t, get, state, slot),
        }
    }

    /// Statically infer the shape this expression produces.
    ///
    /// `group_shape` resolves a trace name to its declared [`VectorShape`]
    /// when the name is a group *base*; ordinary traces (including
    /// `name[i]` element references) are scalars. Shape mismatches yield
    /// [`ExprShape::Scalar`] — runtime evaluation produces `NaN`, which the
    /// caller filters like any other gap, so a scalar output name is the
    /// correct (empty) fallback.
    pub fn infer_shape(&self, group_shape: &dyn Fn(&TraceRef) -> Option<VectorShape>) -> ExprShape {
        match self {
            Expr::Num(_) | Expr::Time | Expr::Spatial(_) | Expr::Const(..) => ExprShape::Scalar,
            Expr::Trace(name) => match group_shape(name) {
                Some(VectorShape::Vector(n)) => ExprShape::Vector(n),
                Some(VectorShape::Matrix { rows, cols }) => ExprShape::Matrix { rows, cols },
                None => ExprShape::Scalar,
            },
            Expr::Neg(inner) | Expr::Group(inner) => inner.infer_shape(group_shape),
            Expr::Bin(_, l, r) => {
                bin_shape(l.infer_shape(group_shape), r.infer_shape(group_shape))
            }
            Expr::Call(f, args) => {
                let shapes: Vec<ExprShape> =
                    args.iter().map(|a| a.infer_shape(group_shape)).collect();
                call_shape(*f, &shapes)
            }
        }
    }

    /// Whether the expression contains a history function (`minh`/`maxh`).
    pub fn uses_history(&self) -> bool {
        match self {
            Expr::Call(f, args) => {
                matches!(f, Func::MinH | Func::MaxH) || args.iter().any(Expr::uses_history)
            }
            Expr::Neg(inner) | Expr::Group(inner) => inner.uses_history(),
            Expr::Bin(_, l, r) => l.uses_history() || r.uses_history(),
            _ => false,
        }
    }

    /// Names of all traces referenced via `{name}`, deduplicated and sorted for
    /// deterministic output. Builtins (`t`, `pi`, `e`) are never included.
    pub fn referenced_traces(&self) -> Vec<TraceRef> {
        let mut out: Vec<TraceRef> = Vec::new();
        self.collect_traces(&mut out);
        out.sort();
        out.dedup();
        out
    }

    fn collect_traces(&self, out: &mut Vec<TraceRef>) {
        match self {
            Expr::Trace(name) => out.push(name.clone()),
            Expr::Neg(inner) | Expr::Group(inner) => inner.collect_traces(out),
            Expr::Bin(_, l, r) => {
                l.collect_traces(out);
                r.collect_traces(out);
            }
            Expr::Call(_, args) => {
                for a in args {
                    a.collect_traces(out);
                }
            }
            Expr::Num(_) | Expr::Time | Expr::Spatial(_) | Expr::Const(_, _) => {}
        }
    }
}

// =============================================================================
// Lexer + recursive-descent parser
// =============================================================================

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    TraceName(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn err(&self, msg: impl Into<String>) -> ParseError {
        ParseError {
            pos: self.pos.min(self.chars.len()),
            msg: msg.into(),
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    /// Lex the next token; `Err` on malformed input, `Ok(None)` at end.
    fn next_tok(&mut self) -> Result<Option<Tok>, ParseError> {
        self.skip_ws();
        let Some(c) = self.peek() else {
            return Ok(None);
        };
        let start = self.pos;
        let tok = match c {
            '+' => {
                self.pos += 1;
                Tok::Plus
            }
            '-' => {
                self.pos += 1;
                Tok::Minus
            }
            '*' => {
                self.pos += 1;
                Tok::Star
            }
            '/' => {
                self.pos += 1;
                Tok::Slash
            }
            '^' => {
                self.pos += 1;
                Tok::Caret
            }
            '(' => {
                self.pos += 1;
                Tok::LParen
            }
            ')' => {
                self.pos += 1;
                Tok::RParen
            }
            ',' => {
                self.pos += 1;
                Tok::Comma
            }
            '{' => {
                self.pos += 1;
                let name_start = self.pos;
                while let Some(c) = self.peek() {
                    if c == '}' {
                        break;
                    }
                    self.pos += 1;
                }
                if self.peek().is_none() {
                    return Err(ParseError {
                        pos: start,
                        msg: "unclosed `{` — expected `}`".to_string(),
                    });
                }
                let name: String = self.chars[name_start..self.pos].iter().collect();
                self.pos += 1; // consume '}'
                let name = name.trim().to_string();
                if name.is_empty() {
                    return Err(ParseError {
                        pos: start,
                        msg: "empty trace reference `{}`".to_string(),
                    });
                }
                return Ok(Some(Tok::TraceName(name)));
            }
            c if c.is_ascii_digit() || c == '.' => {
                let mut end = self.pos;
                while end < self.chars.len()
                    && (self.chars[end].is_ascii_digit() || self.chars[end] == '.')
                {
                    end += 1;
                }
                // Optional exponent: [eE][+-]?digits — backtrack if malformed.
                if end < self.chars.len() && matches!(self.chars[end], 'e' | 'E') {
                    let mut e2 = end + 1;
                    if e2 < self.chars.len() && matches!(self.chars[e2], '+' | '-') {
                        e2 += 1;
                    }
                    let digits_start = e2;
                    while e2 < self.chars.len() && self.chars[e2].is_ascii_digit() {
                        e2 += 1;
                    }
                    if e2 > digits_start {
                        end = e2;
                    }
                }
                let text: String = self.chars[self.pos..end].iter().collect();
                match text.parse::<f64>() {
                    Ok(v) => {
                        self.pos = end;
                        Tok::Num(v)
                    }
                    Err(_) => {
                        return Err(ParseError {
                            pos: start,
                            msg: format!("invalid number `{text}`"),
                        })
                    }
                }
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut end = self.pos;
                while end < self.chars.len()
                    && (self.chars[end].is_ascii_alphanumeric() || self.chars[end] == '_')
                {
                    end += 1;
                }
                let name: String = self.chars[self.pos..end].iter().collect();
                self.pos = end;
                Tok::Ident(name)
            }
            _ => {
                return Err(ParseError {
                    pos: start,
                    msg: format!("unexpected character `{c}`"),
                })
            }
        };
        Ok(Some(tok))
    }

    /// Peek at the next token without consuming it.
    fn peek_tok(&mut self) -> Result<Option<Tok>, ParseError> {
        let save = self.pos;
        let t = self.next_tok()?;
        self.pos = save;
        Ok(t)
    }

    fn expect_tok(&mut self, want: Tok, what: &str) -> Result<(), ParseError> {
        match self.next_tok()? {
            Some(t) if t == want => Ok(()),
            Some(t) => Err(self.err(format!("expected {what}, found `{t:?}`"))),
            None => Err(self.err(format!("expected {what}, found end of input"))),
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.parse_add()
    }

    fn parse_add(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_mul()?;
        loop {
            match self.peek_tok()? {
                Some(Tok::Plus) => {
                    self.next_tok()?;
                    let rhs = self.parse_mul()?;
                    lhs = Expr::Bin(BinOp::Add, Box::new(lhs), Box::new(rhs));
                }
                Some(Tok::Minus) => {
                    self.next_tok()?;
                    let rhs = self.parse_mul()?;
                    lhs = Expr::Bin(BinOp::Sub, Box::new(lhs), Box::new(rhs));
                }
                _ => return Ok(lhs),
            }
        }
    }

    fn parse_mul(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_unary()?;
        loop {
            match self.peek_tok()? {
                Some(Tok::Star) => {
                    self.next_tok()?;
                    let rhs = self.parse_unary()?;
                    lhs = Expr::Bin(BinOp::Mul, Box::new(lhs), Box::new(rhs));
                }
                Some(Tok::Slash) => {
                    self.next_tok()?;
                    let rhs = self.parse_unary()?;
                    lhs = Expr::Bin(BinOp::Div, Box::new(lhs), Box::new(rhs));
                }
                // Implicit multiplication: a primary directly follows.
                Some(Tok::Num(_))
                | Some(Tok::Ident(_))
                | Some(Tok::TraceName(_))
                | Some(Tok::LParen) => {
                    let rhs = self.parse_unary()?;
                    lhs = Expr::Bin(BinOp::Mul, Box::new(lhs), Box::new(rhs));
                }
                _ => return Ok(lhs),
            }
        }
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        if matches!(self.peek_tok()?, Some(Tok::Minus)) {
            self.next_tok()?;
            let inner = self.parse_unary()?;
            return Ok(Expr::Neg(Box::new(inner)));
        }
        // Leading `+` is a no-op.
        if matches!(self.peek_tok()?, Some(Tok::Plus)) {
            self.next_tok()?;
            return self.parse_unary();
        }
        self.parse_pow()
    }

    fn parse_pow(&mut self) -> Result<Expr, ParseError> {
        let base = self.parse_primary()?;
        if matches!(self.peek_tok()?, Some(Tok::Caret)) {
            self.next_tok()?;
            // Right-associative; unary minus allowed in the exponent (x^-2).
            let exp = self.parse_unary()?;
            return Ok(Expr::Bin(BinOp::Pow, Box::new(base), Box::new(exp)));
        }
        Ok(base)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let start = self.pos;
        match self.next_tok()? {
            Some(Tok::Num(v)) => Ok(Expr::Num(v)),
            Some(Tok::TraceName(name)) => Ok(Expr::Trace(TraceRef::new(name))),
            Some(Tok::LParen) => {
                let inner = self.parse_expr()?;
                self.expect_tok(Tok::RParen, "`)`")?;
                Ok(Expr::Group(Box::new(inner)))
            }
            Some(Tok::Ident(name)) => match name.as_str() {
                "t" => Ok(Expr::Time),
                "u" => Ok(Expr::Spatial(SpatialVar::U)),
                "v" => Ok(Expr::Spatial(SpatialVar::V)),
                "x" => Ok(Expr::Spatial(SpatialVar::X)),
                "y" => Ok(Expr::Spatial(SpatialVar::Y)),
                "z" => Ok(Expr::Spatial(SpatialVar::Z)),
                "pi" => Ok(Expr::Const("pi", std::f64::consts::PI)),
                "e" => Ok(Expr::Const("e", std::f64::consts::E)),
                _ => {
                    if let Some(f) = Func::from_name(&name) {
                        // Function call requires parentheses.
                        match self.peek_tok()? {
                            Some(Tok::LParen) => {
                                self.next_tok()?;
                                self.parse_call_args(f, start)
                            }
                            _ => Err(ParseError {
                                pos: start,
                                msg: format!("expected `(` after function name `{name}`"),
                            }),
                        }
                    } else {
                        Err(ParseError {
                            pos: start,
                            msg: format!(
                                "unknown identifier `{name}` — wrap trace names in braces: `{{{name}}}`"
                            ),
                        })
                    }
                }
            },
            Some(t) => Err(ParseError {
                pos: start,
                msg: format!("unexpected token `{t:?}`"),
            }),
            None => Err(ParseError {
                pos: start,
                msg: "unexpected end of input".to_string(),
            }),
        }
    }

    fn parse_call_args(&mut self, f: Func, start: usize) -> Result<Expr, ParseError> {
        let mut args = Vec::new();
        if matches!(self.peek_tok()?, Some(Tok::RParen)) {
            self.next_tok()?;
        } else {
            loop {
                args.push(self.parse_expr()?);
                match self.next_tok()? {
                    Some(Tok::Comma) => continue,
                    Some(Tok::RParen) => break,
                    Some(t) => return Err(self.err(format!("expected `,` or `)`, found `{t:?}`"))),
                    None => return Err(self.err("expected `)`, found end of input")),
                }
            }
        }
        if !f.arity_ok(args.len()) {
            return Err(ParseError {
                pos: start,
                msg: format!(
                    "`{}` expects {} argument(s), got {}",
                    f.name(),
                    f.arity_desc(),
                    args.len()
                ),
            });
        }
        Ok(Expr::Call(f, args))
    }
}
