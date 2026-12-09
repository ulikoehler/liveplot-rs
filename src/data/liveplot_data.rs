//! LivePlotData: a view struct combining scope data and traces.

use crate::data::scope::ScopeData;
use crate::data::traces::{TraceData, TraceRef, TracesCollection};
use crate::events::EventController;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub enum ScreenshotTarget {
    CurrentScope(usize),
    VisibleScopes,
    CenterPanel,
    ScopeRect {
        scope_id: usize,
        scope_name: String,
        rect: [f32; 4],
        show_x_axis_label: bool,
        show_y_axis_label: bool,
    },
}

#[derive(Clone, Debug)]
pub struct ScreenshotRequest {
    pub target: ScreenshotTarget,
    pub path: Option<PathBuf>,
}

/// How the per-element scopes of a vector split are arranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitLayout {
    /// Each element scope is a tab in a shared tab bar.
    Tabs,
    /// Element scopes are arranged in a grid.
    Grid,
}

/// Request to split declared vector/matrix groups into per-element
/// scopes — scope *i* holds element *i* of each selected group.
#[derive(Clone, Debug)]
pub struct SplitVectorRequest {
    pub bases: Vec<TraceRef>,
    pub layout: SplitLayout,
    /// Drop the split element traces from all pre-existing scopes.
    pub remove_from_original: bool,
}

#[derive(Default)]
pub struct LivePlotRequests {
    pub save_state: Option<std::path::PathBuf>,
    pub load_state: Option<std::path::PathBuf>,
    pub screenshot: Option<ScreenshotRequest>,
    pub add_scope: bool,
    pub remove_scope: Option<usize>,
    pub split_vector: Option<SplitVectorRequest>,
    pub clear_math: bool,
    pub clear_measurements: bool,
    pub clear_markers: bool,
    pub clear_thresholds: bool,
    pub clear_triggers: bool,
}

/// A view struct that combines scope data and traces for panel rendering.
pub struct LivePlotData<'a> {
    pub scope_data: Vec<&'a mut ScopeData>,
    pub traces: &'a mut TracesCollection,
    // Optional requests set by panel UI to trigger app-level persistence actions.
    pub pending_requests: &'a mut LivePlotRequests,
    /// Optional event controller for emitting events from panels.
    pub event_ctrl: Option<EventController>,
    /// Set by panels when a user-initiated setting change occurs (for undo tracking).
    pub settings_changed: bool,
}

impl<'a> LivePlotData<'a> {
    pub fn pause_all(&mut self) {
        for scope in self.scope_data.iter_mut() {
            let scope = &mut **scope;
            scope.paused = true;
        }
        self.traces.take_snapshot();
    }

    pub fn resume_all(&mut self) {
        for scope in self.scope_data.iter_mut() {
            let scope = &mut **scope;
            scope.paused = false;
        }
        self.traces.clear_snapshot();
    }

    pub fn request_clear_all(&mut self) {
        self.traces.clear_all();
        for scope in self.scope_data.iter_mut() {
            let scope = &mut **scope;
            scope.clicked_point = None;
        }
        self.pending_requests.clear_measurements = true;
        self.pending_requests.clear_markers = true;
        self.pending_requests.clear_thresholds = true;
        self.pending_requests.clear_triggers = true;
        self.pending_requests.clear_math = true;
        if let Some(ctrl) = &self.event_ctrl {
            ctrl.emit_filtered(crate::events::PlotEvent::new(
                crate::events::EventKind::DATA_CLEARED,
            ));
        }
    }

    pub fn toggle_pause(&mut self) {
        if self.are_all_paused() {
            self.resume_all();
        } else {
            self.pause_all();
        }
    }

    pub fn pause(&mut self, scope_id: usize) {
        for scope in self.scope_data.iter_mut() {
            let scope = &mut **scope;
            if scope.id == scope_id {
                scope.paused = true;
                break;
            }
        }
        if !self.traces.has_snapshot() {
            self.traces.take_snapshot();
        }
    }

    pub fn resume(&mut self, scope_id: usize) {
        for scope in self.scope_data.iter_mut() {
            let scope = &mut **scope;
            if scope.id == scope_id {
                scope.paused = false;
                break;
            }
        }
        if self.scope_data.iter().all(|scope| !scope.paused) {
            self.traces.clear_snapshot();
        }
    }

    pub fn are_all_paused(&self) -> bool {
        self.scope_data.iter().all(|scope| scope.paused) && self.traces.has_snapshot()
    }

    pub fn get_trace_or_new(&mut self, name: &TraceRef) -> &mut TraceData {
        let is_new = !self.traces.contains_key(name);

        // Create trace if missing. Don't keep a borrow of the returned trace
        // across the mutation of scope structures.
        let traces = if is_new {
            let mut first: Option<&mut ScopeData> = None;
            let mut target: Option<&mut ScopeData> = None;
            for s in self.scope_data.iter_mut() {
                if s.is_default_target {
                    target = Some(&mut **s);
                    break;
                }
                if first.is_none() {
                    first = Some(&mut **s);
                }
            }
            if let Some(target) = target.or(first) {
                target.assign_new_traces(std::iter::once(name.clone()), self.traces);
            }
            self.traces.get_trace_or_new(name)
        } else {
            self.traces.get_trace_or_new(name)
        };
        traces
    }

    pub fn remove_trace(&mut self, name: &TraceRef) {
        self.traces.remove_trace(name);
        for scope in self.scope_data.iter_mut() {
            let scope = &mut **scope;
            scope.trace_order.retain(|n| n != name);
        }
    }

    pub fn get_drawn_points(&self, name: &TraceRef, scope_id: usize) -> Option<Vec<[f64; 2]>> {
        self.scope_data.iter().find_map(|scope| {
            let scope = &**scope;
            if scope.id == scope_id {
                scope.get_drawn_points(name, &*self.traces)
            } else {
                None
            }
        })
    }

    pub fn get_all_drawn_points(&self) -> HashMap<TraceRef, Vec<[f64; 2]>> {
        let mut result: HashMap<TraceRef, Vec<[f64; 2]>> = HashMap::new();
        for scope in self.scope_data.iter() {
            let scope = &**scope;
            for (name, pts) in scope.get_all_drawn_points(&*self.traces) {
                // If the trace already exists in the result (present in another
                // scope), merge points by adding any points that are not yet
                // present. Keep the merged points sorted by X and remove
                // duplicates (by X within a small tolerance).
                if let Some(existing) = result.get_mut(&name) {
                    // Merge existing and pts into a new sorted, deduped vector
                    let mut merged: Vec<[f64; 2]> = existing
                        .iter()
                        .copied()
                        .chain(pts.iter().copied())
                        .collect();
                    merged.sort_by(|a, b| {
                        a[0].partial_cmp(&b[0]).unwrap_or(std::cmp::Ordering::Equal)
                    });
                    // Deduplicate by timestamp (x) with a small tolerance
                    let mut deduped: Vec<[f64; 2]> = Vec::new();
                    let eps = 1e-12_f64;
                    for pt in merged.into_iter() {
                        if let Some(last) = deduped.last() {
                            if (last[0] - pt[0]).abs() <= eps {
                                // same timestamp: keep the existing `last` (do nothing)
                                continue;
                            }
                        }
                        deduped.push(pt);
                    }
                    *existing = deduped;
                } else {
                    result.insert(name, pts);
                }
            }
        }
        result
    }

    pub fn get_all_drawn_points_from_scope(
        &self,
        scope_id: usize,
    ) -> HashMap<TraceRef, Vec<[f64; 2]>> {
        self.scope_data
            .iter()
            .find_map(|scope| {
                let scope = &**scope;
                if scope.id == scope_id {
                    Some(scope.get_all_drawn_points(&*self.traces))
                } else {
                    None
                }
            })
            .unwrap_or_default()
    }

    #[inline]
    pub fn scope_by_id(&self, scope_id: usize) -> Option<&ScopeData> {
        self.scope_data.iter().find_map(|scope| {
            let scope = &**scope;
            if scope.id == scope_id {
                Some(scope)
            } else {
                None
            }
        })
    }

    pub fn scope_by_id_mut(&mut self, scope_id: usize) -> Option<&mut ScopeData> {
        self.scope_data.iter_mut().find_map(|scope| {
            if scope.id == scope_id {
                Some(&mut **scope)
            } else {
                None
            }
        })
    }

    pub fn scope_containing_trace(&self, name: &TraceRef) -> Option<&ScopeData> {
        self.scope_data.iter().find_map(|scope| {
            let scope = &**scope;
            if scope.trace_order.iter().any(|n| n == name) {
                Some(scope)
            } else {
                None
            }
        })
    }

    pub fn fit_all_bounds(&mut self) {
        for scope in self.scope_data.iter_mut() {
            let scope = &mut **scope;
            if scope.scope_type == crate::data::scope::ScopeType::XYZScope {
                scope.fit_xyz_view();
            } else {
                scope.fit_bounds(&*self.traces, false);
            }
        }
    }

    pub fn fit_all_y_bounds(&mut self) {
        for scope in self.scope_data.iter_mut() {
            let scope = &mut **scope;
            scope.fit_y_bounds(&*self.traces, false);
        }
    }

    pub fn primary_scope(&self) -> Option<&ScopeData> {
        self.scope_data.first().map(|scope| &**scope)
    }

    pub fn primary_scope_mut(&mut self) -> Option<&mut ScopeData> {
        self.scope_data.first_mut().map(|scope| &mut **scope)
    }
}
