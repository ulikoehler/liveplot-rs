//! Shared multidimensional math grids.
//!
//! Ordinary math traces are scalar time series. Formulas depending on two
//! independent global axes (for example `f(x,y)`) need a Cartesian product of
//! axis samples instead. `MathGrid2D` is the shared representation consumed by
//! XYZ surface construction; it preserves the multi-interval structure of both
//! axes so renderers can leave range gaps as holes.

use crate::data::axis1d::{Axis1D, GlobalAxis};
use crate::data::expr::{parse, Expr, SpatialVar};
use crate::data::math::{MathKind, MathTrace};
use crate::data::scene3d::{eval_spatial, SpatialEvalContext};
use crate::data::traces::{TraceRef, TracesCollection};
use std::collections::HashMap;

/// A scalar field evaluated on the Cartesian product of two global axes.
///
/// Values are row-major with the horizontal/x sample index fastest:
/// `values[yi * width + xi]`. The semantic axis identifiers are stored
/// explicitly because x/y/z/t roles depend on the detected surface kind
/// (`f(x,y)`, rolling `f(x,t)`, etc.), not only on array position.
#[derive(Debug, Clone)]
pub struct MathGrid2D {
    pub horizontal_axis: GlobalAxis,
    pub vertical_axis: GlobalAxis,
    pub horizontal: Axis1D,
    pub vertical: Axis1D,
    /// Evaluation time used for inputs that are not grid axes. Static fields
    /// use the latest available data time; rolling time grids use the newest
    /// time-axis sample.
    pub evaluation_time: f64,
    /// Formula text used for cache validation. Editing a same-named math
    /// trace must never reuse a grid generated from the old expression.
    pub source_expression: String,
    /// Cheap revision of non-axis inputs and evaluation time used by
    /// time-dependent grids. Static grids do not rely on this value.
    pub dependency_revision: u64,
    values: Vec<f64>,
}

impl MathGrid2D {
    pub fn new(
        horizontal_axis: GlobalAxis,
        vertical_axis: GlobalAxis,
        horizontal: Axis1D,
        vertical: Axis1D,
        evaluation_time: f64,
        values: Vec<f64>,
    ) -> Option<Self> {
        let width = horizontal.samples.len();
        let height = vertical.samples.len();
        if width == 0 || height == 0 || values.len() != width * height {
            return None;
        }
        Some(Self {
            horizontal_axis,
            vertical_axis,
            horizontal,
            vertical,
            evaluation_time,
            source_expression: String::new(),
            dependency_revision: 0,
            values,
        })
    }

    pub fn width(&self) -> usize {
        self.horizontal.samples.len()
    }

    pub fn height(&self) -> usize {
        self.vertical.samples.len()
    }

    pub fn index(&self, xi: usize, yi: usize) -> usize {
        yi * self.width() + xi
    }

    pub fn value(&self, xi: usize, yi: usize) -> f64 {
        self.values[self.index(xi, yi)]
    }

    pub fn position(&self, xi: usize, yi: usize) -> [f64; 2] {
        [self.horizontal.samples[xi], self.vertical.samples[yi]]
    }

    pub fn values(&self) -> &[f64] {
        &self.values
    }

    /// Whether horizontal neighbors are inside the same axis interval. If
    /// false, the edge crosses an unsampled multi-axis gap and mesh triangles
    /// using it must be omitted.
    pub fn continuous_horizontal(&self, xi: usize) -> bool {
        self.horizontal.same_interval(xi, xi + 1)
    }

    /// Whether vertical neighbors are inside the same axis interval.
    pub fn continuous_vertical(&self, yi: usize) -> bool {
        self.vertical.same_interval(yi, yi + 1)
    }
}

/// Default per-axis sample budget for automatic multidimensional math.
/// A 65×65 field is dense enough for interactive inspection while keeping a
/// shared surface at about 4k vertices instead of the 512×512 vertices that
/// the public axis traces would imply.
pub const AUTO_GRID_AXIS_SAMPLES: usize = 65;

fn rewrite_axis_references(expr: &Expr, axis_names: &HashMap<GlobalAxis, TraceRef>) -> Expr {
    if let Expr::Trace(name) = expr {
        for (axis, axis_name) in axis_names {
            if axis_name == name {
                return match axis {
                    GlobalAxis::X => Expr::Spatial(SpatialVar::X),
                    GlobalAxis::Y => Expr::Spatial(SpatialVar::Y),
                    GlobalAxis::Z => Expr::Spatial(SpatialVar::Z),
                    GlobalAxis::T => Expr::Time,
                };
            }
        }
    }
    match expr {
        Expr::Num(_) | Expr::Time | Expr::Spatial(_) | Expr::Const(_, _) | Expr::Trace(_) => {
            expr.clone()
        }
        Expr::Neg(inner) => Expr::Neg(Box::new(rewrite_axis_references(inner, axis_names))),
        Expr::Group(inner) => Expr::Group(Box::new(rewrite_axis_references(inner, axis_names))),
        Expr::Bin(op, left, right) => Expr::Bin(
            *op,
            Box::new(rewrite_axis_references(left, axis_names)),
            Box::new(rewrite_axis_references(right, axis_names)),
        ),
        Expr::Call(func, args) => Expr::Call(
            *func,
            args.iter()
                .map(|arg| rewrite_axis_references(arg, axis_names))
                .collect(),
        ),
    }
}

/// Select the two axes forming the Cartesian grid. Spatial x/y takes priority
/// because `f(x,y,t)` is defined as a current-time x/y surface. Rolling
/// surfaces use x/t or y/t when no second spatial axis is present.
fn grid_axis_pair(dep: crate::data::math::AxisDependency) -> Option<(GlobalAxis, GlobalAxis)> {
    if dep.x && dep.y {
        Some((GlobalAxis::X, GlobalAxis::Y))
    } else if dep.x && dep.t {
        Some((GlobalAxis::X, GlobalAxis::T))
    } else if dep.y && dep.t {
        Some((GlobalAxis::Y, GlobalAxis::T))
    } else {
        None
    }
}

fn latest_non_axis_time(traces: &TracesCollection, paused: bool) -> Option<f64> {
    traces
        .traces_iter()
        .filter(|(name, _)| !traces.axis_trace_names.contains(*name))
        .filter_map(|(_, tr)| {
            let pts = if paused {
                tr.snap.as_ref().unwrap_or(&tr.live)
            } else {
                &tr.live
            };
            pts.back().map(|p| p[0])
        })
        .reduce(f64::max)
}

fn grid_evaluation_time(traces: &TracesCollection, paused: bool) -> f64 {
    latest_non_axis_time(traces, paused)
        .or_else(|| {
            traces
                .global_axes
                .get(&GlobalAxis::T)
                .and_then(|axis| axis.samples.last().copied())
        })
        .unwrap_or(0.0)
}

fn hash_trace_revision(
    hasher: &mut std::collections::hash_map::DefaultHasher,
    traces: &TracesCollection,
    name: &TraceRef,
    paused: bool,
) {
    use std::hash::Hash;
    name.as_str().hash(hasher);
    if let Some(group) = traces.vectors.group(name) {
        for element in &group.elements {
            hash_trace_revision(hasher, traces, element, paused);
        }
        return;
    }
    let Some(trace) = traces.get_trace(name) else {
        u64::MAX.hash(hasher);
        return;
    };
    trace.offset.to_bits().hash(hasher);
    if paused {
        if let Some(snap) = &trace.snap {
            snap.len().hash(hasher);
            snap.front().map(|p| p[0].to_bits()).hash(hasher);
            snap.back().map(|p| p[0].to_bits()).hash(hasher);
        } else {
            0usize.hash(hasher);
        }
    } else {
        trace.live_seq().hash(hasher);
        trace.live.len().hash(hasher);
    }
}

/// Cheap invalidation key for time-dependent grids. Axis contents are already
/// compared structurally; this key covers evaluation time plus ordinary trace
/// inputs without hashing large sample buffers or Cartesian output values.
fn grid_dependency_revision(def: &MathTrace, traces: &TracesCollection, paused: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    grid_evaluation_time(traces, paused).to_bits().hash(&mut hasher);
    let mut inputs = def.input_trace_names();
    inputs.sort();
    inputs.dedup();
    for name in inputs {
        if traces.global_axis_names.values().any(|axis| *axis == name) {
            continue;
        }
        hash_trace_revision(&mut hasher, traces, &name, paused);
    }
    hasher.finish()
}

fn evaluate_grid_uncached(
    def: &MathTrace,
    horizontal_axis: GlobalAxis,
    vertical_axis: GlobalAxis,
    horizontal: Axis1D,
    vertical: Axis1D,
    traces: &TracesCollection,
    paused: bool,
) -> Option<MathGrid2D> {
    let MathKind::Formula { expr } = &def.kind else {
        return None;
    };
    let ast = parse(expr).ok()?;
    let ast = rewrite_axis_references(&ast, &traces.global_axis_names);
    let evaluation_time = grid_evaluation_time(traces, paused);

    let width = horizontal.samples.len();
    let height = vertical.samples.len();
    let mut values = Vec::with_capacity(width * height);
    let mut ctx = SpatialEvalContext {
        u: 0.0,
        v: 0.0,
        t: evaluation_time,
        x: 0.0,
        y: 0.0,
        z: 0.0,
        traces,
        paused,
    };

    for &vv in vertical.samples.iter().take(height) {
        for &hv in horizontal.samples.iter().take(width) {
            ctx.x = 0.0;
            ctx.y = 0.0;
            ctx.z = 0.0;
            ctx.t = evaluation_time;
            for (axis, value) in [(horizontal_axis, hv), (vertical_axis, vv)] {
                match axis {
                    GlobalAxis::X => ctx.x = value,
                    GlobalAxis::Y => ctx.y = value,
                    GlobalAxis::Z => ctx.z = value,
                    GlobalAxis::T => ctx.t = value,
                }
            }
            values.push(eval_spatial(&ast, &mut ctx));
        }
    }

    MathGrid2D::new(
        horizontal_axis,
        vertical_axis,
        horizontal,
        vertical,
        evaluation_time,
        values,
    )
    .map(|mut grid| {
        grid.source_expression = expr.clone();
        grid.dependency_revision = grid_dependency_revision(def, traces, paused);
        grid
    })
}

/// Refresh the shared grid cache for one math definition when it represents a
/// two-axis scalar field. Non-matching definitions have stale cache entries
/// removed. Static x/y fields are reused until an axis grid changes; fields
/// with time or streaming dependencies are refreshed with the current data.
pub fn refresh_math_grid(
    def: &MathTrace,
    all_defs: &[MathTrace],
    traces: &mut TracesCollection,
    paused: bool,
    resolution: usize,
) {
    let dep = def.axis_dependency(all_defs, &traces.global_axis_names);
    let Some((horizontal_axis, vertical_axis)) = grid_axis_pair(dep) else {
        if traces.math_grids.remove(&def.name).is_some() {
            traces.math_grid_generation = traces.math_grid_generation.wrapping_add(1);
        }
        return;
    };
    // z is currently only meaningful as a grid coordinate, not as an unused
    // third independent variable of a two-dimensional height field.
    if dep.z && horizontal_axis != GlobalAxis::Z && vertical_axis != GlobalAxis::Z {
        if traces.math_grids.remove(&def.name).is_some() {
            traces.math_grid_generation = traces.math_grid_generation.wrapping_add(1);
        }
        return;
    }
    let (Some(hfull), Some(vfull)) = (
        traces.global_axes.get(&horizontal_axis),
        traces.global_axes.get(&vertical_axis),
    ) else {
        if traces.math_grids.remove(&def.name).is_some() {
            traces.math_grid_generation = traces.math_grid_generation.wrapping_add(1);
        }
        return;
    };
    let horizontal = hfull.resampled(resolution.max(2));
    let vertical = vfull.resampled(resolution.max(2));
    // `dep` is transitive across nested math definitions, so a purely
    // axis-dependent chain remains cacheable even though its direct input is
    // another math trace rather than the axis pseudo-trace itself.
    let cacheable = !dep.t && !dep.streaming_data && !dep.time_variable;

    let old = traces.math_grids.remove(&def.name);
    let reusable = |old_grid: &MathGrid2D| {
        old_grid.horizontal_axis == horizontal_axis
            && old_grid.vertical_axis == vertical_axis
            && old_grid.horizontal == horizontal
            && old_grid.vertical == vertical
            && matches!(&def.kind, MathKind::Formula { expr } if *expr == old_grid.source_expression)
    };
    if cacheable {
        if let Some(old_grid) = old {
            if reusable(&old_grid) {
                traces.math_grids.insert(def.name.clone(), old_grid);
                return;
            }
        }
    } else if let Some(old_grid) = old {
        if reusable(&old_grid)
            && old_grid.dependency_revision == grid_dependency_revision(def, traces, paused)
        {
            traces.math_grids.insert(def.name.clone(), old_grid);
            return;
        }
    }

    if let Some(grid) = evaluate_grid_uncached(
        def,
        horizontal_axis,
        vertical_axis,
        horizontal,
        vertical,
        traces,
        paused,
    ) {
        traces.math_grids.insert(def.name.clone(), grid);
    }
    // Reaching this point means the old cache entry was not reusable. Bump the
    // generation even when evaluation fails, because a previously available
    // grid may have become invalid and consumers must drop it from the scene.
    traces.math_grid_generation = traces.math_grid_generation.wrapping_add(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_indexing_is_row_major() {
        let x = Axis1D::from_ranges([(0.0, 1.0)], 2);
        let y = Axis1D::from_ranges([(10.0, 12.0)], 3);
        let grid = MathGrid2D::new(
            GlobalAxis::X,
            GlobalAxis::Y,
            x,
            y,
            0.0,
            vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
        )
        .unwrap();
        assert_eq!(grid.width(), 2);
        assert_eq!(grid.height(), 3);
        assert_eq!(grid.value(1, 2), 5.0);
        assert_eq!(grid.position(1, 2), [1.0, 12.0]);
    }

    #[test]
    fn multi_interval_edges_are_marked_discontinuous() {
        let x = Axis1D::from_ranges([(0.0, 1.0), (10.0, 11.0)], 8);
        let y = Axis1D::from_ranges([(0.0, 1.0)], 2);
        let grid = MathGrid2D::new(GlobalAxis::X, GlobalAxis::Y, x, y, 0.0, vec![0.0; 16]).unwrap();
        let boundary = grid.horizontal.intervals[0].sample_end - 1;
        assert!(grid.continuous_horizontal(boundary - 1));
        assert!(!grid.continuous_horizontal(boundary));
    }
    #[test]
    fn static_grid_reuse_does_not_bump_cache_generation() {
        use crate::data::math::{MathKind, MathTrace};

        let mut traces = TracesCollection::default();
        traces
            .global_axes
            .insert(GlobalAxis::X, Axis1D::from_ranges([(0.0, 1.0)], 5));
        traces
            .global_axes
            .insert(GlobalAxis::Y, Axis1D::from_ranges([(10.0, 11.0)], 5));
        traces
            .global_axis_names
            .insert(GlobalAxis::X, TraceRef("x".into()));
        traces
            .global_axis_names
            .insert(GlobalAxis::Y, TraceRef("y".into()));
        let def = MathTrace::new(
            TraceRef("field".into()),
            MathKind::Formula { expr: "x*y".into() },
        );
        let generation0 = traces.math_grid_generation;
        refresh_math_grid(&def, std::slice::from_ref(&def), &mut traces, false, 5);
        let generation1 = traces.math_grid_generation;
        assert!(generation1 > generation0);
        refresh_math_grid(&def, std::slice::from_ref(&def), &mut traces, false, 5);
        assert_eq!(traces.math_grid_generation, generation1);
    }

    #[test]
    fn time_dependent_grid_reuses_cache_when_inputs_are_unchanged() {
        use crate::data::math::{MathKind, MathTrace};

        let mut traces = TracesCollection::default();
        traces
            .global_axes
            .insert(GlobalAxis::X, Axis1D::from_ranges([(0.0, 1.0)], 5));
        traces
            .global_axes
            .insert(GlobalAxis::T, Axis1D::from_ranges([(0.0, 1.0)], 5));
        traces
            .global_axis_names
            .insert(GlobalAxis::X, TraceRef("x".into()));
        traces
            .global_axis_names
            .insert(GlobalAxis::T, TraceRef("t".into()));
        let def = MathTrace::new(
            TraceRef("rolling".into()),
            MathKind::Formula { expr: "x*t".into() },
        );
        refresh_math_grid(&def, std::slice::from_ref(&def), &mut traces, false, 5);
        let generation = traces.math_grid_generation;
        refresh_math_grid(&def, std::slice::from_ref(&def), &mut traces, false, 5);
        assert_eq!(traces.math_grid_generation, generation);

        let input = TraceRef("input".into());
        traces.get_trace_or_new(&input).live_push([2.0, 1.0]);
        refresh_math_grid(&def, std::slice::from_ref(&def), &mut traces, false, 5);
        assert!(traces.math_grid_generation > generation);
    }

    #[test]
    fn refresh_evaluates_spatial_formula_on_cartesian_grid() {
        use crate::data::math::{MathKind, MathTrace};

        let mut traces = TracesCollection::default();
        traces
            .global_axes
            .insert(GlobalAxis::X, Axis1D::from_ranges([(0.0, 1.0)], 5));
        traces
            .global_axes
            .insert(GlobalAxis::Y, Axis1D::from_ranges([(10.0, 11.0)], 5));
        traces
            .global_axis_names
            .insert(GlobalAxis::X, TraceRef("x".into()));
        traces
            .global_axis_names
            .insert(GlobalAxis::Y, TraceRef("y".into()));
        let def = MathTrace::new(
            TraceRef("field".into()),
            MathKind::Formula { expr: "x*y".into() },
        );
        refresh_math_grid(&def, std::slice::from_ref(&def), &mut traces, false, 5);
        let grid = traces.math_grids.get(&TraceRef("field".into())).unwrap();
        assert_eq!(grid.width(), 5);
        assert_eq!(grid.height(), 5);
        assert!((grid.value(2, 2) - 0.5 * 10.5).abs() < 1e-12);
    }

    #[test]
    fn refresh_rewrites_published_axis_trace_references() {
        use crate::data::math::{MathKind, MathTrace};

        let mut traces = TracesCollection::default();
        traces
            .global_axes
            .insert(GlobalAxis::X, Axis1D::from_ranges([(2.0, 4.0)], 5));
        traces
            .global_axes
            .insert(GlobalAxis::Y, Axis1D::from_ranges([(3.0, 5.0)], 5));
        traces
            .global_axis_names
            .insert(GlobalAxis::X, TraceRef("axis-x".into()));
        traces
            .global_axis_names
            .insert(GlobalAxis::Y, TraceRef("axis-y".into()));
        let def = MathTrace::new(
            TraceRef("field".into()),
            MathKind::Formula {
                expr: "{axis-x}+{axis-y}".into(),
            },
        );
        refresh_math_grid(&def, std::slice::from_ref(&def), &mut traces, false, 5);
        let grid = traces.math_grids.get(&TraceRef("field".into())).unwrap();
        assert!((grid.value(0, 0) - 5.0).abs() < 1e-12);
        assert!((grid.value(4, 4) - 9.0).abs() < 1e-12);
    }
}
