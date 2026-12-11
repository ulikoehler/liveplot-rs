//! One-dimensional global axis representation with multi-interval support.
//!
//! Scope view ranges are independent of each other. Nearby ranges are merged
//! into one sampling interval; far-apart ranges stay disjoint so math does not
//! waste resolution on empty gaps. Rendering code can use the interval metadata
//! to avoid connecting lines or surface triangles across those holes.

/// Canonical global axis identity. Display names can differ when user traces
/// collide with the preferred short names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GlobalAxis {
    X,
    Y,
    Z,
    T,
}

impl GlobalAxis {
    pub fn preferred_name(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
            Self::T => "t",
        }
    }

    pub fn fallback_name(self) -> &'static str {
        match self {
            Self::X => "axis-x",
            Self::Y => "axis-y",
            Self::Z => "axis-z",
            Self::T => "axis-t",
        }
    }
}

/// One contiguous sampling interval and the range of samples belonging to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisInterval {
    pub min: f64,
    pub max: f64,
    /// Inclusive start index in [`Axis1D::samples`].
    pub sample_start: usize,
    /// Exclusive end index in [`Axis1D::samples`].
    pub sample_end: usize,
}

impl AxisInterval {
    pub fn width(&self) -> f64 {
        (self.max - self.min).max(0.0)
    }

    pub fn sample_count(&self) -> usize {
        self.sample_end.saturating_sub(self.sample_start)
    }
}

/// Concatenated multi-interval axis samples plus interval metadata.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Axis1D {
    pub intervals: Vec<AxisInterval>,
    /// Concatenated ascending sample positions. Large gaps contain no samples.
    pub samples: Vec<f64>,
}

impl Axis1D {
    /// Build an axis from unordered scope ranges.
    ///
    /// Ranges are merged when they overlap or when their gap is no larger than
    /// the smaller neighboring range width. The total sample budget is
    /// distributed approximately proportional to interval width, with at least
    /// two samples per interval so every interval keeps both endpoints.
    pub fn from_ranges(ranges: impl IntoIterator<Item = (f64, f64)>, total_samples: usize) -> Self {
        let mut clean: Vec<(f64, f64)> = ranges
            .into_iter()
            .filter(|(lo, hi)| lo.is_finite() && hi.is_finite() && hi >= lo)
            .collect();
        if clean.is_empty() {
            return Self::default();
        }
        clean.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

        let mut merged: Vec<(f64, f64)> = Vec::with_capacity(clean.len());
        for (lo, hi) in clean {
            if let Some((plo, phi)) = merged.last_mut() {
                let prev_width = (*phi - *plo).max(0.0);
                let next_width = (hi - lo).max(0.0);
                let gap = (lo - *phi).max(0.0);
                let overlaps = lo <= *phi;
                if overlaps || gap <= prev_width.min(next_width) {
                    *phi = phi.max(hi);
                    continue;
                }
            }
            merged.push((lo, hi));
        }

        let interval_count = merged.len();
        let total = total_samples.max(interval_count * 2).max(2);
        let widths: Vec<f64> = merged.iter().map(|(lo, hi)| hi - lo).collect();
        let width_sum: f64 = widths.iter().sum();
        let distributable = total.saturating_sub(interval_count * 2);
        let mut counts = vec![2usize; interval_count];
        if distributable > 0 {
            if width_sum > 0.0 {
                let mut exact: Vec<(usize, usize, f64)> = Vec::with_capacity(interval_count);
                let mut assigned = 0usize;
                for (idx, width) in widths.iter().enumerate() {
                    let ideal = distributable as f64 * width / width_sum;
                    let whole = ideal.floor() as usize;
                    counts[idx] += whole;
                    assigned += whole;
                    exact.push((idx, whole, ideal - whole as f64));
                }
                exact.sort_by(|a, b| {
                    b.2.partial_cmp(&a.2)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.0.cmp(&b.0))
                });
                for (idx, _, _) in exact.into_iter().take(distributable - assigned) {
                    counts[idx] += 1;
                }
            } else {
                // Degenerate point ranges have no meaningful width weighting.
                for i in 0..distributable {
                    counts[i % interval_count] += 1;
                }
            }
        }

        let mut intervals = Vec::with_capacity(interval_count);
        let mut samples = Vec::with_capacity(total);
        for ((lo, hi), count) in merged.into_iter().zip(counts) {
            let start = samples.len();
            if count <= 1 || hi <= lo {
                samples.extend(std::iter::repeat_n(lo, count.max(1)));
            } else {
                for i in 0..count {
                    samples.push(lo + (hi - lo) * i as f64 / (count - 1) as f64);
                }
            }
            intervals.push(AxisInterval {
                min: lo,
                max: hi,
                sample_start: start,
                sample_end: samples.len(),
            });
        }

        Self { intervals, samples }
    }

    /// Identity pseudo-trace points `[v, v]` for the existing math pipeline.
    pub fn identity_points(&self) -> Vec<[f64; 2]> {
        self.samples.iter().map(|v| [*v, *v]).collect()
    }

    /// Find the index of an exact axis sample value.
    ///
    /// Axis samples are ascending across the concatenated intervals. Degenerate
    /// zero-width intervals can contain duplicate values, but all duplicates
    /// belong to the same interval, so any matching index is sufficient for
    /// discontinuity detection.
    pub fn sample_index_of_value(&self, value: f64) -> Option<usize> {
        self.samples
            .binary_search_by(|probe| probe.total_cmp(&value))
            .ok()
    }

    /// Index of the interval containing sample `sample_idx`.
    pub fn interval_of_sample(&self, sample_idx: usize) -> Option<usize> {
        self.intervals
            .iter()
            .position(|iv| sample_idx >= iv.sample_start && sample_idx < iv.sample_end)
    }

    /// Whether two sample indices belong to the same interval. Renderers
    /// must not connect across a false result; doing so would bridge the
    /// intentionally unsampled gap between disjoint scope ranges.
    pub fn same_interval(&self, a: usize, b: usize) -> bool {
        self.interval_of_sample(a).is_some()
            && self.interval_of_sample(a) == self.interval_of_sample(b)
    }

    /// Re-sample the same interval ranges with a different total sample
    /// budget. Multidimensional math uses this to decouple the dense public
    /// axis traces from adaptive surface resolution.
    pub fn resampled(&self, total_samples: usize) -> Self {
        Self::from_ranges(
            self.intervals.iter().map(|iv| (iv.min, iv.max)),
            total_samples,
        )
    }

    /// Number of disjoint sampling intervals.
    pub fn interval_count(&self) -> usize {
        self.intervals.len()
    }

    /// Whether `v` lies inside one of the sampled intervals.
    pub fn contains(&self, v: f64) -> bool {
        self.intervals.iter().any(|i| v >= i.min && v <= i.max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_ranges_merge() {
        let axis = Axis1D::from_ranges([(0.0, 10.0), (5.0, 12.0)], 32);
        assert_eq!(axis.interval_count(), 1);
        assert_eq!(axis.intervals[0].min, 0.0);
        assert_eq!(axis.intervals[0].max, 12.0);
        assert_eq!(axis.samples.len(), 32);
    }

    #[test]
    fn small_gap_merges_using_smaller_neighbor_width() {
        // Widths are 10 and 4; gap 4 equals the smaller width, so they merge.
        let axis = Axis1D::from_ranges([(0.0, 10.0), (14.0, 18.0)], 32);
        assert_eq!(axis.interval_count(), 1);
        assert_eq!(axis.intervals[0].max, 18.0);
    }

    #[test]
    fn large_gap_stays_disjoint_and_has_no_samples_inside() {
        // Widths are 4 and 4; gap 10 is larger than the smaller width.
        let axis = Axis1D::from_ranges([(0.0, 4.0), (14.0, 18.0)], 32);
        assert_eq!(axis.interval_count(), 2);
        assert!(axis.samples.iter().all(|v| *v <= 4.0 || *v >= 14.0));
        assert!(!axis.contains(9.0));
        assert_eq!(axis.samples.len(), 32);
    }

    #[test]
    fn every_interval_has_endpoints() {
        let axis = Axis1D::from_ranges([(0.0, 1.0), (10.0, 11.0), (30.0, 31.0)], 9);
        assert_eq!(axis.interval_count(), 3);
        for interval in &axis.intervals {
            assert!(interval.sample_count() >= 2);
            assert_eq!(axis.samples[interval.sample_start], interval.min);
            assert_eq!(axis.samples[interval.sample_end - 1], interval.max);
        }
    }
    #[test]
    fn interval_lookup_identifies_hole_boundaries() {
        let axis = Axis1D::from_ranges([(0.0, 4.0), (14.0, 18.0)], 16);
        let end0 = axis.intervals[0].sample_end - 1;
        let start1 = axis.intervals[1].sample_start;
        assert!(axis.same_interval(end0 - 1, end0));
        assert!(!axis.same_interval(end0, start1));
        assert!(axis.same_interval(start1, start1 + 1));
    }

    #[test]
    fn resampling_preserves_interval_structure_and_endpoints() {
        let axis = Axis1D::from_ranges([(0.0, 4.0), (14.0, 18.0)], 512);
        let coarse = axis.resampled(32);
        assert_eq!(coarse.interval_count(), 2);
        assert_eq!(coarse.samples.len(), 32);
        assert_eq!(coarse.intervals[0].min, 0.0);
        assert_eq!(coarse.intervals[0].max, 4.0);
        assert_eq!(coarse.intervals[1].min, 14.0);
        assert_eq!(coarse.intervals[1].max, 18.0);
    }
}
