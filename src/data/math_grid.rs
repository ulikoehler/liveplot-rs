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
        .filter(|(name, _)| !traces.view_trace_names.contains(*name))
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
    let evaluation_time = latest_non_axis_time(traces, paused)
        .or_else(|| {
            traces
                .global_axes
                .get(&GlobalAxis::T)?
                .samples
                .last()
                .copied()
        })
        .unwrap_or(0.0);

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

    for yi in 0..height {
        let vv = vertical.samples[yi];
        for xi in 0..width {
            let hv = horizontal.samples[xi];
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
        traces.math_grids.remove(&def.name);
        return;
    };
    // z is currently only meaningful as a grid coordinate, not as an unused
    // third independent variable of a two-dimensional height field.
    if dep.z && horizontal_axis != GlobalAxis::Z && vertical_axis != GlobalAxis::Z {
        traces.math_grids.remove(&def.name);
        return;
    }
    let (Some(hfull), Some(vfull)) = (
        traces.global_axes.get(&horizontal_axis),
        traces.global_axes.get(&vertical_axis),
    ) else {
        traces.math_grids.remove(&def.name);
        return;
    };
    let horizontal = hfull.resampled(resolution.max(2));
    let vertical = vfull.resampled(resolution.max(2));
    let has_non_axis_inputs = def.input_trace_names().iter().any(|name| {
        !traces
            .global_axis_names
            .values()
            .any(|axis_name| axis_name == name)
    });
    let cacheable = !dep.t && !dep.streaming_data && !dep.time_variable && !has_non_axis_inputs;

    let old = traces.math_grids.remove(&def.name);
    if cacheable {
        if let Some(old_grid) = old {
            if old_grid.horizontal_axis == horizontal_axis
                && old_grid.vertical_axis == vertical_axis
                && old_grid.horizontal == horizontal
                && old_grid.vertical == vertical
                && matches!(&def.kind, MathKind::Formula { expr } if *expr == old_grid.source_expression)
            {
                traces.math_grids.insert(def.name.clone(), old_grid);
                return;
            }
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
        refresh_math_grid(&def, &[def.clone()], &mut traces, false, 5);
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
        refresh_math_grid(&def, &[def.clone()], &mut traces, false, 5);
        let grid = traces.math_grids.get(&TraceRef("field".into())).unwrap();
        assert!((grid.value(0, 0) - 5.0).abs() < 1e-12);
        assert!((grid.value(4, 4) - 9.0).abs() < 1e-12);
    }
}
