use crate::TraceRef;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Measurement {
    pub name: String,
    pub p1: Option<[f64; 2]>,
    pub p2: Option<[f64; 2]>,
    /// Full XYZ coordinates when the point was picked in an XYZ scope.
    /// The legacy x/y fields above remain populated with the projection.
    #[serde(default)]
    pub p1_3d: Option<[f64; 3]>,
    /// Full XYZ coordinates for the second point in an XYZ scope.
    #[serde(default)]
    pub p2_3d: Option<[f64; 3]>,
    pub catch_trace: Option<TraceRef>,
    pub scope_id: Option<usize>,
}

impl Measurement {
    /// Create a new measurement with the given name.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// Handle point selection logic on click (with absolute XY coordinate).
    pub fn set_point(&mut self, point: [f64; 2]) {
        match (self.p1, self.p2) {
            (None, _) => {
                self.set_point1(point);
            }
            (Some(p1), None) => {
                if (p1[0] - point[0]).abs() > f64::EPSILON
                    || (p1[1] - point[1]).abs() > f64::EPSILON
                {
                    self.set_point2(point);
                } else {
                    self.p1 = None;
                    self.p1_3d = None;
                }
            }
            (Some(_), Some(_)) => {
                self.set_point1(point);
                self.p2 = None;
                self.p2_3d = None;
            }
        }
    }

    /// XYZ-aware variant of [`set_point`](Self::set_point).
    pub fn set_point3d(&mut self, point: [f64; 3]) {
        match (self.p1_3d, self.p2_3d) {
            (None, _) => self.set_point1_3d(point),
            (Some(p1), None) => {
                if p1
                    .iter()
                    .zip(point)
                    .any(|(a, b)| (a - b).abs() > f64::EPSILON)
                {
                    self.set_point2_3d(point);
                } else {
                    self.p1 = None;
                    self.p1_3d = None;
                }
            }
            (Some(_), Some(_)) => {
                self.set_point1_3d(point);
                self.p2 = None;
                self.p2_3d = None;
            }
        }
    }

    pub fn set_point1(&mut self, point: [f64; 2]) {
        self.p1 = Some(point);
        self.p1_3d = None;
    }

    pub fn set_point2(&mut self, point: [f64; 2]) {
        self.p2 = Some(point);
        self.p2_3d = None;
    }

    pub fn set_point1_3d(&mut self, point: [f64; 3]) {
        self.p1 = Some([point[0], point[1]]);
        self.p1_3d = Some(point);
    }

    pub fn set_point2_3d(&mut self, point: [f64; 3]) {
        self.p2 = Some([point[0], point[1]]);
        self.p2_3d = Some(point);
    }

    pub fn get_points(&self) -> (Option<[f64; 2]>, Option<[f64; 2]>) {
        (self.p1, self.p2)
    }

    pub fn get_points3d(&self) -> (Option<[f64; 3]>, Option<[f64; 3]>) {
        (self.p1_3d, self.p2_3d)
    }

    /// Clear both selections
    pub fn clear(&mut self) {
        self.p1 = None;
        self.p2 = None;
        self.p1_3d = None;
        self.p2_3d = None;
        self.scope_id = None;
    }

    pub fn has_both_points(&self) -> bool {
        self.p1.is_some() && self.p2.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xyz_points_keep_xy_projection_in_sync() {
        let mut m = Measurement::new("M");
        m.set_point1_3d([1.0, 2.0, 3.0]);
        m.set_point2_3d([4.0, 6.0, 9.0]);
        assert_eq!(m.p1, Some([1.0, 2.0]));
        assert_eq!(m.p2, Some([4.0, 6.0]));
        assert_eq!(
            m.get_points3d(),
            (Some([1.0, 2.0, 3.0]), Some([4.0, 6.0, 9.0]))
        );
    }

    #[test]
    fn legacy_xy_assignment_clears_xyz_coordinates() {
        let mut m = Measurement::new("M");
        m.set_point1_3d([1.0, 2.0, 3.0]);
        m.set_point1([5.0, 6.0]);
        assert_eq!(m.p1, Some([5.0, 6.0]));
        assert_eq!(m.p1_3d, None);
        m.clear();
        assert_eq!(m.get_points3d(), (None, None));
    }
}
