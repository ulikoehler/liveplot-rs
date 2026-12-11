use super::scope_ui::ScopePanel;
use crate::app::ScreenshotCropTarget;
use crate::data::axis1d::{Axis1D, GlobalAxis};
use crate::data::data::{ScreenshotRequest, ScreenshotTarget};
use crate::data::scope::{ScopeData, ScopeType};
use crate::data::traces::{TraceRef, TracesCollection};
use crate::icons::{ICON_ADD, ICON_DELETE_SWEEP, ICON_REMOVE, ICON_VIEW_SIDEBAR, ICON_VISIBILITY};
use egui::{Stroke, Ui, Visuals, WidgetText};
use egui_tiles::{
    Behavior, Container, Linear, LinearDir, SimplificationOptions, TabState, Tabs, Tile, TileId,
    Tiles, Tree, UiResponse,
};
use std::collections::{HashMap, HashSet};

pub struct LiveplotPanel {
    tree: Tree<ScopePanel>,
    next_scope_idx: usize,
    /// Cached event controller to propagate to newly added scopes.
    event_ctrl_cache: Option<crate::events::EventController>,
    /// Set to true when a structural change occurs (add/remove scope).
    pub(crate) structure_changed: bool,
    /// Axis regeneration is briefly frozen after interactive pan/zoom/fit
    /// changes so dependent math is recomputed once interaction settles.
    axis_interaction_freeze_until: Option<std::time::Instant>,
}

impl Default for LiveplotPanel {
    fn default() -> Self {
        Self::new_with_id("liveplot_scopes", 0)
    }
}

impl LiveplotPanel {
    /// Create a new `LiveplotPanel` with a unique tree ID and scope name suffix.
    ///
    /// Use `new_with_id` when embedding multiple `LiveplotPanel` instances in the
    /// same egui context to avoid widget ID collisions.
    ///
    /// - `tree_key`: used as a prefix in the egui tree ID so each instance gets
    ///   its own pan/zoom state.
    /// - `scope_id_offset`: added to the default scope index so the scope's plot
    ///   ID (`scope_plot_<name>`) is unique across instances.
    pub fn new_with_id(
        tree_key: impl std::hash::Hash + std::fmt::Debug,
        scope_id_offset: usize,
    ) -> Self {
        let mut tiles = Tiles::default();
        let mut scope = ScopePanel::new(0);
        scope.set_controls_in_toolbar(true);
        // Give the scope a name that includes the offset so the egui Plot ID is unique.
        if scope_id_offset != 0 {
            scope.set_name(format!("Scope 1 ({})", scope_id_offset));
        }
        let root_pane = tiles.insert_pane(scope);
        let root = tiles.insert_tab_tile(vec![root_pane]);
        Self {
            tree: Tree::new(egui::Id::unique(("liveplot_scopes", tree_key)), root, tiles),
            next_scope_idx: 1,
            event_ctrl_cache: None,
            structure_changed: false,
            axis_interaction_freeze_until: None,
        }
    }
    /// Get immutable references to all scope data, sorted by id.
    pub fn get_data(&self) -> Vec<&ScopeData> {
        let mut scopes_data: Vec<&ScopeData> = self
            .tree
            .tiles
            .tiles()
            .filter_map(|tile| match tile {
                Tile::Pane(pane) => Some(pane.get_data()),
                _ => None,
            })
            .collect();
        scopes_data.sort_by_key(|s| s.id);
        scopes_data
    }

    /// Immutable references to all scope panels, sorted by scope id.
    ///
    /// Unlike [`get_data`](Self::get_data) this yields the panels themselves,
    /// giving access to panel-level state (e.g. `legend_overlay_rect`) that
    /// is not part of `ScopeData`.
    pub fn scope_panels(&self) -> Vec<&ScopePanel> {
        let mut panels: Vec<&ScopePanel> = self
            .tree
            .tiles
            .tiles()
            .filter_map(|tile| match tile {
                Tile::Pane(pane) => Some(pane),
                _ => None,
            })
            .collect();
        panels.sort_by_key(|p| p.id());
        panels
    }

    /// Mutable references to all scope panels, sorted by scope id.
    /// Needed by e2e tests for panel-level setters (e.g.
    /// `set_zoom_mode`) that are not part of `ScopeData`.
    pub fn scope_panels_mut(&mut self) -> Vec<&mut ScopePanel> {
        let mut panels: Vec<&mut ScopePanel> = self
            .tree
            .tiles
            .tiles_mut()
            .filter_map(|tile| match tile {
                Tile::Pane(pane) => Some(pane),
                _ => None,
            })
            .collect();
        panels.sort_by_key(|p| p.id());
        panels
    }

    pub fn get_data_mut(&mut self) -> Vec<&mut ScopeData> {
        let scopes_data: Vec<&mut ScopeData> = self
            .tree
            .tiles
            .tiles_mut()
            .filter_map(|tile| match tile {
                Tile::Pane(pane) => Some(pane.get_data_mut()),
                _ => None,
            })
            .collect();

        // Ensure a stable, predictable ordering by scope id (ascending).
        // New scopes are allocated with increasing ids, so this keeps newly
        // added scopes at the end of the returned list.
        let mut scopes_data = scopes_data;
        scopes_data.sort_by_key(|s| s.id);
        scopes_data
    }

    pub fn scope_states(&self) -> Vec<crate::persistence::ScopeStateSerde> {
        let mut states: Vec<(usize, crate::persistence::ScopeStateSerde)> = self
            .tree
            .tiles
            .tiles()
            .filter_map(|tile| match tile {
                Tile::Pane(pane) => {
                    Some((pane.id(), crate::persistence::ScopeStateSerde::from(pane)))
                }
                _ => None,
            })
            .collect();
        states.sort_by_key(|(id, _)| *id);
        states.into_iter().map(|(_, state)| state).collect()
    }

    pub fn update_data(&mut self, traces: &TracesCollection) {
        self.sync_default_scope_target();
        self.collect_trace_moves();
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                pane.update_data(traces);
            }
        }
    }

    /// Number of samples spanning a global axis trace. Multi-interval axes
    /// distribute this budget over their intervals proportional to width.
    const VIEW_TRACE_SAMPLES: usize = 512;

    /// Regenerate the single global axis pseudo-traces (`x`, `y`, `z`, `t`)
    /// and drop panel-maintained axis traces that are no longer needed.
    ///
    /// Unlike the earlier per-scope `x-<scope>` publication, these axes are
    /// shared by all scopes and math definitions. Spatial axes exist when a
    /// scope type needs them; `t` exists whenever any scope exists. Ranges
    /// from multiple scopes are merged into multi-interval [`Axis1D`] grids:
    /// overlapping or nearly overlapping ranges share one interval, while
    /// far-apart ranges remain disjoint and contain no wasted samples in the
    /// gap.
    ///
    /// Called once per frame from `update_data`; bounds are read from the
    /// previous frame's render, so pan/zoom is tracked with one frame of lag.
    pub fn sync_view_traces(&mut self, traces: &mut TracesCollection) {
        if !self.structure_changed
            && self
                .axis_interaction_freeze_until
                .is_some_and(|until| std::time::Instant::now() < until)
        {
            return;
        }
        let latest_data_time = Self::latest_real_data_time(traces);
        let mut ranges: HashMap<GlobalAxis, Vec<(f64, f64)>> = HashMap::new();
        let mut any_scope = false;

        for pane in self.scope_panels() {
            let s = pane.get_data();
            any_scope = true;
            ranges
                .entry(GlobalAxis::T)
                .or_default()
                .push(Self::time_view_bounds(s, latest_data_time));
            match s.scope_type {
                ScopeType::XYScope => {
                    ranges
                        .entry(GlobalAxis::X)
                        .or_default()
                        .push(s.x_axis.bounds);
                    ranges
                        .entry(GlobalAxis::Y)
                        .or_default()
                        .push(s.y_axis.bounds);
                }
                ScopeType::XYZScope => {
                    ranges
                        .entry(GlobalAxis::X)
                        .or_default()
                        .push(s.x_axis.bounds);
                    ranges
                        .entry(GlobalAxis::Y)
                        .or_default()
                        .push(s.y_axis.bounds);
                    ranges
                        .entry(GlobalAxis::Z)
                        .or_default()
                        .push(s.z_axis.bounds);
                }
                ScopeType::XYTimeScope => {
                    // X is the fixed time axis in this mode, not a spatial
                    // math axis. Its range is already represented by the
                    // global `t` axis collected above; only Y/Z are spatial.
                    ranges
                        .entry(GlobalAxis::Y)
                        .or_default()
                        .push(s.y_axis.bounds);
                    ranges
                        .entry(GlobalAxis::Z)
                        .or_default()
                        .push(s.z_axis.bounds);
                }
                ScopeType::TimeScope => {}
            }
        }
        if !any_scope {
            ranges.clear();
        }

        let mut wanted: Vec<(TraceRef, Vec<[f64; 2]>)> = Vec::new();
        let mut global_axes = HashMap::new();
        let mut global_axis_names = HashMap::new();
        for axis in [GlobalAxis::X, GlobalAxis::Y, GlobalAxis::Z, GlobalAxis::T] {
            let Some(axis_ranges) = ranges.get(&axis) else {
                continue;
            };
            let axis1d = Axis1D::from_ranges(axis_ranges.iter().copied(), Self::VIEW_TRACE_SAMPLES);
            if axis1d.samples.is_empty() {
                continue;
            }
            let name = TraceRef(Self::global_axis_trace_name(axis, traces));
            wanted.push((name.clone(), axis1d.identity_points()));
            global_axes.insert(axis, axis1d);
            global_axis_names.insert(axis, name);
        }
        let mut axes_changed =
            traces.global_axes != global_axes || traces.global_axis_names != global_axis_names;
        traces.global_axes = global_axes;
        traces.global_axis_names = global_axis_names;

        wanted.sort_by(|a, b| a.0 .0.cmp(&b.0 .0));
        wanted.dedup_by(|a, b| a.0 == b.0);
        let wanted_names: HashSet<TraceRef> = wanted.iter().map(|(n, _)| n.clone()).collect();

        // Drop panel-maintained axis traces that are no longer wanted (scope
        // type removed, fallback name changed, or an old per-scope axis trace
        // from a migrated session). The set lives on `TracesCollection` so
        // consumers such as the math panel can treat these inputs as volatile.
        let stale: Vec<TraceRef> = traces
            .axis_trace_names
            .difference(&wanted_names)
            .cloned()
            .collect();
        if !stale.is_empty() {
            axes_changed = true;
        }
        for name in stale {
            traces.remove_trace(&name);
        }

        for (name, points) in wanted {
            let is_new = traces.get_trace(&name).is_none();
            let unchanged = traces.get_trace(&name).is_some_and(|tr| {
                tr.live.len() == points.len() && tr.live.iter().copied().eq(points.iter().copied())
            });
            let tr = traces.get_trace_or_new(&name);
            if is_new {
                tr.info = "global axis".to_string();
            }
            if !unchanged {
                tr.set_live_points(&points);
                axes_changed = true;
            }
            traces.axis_trace_names.insert(name);
        }
        if axes_changed {
            traces.axis_generation = traces.axis_generation.wrapping_add(1);
        }
    }

    /// Choose the display name for a global axis. Preferred short names are
    /// used unless a real user trace already occupies them; in that case the
    /// deterministic `axis-*` fallback is used. If both names collide, a
    /// numbered fallback keeps the internal axis from overwriting user data.
    fn global_axis_trace_name(axis: GlobalAxis, traces: &TracesCollection) -> String {
        let preferred = axis.preferred_name();
        let preferred_ref = TraceRef(preferred.to_string());
        let preferred_is_user_trace = traces.contains_key(&preferred_ref)
            && !traces.axis_trace_names.contains(&preferred_ref);
        if !preferred_is_user_trace {
            return preferred.to_string();
        }

        let fallback = axis.fallback_name().to_string();
        let fallback_ref = TraceRef(fallback.clone());
        if !traces.contains_key(&fallback_ref) || traces.axis_trace_names.contains(&fallback_ref) {
            return fallback;
        }
        for idx in 2..100 {
            let candidate = format!("{}-{idx}", axis.fallback_name());
            let candidate_ref = TraceRef(candidate.clone());
            if !traces.contains_key(&candidate_ref) {
                return candidate;
            }
        }
        format!("{}-overflow", axis.fallback_name())
    }

    /// Latest timestamp of non-view input data. Previously generated axis
    /// traces are deliberately ignored to avoid feedback into themselves.
    fn latest_real_data_time(traces: &TracesCollection) -> Option<f64> {
        traces
            .traces_iter()
            .filter(|(name, _)| !traces.axis_trace_names.contains(*name))
            .filter_map(|(_, tr)| tr.live.back().map(|p| p[0]))
            .fold(None, |acc: Option<f64>, t| {
                Some(acc.map_or(t, |v| v.max(t)))
            })
    }

    /// Time range contributed by one scope to the global `t` axis. Time
    /// scopes use their visible time range directly. Other scope types use
    /// the newest real data timestamp and their configured time window.
    fn time_view_bounds(scope: &crate::data::scope::ScopeData, latest: Option<f64>) -> (f64, f64) {
        if matches!(
            scope.scope_type,
            ScopeType::TimeScope | ScopeType::XYTimeScope
        ) {
            return scope.x_axis.bounds;
        }
        if let Some(latest) = latest {
            (latest - scope.time_window.max(1e-9), latest)
        } else {
            (0.0, scope.time_window.max(1e-9))
        }
    }

    pub fn render_menu(&mut self, ui: &mut Ui, traces: &mut TracesCollection, collapsed: bool) {
        let mut remove_target: Option<TileId> = None;
        let can_remove = self
            .tree
            .tiles
            .tiles()
            .filter(|t| matches!(t, Tile::Pane(_)))
            .count()
            > 1;

        // Collect pane ids and sort them by panel id (scope id) so menus show
        // scopes in ascending id order (newer scopes last).
        let mut pane_ids: Vec<TileId> = self
            .tree
            .tiles
            .iter()
            .filter_map(|(id, tile)| match tile {
                Tile::Pane(_) => Some(*id),
                _ => None,
            })
            .collect();
        pane_ids.sort_by_key(|tid| {
            self.tree
                .tiles
                .get(*tid)
                .and_then(|t| match t {
                    Tile::Pane(p) => Some(p.id()),
                    _ => None,
                })
                .unwrap_or(0usize)
        });

        // Add an icon to the Scopes menu for easier recognition; collapse to icon when narrow
        let scopes_label = if collapsed {
            ICON_VISIBILITY.codepoint.to_string()
        } else {
            format!("{} Scopes", ICON_VISIBILITY.codepoint)
        };
        egui::containers::menu::MenuButton::new(scopes_label)
            .config(
                egui::containers::menu::MenuConfig::new()
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
            )
            .ui(ui, |ui| {
                if ui
                    .button(format!("{} Add scope", ICON_ADD.codepoint))
                    .clicked()
                {
                    self.add_scope();
                    self.structure_changed = true;
                }

                if ui
                    .button(format!("{} Clear all", ICON_DELETE_SWEEP.codepoint))
                    .on_hover_text("Clear all trace data")
                    .clicked()
                {
                    traces.clear_all();
                    for tile in self.tree.tiles.tiles_mut() {
                        if let Tile::Pane(pane) = tile {
                            pane.get_data_mut().clicked_point = None;
                        }
                    }
                    ui.close();
                }

                ui.separator();

                for tile_id in pane_ids.iter().copied() {
                    if let Some(Tile::Pane(panel)) = self.tree.tiles.get_mut(tile_id) {
                        let name = panel.name().to_string();
                        ui.menu_button(name, |ui| {
                            panel.render_menu(ui, traces);
                            if can_remove {
                                ui.separator();
                                if ui
                                    .button("Remove scope")
                                    .on_hover_text("Remove this scope from layout")
                                    .clicked()
                                {
                                    remove_target = Some(tile_id);
                                    ui.close();
                                }
                            }
                        });
                    }
                }
            });

        if let Some(id) = remove_target {
            self.remove_scope(id);
            self.structure_changed = true;
        }
    }

    pub fn render_panel<F>(&mut self, ui: &mut Ui, draw_overlays: F, traces: &mut TracesCollection)
    where
        F: FnMut(
            &mut dyn crate::panels::plot_backend::PlotBackend,
            &ScopeData,
            &TracesCollection,
            &mut Vec<crate::panels::scope_legend::LegendEntryData>,
        ),
    {
        if self.tree.is_empty() {
            ui.label("No scope panels. Add one from the menu.");
            return;
        }

        let mut behavior = ScopeBehavior {
            draw_overlays,
            traces,
            controls_toggle: None,
        };
        self.tree.ui(&mut behavior, ui);

        // Apply the controls toggle to the scopes of the tab bar whose button was pressed.
        if let Some((pane_ids, new_state)) = behavior.controls_toggle {
            for id in pane_ids {
                if let Some(Tile::Pane(pane)) = self.tree.tiles.get_mut(id) {
                    pane.set_controls_in_toolbar(new_state);
                }
            }
        }
    }

    /// Arrange all currently existing scope panes in one vertical linear layout.
    /// This is primarily useful for examples and embedded applications that
    /// preconfigure multiple independent scopes and want them visible at once
    /// rather than grouped under the default tab container.
    pub fn arrange_scopes_vertical(&mut self) {
        let mut panes: Vec<(usize, TileId)> = self
            .tree
            .tiles
            .iter()
            .filter_map(|(id, tile)| match tile {
                Tile::Pane(pane) => Some((pane.id(), *id)),
                _ => None,
            })
            .collect();
        panes.sort_by_key(|(scope_id, _)| *scope_id);
        let pane_ids: Vec<TileId> = panes.into_iter().map(|(_, id)| id).collect();
        if pane_ids.len() < 2 {
            return;
        }
        // Reparenting a pane without removing its old container leaves an
        // unreachable container behind that still claims to be the pane's
        // parent (`egui_tiles` discovers parents by scanning all tiles). The
        // flattened arrangement replaces every old layout container; only the
        // pane tiles themselves are retained.
        let container_ids: Vec<TileId> = self
            .tree
            .tiles
            .iter()
            .filter_map(|(id, tile)| matches!(tile, Tile::Container(_)).then_some(*id))
            .collect();
        for id in container_ids {
            self.tree.tiles.remove(id);
        }
        let root = self
            .tree
            .tiles
            .insert_container(Linear::new(LinearDir::Vertical, pane_ids));
        self.tree.root = Some(root);
        self.structure_changed = true;
    }

    pub fn add_scope(&mut self) -> usize {
        let new_scope_id = self.next_scope_idx;
        let mut scope = ScopePanel::new(self.next_scope_idx);
        scope.event_ctrl = self.event_ctrl_cache.clone();
        let id = self.tree.tiles.insert_pane(scope);
        self.next_scope_idx += 1;

        if let Some(root_id) = self.tree.root {
            match self.tree.tiles.get_mut(root_id) {
                Some(Tile::Container(Container::Tabs(tabs))) => {
                    tabs.add_child(id);
                    tabs.set_active(id);
                }
                Some(Tile::Container(Container::Linear(linear))) => {
                    linear.children.push(id);
                }
                Some(Tile::Pane(_)) => {
                    let previous = self.tree.root.unwrap();
                    let tabs = Tabs::new(vec![previous, id]);
                    let new_root = self.tree.tiles.insert_container(tabs);
                    self.tree.root = Some(new_root);
                }
                _ => {}
            }
        } else {
            let root = self.tree.tiles.insert_tab_tile(vec![id]);
            self.tree.root = Some(root);
        }

        // Emit SCOPE_ADDED event
        if let Some(ctrl) = &self.event_ctrl_cache {
            let mut evt = crate::events::PlotEvent::new(crate::events::EventKind::SCOPE_ADDED);
            evt.scope_manage = Some(crate::events::ScopeManageMeta {
                scope_id: new_scope_id,
                scope_name: None,
            });
            ctrl.emit_filtered(evt);
        }

        new_scope_id
    }

    /// Split declared vector/matrix groups into per-element scopes:
    /// scope *i* holds element *i* of every group in `bases` (missing
    /// elements are skipped).  The new scopes are placed under one shared
    /// `Tabs` or `Grid` container appended to the root, and — when
    /// `remove_from_original` is set — the split elements are removed
    /// from all pre-existing scopes.
    ///
    /// Returns the new scope ids.
    pub fn split_vector_groups(
        &mut self,
        bases: &[crate::data::traces::TraceRef],
        layout: crate::data::data::SplitLayout,
        remove_from_original: bool,
        traces: &TracesCollection,
    ) -> Vec<usize> {
        let groups: Vec<&crate::data::vector::VectorGroup> = bases
            .iter()
            .filter_map(|b| traces.vectors.group(b))
            .collect();
        if groups.is_empty() {
            return Vec::new();
        }
        let n = groups.iter().map(|g| g.elements.len()).max().unwrap_or(0);
        if n == 0 {
            return Vec::new();
        }
        let single = groups.len() == 1;

        let mut pane_ids: Vec<TileId> = Vec::with_capacity(n);
        let mut new_scope_ids: Vec<usize> = Vec::with_capacity(n);
        for i in 0..n {
            let scope_id = self.next_scope_idx;
            let mut scope = ScopePanel::new(scope_id);
            scope.event_ctrl = self.event_ctrl_cache.clone();
            let name = if single {
                groups[0]
                    .elements
                    .get(i)
                    .map(|e| e.0.clone())
                    .unwrap_or_else(|| format!("elem {i}"))
            } else {
                format!("elem {i}")
            };
            scope.set_name(name);
            {
                let data = scope.get_data_mut();
                for g in &groups {
                    if let Some(el) = g.elements.get(i) {
                        data.trace_order.push(el.clone());
                    }
                }
            }
            let pane_id = self.tree.tiles.insert_pane(scope);
            pane_ids.push(pane_id);
            new_scope_ids.push(scope_id);
            self.next_scope_idx += 1;

            if let Some(ctrl) = &self.event_ctrl_cache {
                let mut evt = crate::events::PlotEvent::new(crate::events::EventKind::SCOPE_ADDED);
                evt.scope_manage = Some(crate::events::ScopeManageMeta {
                    scope_id,
                    scope_name: None,
                });
                ctrl.emit_filtered(evt);
            }
        }

        let container =
            match layout {
                crate::data::data::SplitLayout::Tabs => self
                    .tree
                    .tiles
                    .insert_container(Tabs::new(pane_ids.clone())),
                crate::data::data::SplitLayout::Grid => {
                    // Nested Linears rather than egui_tiles::Grid so the layout
                    // survives `scope_layout_state` round-trips (the serde has
                    // no Grid variant).
                    let cols = (n as f32).sqrt().ceil() as usize;
                    let mut rows: Vec<TileId> = Vec::new();
                    for chunk in pane_ids.chunks(cols.max(1)) {
                        if chunk.len() == 1 {
                            rows.push(chunk[0]);
                        } else {
                            rows.push(self.tree.tiles.insert_container(Linear::new(
                                LinearDir::Horizontal,
                                chunk.to_vec(),
                            )));
                        }
                    }
                    if rows.len() == 1 {
                        rows[0]
                    } else {
                        self.tree
                            .tiles
                            .insert_container(Linear::new(LinearDir::Vertical, rows))
                    }
                }
            };

        match self.tree.root.and_then(|r| self.tree.tiles.get_mut(r)) {
            Some(Tile::Container(Container::Tabs(tabs))) => {
                tabs.add_child(container);
                tabs.set_active(container);
            }
            Some(Tile::Container(Container::Linear(linear))) => {
                linear.children.push(container);
            }
            Some(Tile::Container(Container::Grid(grid))) => {
                grid.add_child(container);
            }
            Some(Tile::Pane(_)) | None => {
                if let Some(previous) = self.tree.root {
                    let tabs = Tabs::new(vec![previous, container]);
                    let new_root = self.tree.tiles.insert_container(tabs);
                    self.tree.root = Some(new_root);
                } else {
                    self.tree.root = Some(container);
                }
            }
        }

        if remove_from_original {
            let pane_set: std::collections::HashSet<TileId> = pane_ids.iter().copied().collect();
            let split_names: std::collections::HashSet<&crate::data::traces::TraceRef> =
                groups.iter().flat_map(|g| g.elements.iter()).collect();
            for (tile_id, tile) in self.tree.tiles.iter_mut() {
                if pane_set.contains(tile_id) {
                    continue;
                }
                if let Tile::Pane(pane) = tile {
                    let data = pane.get_data_mut();
                    for name in &split_names {
                        data.remove_trace(name);
                    }
                }
            }
        }

        self.structure_changed = true;
        new_scope_ids
    }

    fn remove_scope(&mut self, tile_id: TileId) {
        let removed_id = match self.tree.tiles.get(tile_id) {
            Some(Tile::Pane(pane)) => Some(pane.id()),
            _ => None,
        };

        if self
            .tree
            .tiles
            .tiles()
            .filter(|t| matches!(t, Tile::Pane(_)))
            .count()
            <= 1
        {
            return;
        }

        if let Some(root_id) = self.tree.root {
            if let Some(Tile::Container(Container::Tabs(tabs))) = self.tree.tiles.get_mut(root_id) {
                tabs.children.retain(|c| *c != tile_id);
                if tabs.active == Some(tile_id) {
                    tabs.active = tabs.children.first().copied();
                }
                if tabs.children.is_empty() {
                    self.tree.root = None;
                }
            }
        }

        self.tree.remove_recursively(tile_id);
        let mut noop = NoopBehavior;
        self.tree.gc(&mut noop);

        // Emit SCOPE_REMOVED event
        if let (Some(ctrl), Some(sid)) = (&self.event_ctrl_cache, removed_id) {
            let mut evt = crate::events::PlotEvent::new(crate::events::EventKind::SCOPE_REMOVED);
            evt.scope_manage = Some(crate::events::ScopeManageMeta {
                scope_id: sid,
                scope_name: None,
            });
            ctrl.emit_filtered(evt);
        }
    }

    pub fn remove_scope_by_id(&mut self, scope_id: usize) -> bool {
        let pane_ids: Vec<(TileId, usize)> = self
            .tree
            .tiles
            .iter()
            .filter_map(|(id, tile)| match tile {
                Tile::Pane(pane) => Some((*id, pane.id())),
                _ => None,
            })
            .collect();

        let pane_count = pane_ids.len();
        if pane_count <= 1 {
            return false;
        }

        if let Some((tile_id, _)) = pane_ids.into_iter().find(|(_tid, sid)| *sid == scope_id) {
            self.remove_scope(tile_id);
            return true;
        }
        false
    }

    /// Return the current next_scope_idx counter.
    pub fn next_scope_idx(&self) -> usize {
        self.next_scope_idx
    }

    pub fn scope_layout_state(&self) -> Option<crate::persistence::ScopeLayoutNodeSerde> {
        let root = self.tree.root?;
        self.capture_layout_node(root)
    }

    fn capture_layout_node(
        &self,
        tile_id: TileId,
    ) -> Option<crate::persistence::ScopeLayoutNodeSerde> {
        match self.tree.tiles.get(tile_id)? {
            Tile::Pane(panel) => Some(crate::persistence::ScopeLayoutNodeSerde::Pane {
                scope_id: panel.id(),
            }),
            Tile::Container(Container::Tabs(tabs)) => {
                let children: Vec<_> = tabs
                    .children
                    .iter()
                    .filter_map(|child| self.capture_layout_node(*child))
                    .collect();
                if children.is_empty() {
                    return None;
                }
                let active_scope_id = tabs
                    .active
                    .and_then(|active_id| self.scope_id_for_tile(active_id));
                Some(crate::persistence::ScopeLayoutNodeSerde::Tabs {
                    active_scope_id,
                    children,
                })
            }
            Tile::Container(Container::Linear(linear)) => {
                let children: Vec<_> = linear
                    .children
                    .iter()
                    .filter_map(|child| self.capture_layout_node(*child))
                    .collect();
                if children.is_empty() {
                    return None;
                }
                let direction = match linear.dir {
                    LinearDir::Horizontal => {
                        crate::persistence::ScopeLayoutDirectionSerde::Horizontal
                    }
                    LinearDir::Vertical => crate::persistence::ScopeLayoutDirectionSerde::Vertical,
                };
                Some(crate::persistence::ScopeLayoutNodeSerde::Linear {
                    direction,
                    children,
                })
            }
            Tile::Container(Container::Grid(_)) => {
                // Grid layouts are uncommon in this UI; ignore for now and fall back.
                None
            }
        }
    }

    fn scope_id_for_tile(&self, tile_id: TileId) -> Option<usize> {
        self.tree.tiles.get(tile_id).and_then(|tile| match tile {
            Tile::Pane(panel) => Some(panel.id()),
            _ => None,
        })
    }

    fn pane_scope_id_from_tiles(tiles: &Tiles<ScopePanel>, tile_id: TileId) -> Option<usize> {
        tiles.get(tile_id).and_then(|tile| match tile {
            Tile::Pane(panel) => Some(panel.id()),
            _ => None,
        })
    }

    fn build_layout_node_from_serde(
        tiles: &mut Tiles<ScopePanel>,
        node: &crate::persistence::ScopeLayoutNodeSerde,
        scope_panels: &mut std::collections::HashMap<usize, ScopePanel>,
    ) -> Option<TileId> {
        match node {
            crate::persistence::ScopeLayoutNodeSerde::Pane { scope_id } => {
                let panel = scope_panels.remove(scope_id)?;
                Some(tiles.insert_pane(panel))
            }
            crate::persistence::ScopeLayoutNodeSerde::Tabs {
                active_scope_id,
                children,
            } => {
                let child_ids: Vec<TileId> = children
                    .iter()
                    .filter_map(|child| {
                        Self::build_layout_node_from_serde(tiles, child, scope_panels)
                    })
                    .collect();
                if child_ids.is_empty() {
                    return None;
                }
                let mut tabs = Tabs::new(child_ids.clone());
                tabs.active = active_scope_id.and_then(|sid| {
                    child_ids.iter().copied().find(|tile_id| {
                        Self::pane_scope_id_from_tiles(tiles, *tile_id).is_some_and(|id| id == sid)
                    })
                });
                Some(tiles.insert_container(tabs))
            }
            crate::persistence::ScopeLayoutNodeSerde::Linear {
                direction,
                children,
            } => {
                let child_ids: Vec<TileId> = children
                    .iter()
                    .filter_map(|child| {
                        Self::build_layout_node_from_serde(tiles, child, scope_panels)
                    })
                    .collect();
                if child_ids.is_empty() {
                    return None;
                }
                let dir = match direction {
                    crate::persistence::ScopeLayoutDirectionSerde::Horizontal => {
                        LinearDir::Horizontal
                    }
                    crate::persistence::ScopeLayoutDirectionSerde::Vertical => LinearDir::Vertical,
                };
                Some(tiles.insert_container(Linear::new(dir, child_ids)))
            }
        }
    }

    /// Propagate the total widget size to every scope panel.
    pub fn set_total_widget_size(&mut self, size: egui::Vec2) {
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                pane.total_widget_size = size;
            }
        }
    }

    /// Set the tick-label-hiding thresholds on every scope panel.
    pub fn set_tick_label_thresholds(
        &mut self,
        min_width_for_y_ticklabels: f32,
        min_height_for_x_ticklabels: f32,
    ) {
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                pane.min_width_for_y_ticklabels = min_width_for_y_ticklabels;
                pane.min_height_for_x_ticklabels = min_height_for_x_ticklabels;
            }
        }
    }

    /// Set the legend-hiding thresholds on every scope panel.
    pub fn set_legend_thresholds(&mut self, min_width_for_legend: f32, min_height_for_legend: f32) {
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                pane.min_width_for_legend = min_width_for_legend;
                pane.min_height_for_legend = min_height_for_legend;
            }
        }
    }

    /// Propagate the event controller to every scope panel.
    pub fn set_event_controller(&mut self, ctrl: Option<crate::events::EventController>) {
        self.event_ctrl_cache = ctrl.clone();
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                pane.event_ctrl = ctrl.clone();
            }
        }
    }

    /// Id of the scope that receives newly discovered traces, or `None` when
    /// the primary (first) scope is the target.
    pub fn default_scope_id(&self) -> Option<usize> {
        self.get_data()
            .iter()
            .find(|s| s.is_default_target)
            .map(|s| s.id)
    }

    /// Mark a scope as the default target for newly discovered traces
    /// (`None` clears the flag on all scopes).
    pub fn set_default_scope(&mut self, scope_id: Option<usize>) {
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                let data = pane.get_data_mut();
                data.is_default_target = scope_id.is_some_and(|id| id == data.id);
            }
        }
    }

    /// Consume `wants_default_target` flags set by scope plot drops and
    /// promote that scope to the default target for new traces.
    pub fn sync_default_scope_target(&mut self) {
        let target = self.tree.tiles.tiles_mut().find_map(|t| match t {
            Tile::Pane(p) => {
                let d = p.get_data_mut();
                if d.wants_default_target {
                    d.wants_default_target = false;
                    Some(d.id)
                } else {
                    None
                }
            }
            _ => None,
        });
        if let Some(id) = target {
            self.set_default_scope(Some(id));
        }
    }

    /// Drain `pending_trace_moves` queued by scope plot drops and remove the
    /// moved traces from their origin scopes.
    pub fn collect_trace_moves(&mut self) {
        let mut moves: Vec<(usize, Vec<crate::data::traces::TraceRef>)> = Vec::new();
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                moves.append(&mut pane.pending_trace_moves);
            }
        }
        for (src_id, traces) in moves {
            for tile in self.tree.tiles.tiles_mut() {
                if let Tile::Pane(pane) = tile {
                    let data = pane.get_data_mut();
                    if data.id == src_id {
                        for tr in &traces {
                            data.remove_trace(tr);
                        }
                        pane.settings_changed = true;
                    }
                }
            }
        }
    }

    /// Replace all scope panels with the given scope data states.
    ///
    /// Existing scopes are cleared and new ScopePanels are created with the
    /// provided data. `next_idx` restores the counter so new scopes get
    /// non-colliding ids.
    pub fn restore_scopes(
        &mut self,
        scope_states: Vec<crate::persistence::ScopeStateSerde>,
        next_idx: Option<usize>,
        scope_layout: Option<&crate::persistence::ScopeLayoutNodeSerde>,
    ) {
        if scope_states.is_empty() {
            return;
        }

        // Remove all existing panes
        let _pane_ids: Vec<TileId> = self
            .tree
            .tiles
            .iter()
            .filter_map(|(id, tile)| match tile {
                Tile::Pane(_) => Some(*id),
                _ => None,
            })
            .collect();

        // Create scope panels from the saved states
        let mut scope_panels = std::collections::HashMap::new();
        let mut max_id: usize = 0;
        for ss in scope_states {
            let scope_id = ss.id.unwrap_or(max_id);
            max_id = max_id.max(scope_id + 1);
            let mut panel = ScopePanel::new(scope_id);
            panel.event_ctrl = self.event_ctrl_cache.clone();
            ss.apply_to_panel(&mut panel);
            scope_panels.insert(scope_id, panel);
        }

        let mut tiles = Tiles::default();
        let mut root = scope_layout.and_then(|layout| {
            Self::build_layout_node_from_serde(&mut tiles, layout, &mut scope_panels)
        });

        if !scope_panels.is_empty() {
            let mut remaining: Vec<(usize, ScopePanel)> = scope_panels.into_iter().collect();
            remaining.sort_by_key(|(sid, _)| *sid);
            let mut tile_ids: Vec<TileId> = remaining
                .into_iter()
                .map(|(_, panel)| tiles.insert_pane(panel))
                .collect();
            if let Some(existing_root) = root {
                tile_ids.insert(0, existing_root);
            }
            root = Some(tiles.insert_tab_tile(tile_ids));
        }

        let Some(root_id) = root else {
            return;
        };

        self.tree = Tree::new(egui::Id::unique("liveplot_scopes_restore"), root_id, tiles);

        self.next_scope_idx = next_idx.unwrap_or(max_id);
    }
}

struct ScopeBehavior<'a, F> {
    draw_overlays: F,
    traces: &'a mut TracesCollection,
    /// Set when a tab bar's "Controls" toggle is clicked: the pane tile ids in
    /// that tab bar and the new controls state to apply to them.
    controls_toggle: Option<(Vec<TileId>, bool)>,
}

impl<'a, F> Behavior<ScopePanel> for ScopeBehavior<'a, F>
where
    F: FnMut(
        &mut dyn crate::panels::plot_backend::PlotBackend,
        &ScopeData,
        &TracesCollection,
        &mut Vec<crate::panels::scope_legend::LegendEntryData>,
    ),
{
    fn pane_ui(&mut self, ui: &mut Ui, _tile_id: TileId, pane: &mut ScopePanel) -> UiResponse {
        pane.render_panel(ui, &mut self.draw_overlays, self.traces);
        UiResponse::None
    }

    /// Wrap every bare pane in a `Tabs` container so each scope keeps its
    /// title bar (scope name + controls toggle) also inside `Linear`/`Grid`
    /// layouts such as vertically stacked scopes.
    fn simplification_options(&self) -> SimplificationOptions {
        SimplificationOptions {
            all_panes_must_have_tabs: true,
            ..SimplificationOptions::default()
        }
    }

    fn tab_title_for_pane(&mut self, pane: &ScopePanel) -> WidgetText {
        pane.name().to_string().into()
    }

    /// Slightly taller tab bar for better readability.
    fn tab_bar_height(&self, _style: &egui::Style) -> f32 {
        28.0
    }

    /// Make active tab outline more prominent; show a subtle outline for inactive tabs too.
    fn tab_outline_stroke(
        &self,
        visuals: &Visuals,
        _tiles: &Tiles<ScopePanel>,
        _tile_id: TileId,
        state: &TabState,
    ) -> Stroke {
        if state.active {
            Stroke::new(2.0_f32, visuals.widgets.active.bg_fill)
        } else {
            Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color)
        }
    }

    /// Thicker separator line between tab bar and content.
    fn tab_bar_hline_stroke(&self, visuals: &Visuals) -> Stroke {
        Stroke::new(2.0_f32, visuals.widgets.noninteractive.bg_stroke.color)
    }

    /// Add a "Controls" toggle button on the right side of each tab bar that
    /// only affects the scopes in that tab bar.
    fn top_bar_right_ui(
        &mut self,
        tiles: &Tiles<ScopePanel>,
        ui: &mut Ui,
        _tile_id: TileId,
        tabs: &Tabs,
        _scroll_offset: &mut f32,
    ) {
        let pane_ids: Vec<TileId> = tabs
            .children
            .iter()
            .flat_map(|id| pane_ids_in_subtree(tiles, *id))
            .collect();
        let controls_on = pane_ids
            .iter()
            .any(|id| matches!(tiles.get(*id), Some(Tile::Pane(p)) if p.controls_in_toolbar()));
        let icon = if controls_on {
            ICON_REMOVE.codepoint
        } else {
            ICON_VIEW_SIDEBAR.codepoint
        };
        let label = format!("{icon} Controls");
        if ui
            .small_button(label)
            .on_hover_text("Toggle plot controls for the scopes in this tab bar")
            .clicked()
        {
            self.controls_toggle = Some((pane_ids, !controls_on));
        }
    }
}

/// Collect the tile ids of all panes in the subtree rooted at `tile_id`.
fn pane_ids_in_subtree(tiles: &Tiles<ScopePanel>, tile_id: TileId) -> Vec<TileId> {
    match tiles.get(tile_id) {
        Some(Tile::Pane(_)) => vec![tile_id],
        Some(Tile::Container(container)) => container
            .children()
            .flat_map(|id| pane_ids_in_subtree(tiles, *id))
            .collect(),
        None => Vec::new(),
    }
}

impl LiveplotPanel {
    fn expand_scope_screenshot_rect(data: &ScopeData, rect: [f32; 4]) -> [f32; 4] {
        let mut out = rect;
        let x_pad = if data.y_axis.show_label { 56.0 } else { 28.0 };
        let y_pad = if data.x_axis.show_label { 44.0 } else { 20.0 };
        out[0] -= x_pad;
        out[1] -= 10.0;
        out[2] += 16.0;
        out[3] += y_pad;
        out
    }

    pub(crate) fn clear_rendered_flags(&mut self) {
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                pane.get_data_mut().rendered_this_frame = false;
            }
        }
    }

    /// Collect and return the first pending view change from any scope panel.
    ///
    /// Each `ScopePanel` may store a `pending_view_change` when the user zooms,
    /// pans, uses the time-window slider, or double-clicks to fit.  This method
    /// drains all panels and returns the first change found (if any).
    pub fn collect_view_changes(&mut self) -> Option<crate::events::ViewChangeMeta> {
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                if let Some(vc) = pane.take_view_change() {
                    self.axis_interaction_freeze_until =
                        Some(std::time::Instant::now() + std::time::Duration::from_millis(150));
                    return Some(vc);
                }
            }
        }
        None
    }

    /// Collect and return the first pending pause request from any scope panel.
    ///
    /// Each `ScopePanel` stores a `pending_pause` when a click pauses the scope
    /// while a measurement or marker is active.  This method drains all panels
    /// and returns the first request found (if any).
    pub fn collect_pause_change(&mut self) -> Option<bool> {
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                if let Some(paused) = pane.take_pause_change() {
                    return Some(paused);
                }
            }
        }
        None
    }

    /// Returns true if any scope panel had a user-initiated setting change
    /// or if the scope structure changed (add/remove). Resets the flags.
    pub fn take_settings_changed(&mut self) -> bool {
        let mut changed = self.structure_changed;
        self.structure_changed = false;
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                if pane.settings_changed {
                    changed = true;
                    pane.settings_changed = false;
                }
            }
        }
        changed
    }

    pub(crate) fn take_scope_screenshot_request(&mut self) -> Option<ScreenshotRequest> {
        for tile in self.tree.tiles.tiles_mut() {
            if let Tile::Pane(pane) = tile {
                if pane.take_screenshot_request() {
                    return Some(ScreenshotRequest {
                        target: ScreenshotTarget::CurrentScope(pane.id()),
                        path: None,
                    });
                }
            }
        }
        None
    }

    pub(crate) fn screenshot_targets(
        &self,
        target: &ScreenshotTarget,
    ) -> Vec<ScreenshotCropTarget> {
        let mut targets = Vec::new();
        for tile in self.tree.tiles.tiles() {
            let Tile::Pane(pane) = tile else {
                continue;
            };
            let data = pane.get_data();
            if !data.rendered_this_frame {
                continue;
            }
            let Some(rect) = data.last_plot_screen_rect else {
                continue;
            };
            let include = match target {
                ScreenshotTarget::CurrentScope(scope_id) => data.id == *scope_id,
                ScreenshotTarget::VisibleScopes => true,
                ScreenshotTarget::CenterPanel => false,
                ScreenshotTarget::ScopeRect { .. } => false,
            };
            if include {
                targets.push(ScreenshotCropTarget {
                    scope_id: data.id,
                    scope_name: data.name.clone(),
                    rect: Self::expand_scope_screenshot_rect(data, rect),
                });
            }
        }
        targets.sort_by_key(|target| target.scope_id);
        targets
    }
}

struct NoopBehavior;

impl Behavior<ScopePanel> for NoopBehavior {
    fn pane_ui(&mut self, _ui: &mut Ui, _tile_id: TileId, _pane: &mut ScopePanel) -> UiResponse {
        UiResponse::None
    }

    fn tab_title_for_pane(&mut self, _pane: &ScopePanel) -> WidgetText {
        WidgetText::from("Scope")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::{ScopeLayoutDirectionSerde, ScopeLayoutNodeSerde};

    fn noop_overlays(
        _: &mut dyn crate::panels::plot_backend::PlotBackend,
        _: &ScopeData,
        _: &TracesCollection,
        _: &mut Vec<crate::panels::scope_legend::LegendEntryData>,
    ) {
    }

    #[allow(clippy::type_complexity)]
    fn test_behavior(
        traces: &mut TracesCollection,
    ) -> ScopeBehavior<
        '_,
        fn(
            &mut dyn crate::panels::plot_backend::PlotBackend,
            &ScopeData,
            &TracesCollection,
            &mut Vec<crate::panels::scope_legend::LegendEntryData>,
        ),
    > {
        ScopeBehavior {
            draw_overlays: noop_overlays,
            traces,
            controls_toggle: None,
        }
    }

    fn two_scope_panel_with_layout(layout: ScopeLayoutNodeSerde) -> LiveplotPanel {
        let mut panel = LiveplotPanel::new_with_id("test_tree", 0);
        panel.add_scope();
        let states = panel.scope_states();
        panel.restore_scopes(states, Some(2), Some(&layout));
        panel
    }

    #[test]
    fn stacked_scopes_keep_title_bars() {
        let layout = ScopeLayoutNodeSerde::Linear {
            direction: ScopeLayoutDirectionSerde::Vertical,
            children: vec![
                ScopeLayoutNodeSerde::Pane { scope_id: 0 },
                ScopeLayoutNodeSerde::Pane { scope_id: 1 },
            ],
        };
        let mut panel = two_scope_panel_with_layout(layout);

        let mut traces = TracesCollection::default();
        let behavior = test_behavior(&mut traces);
        panel.tree.simplify(&behavior.simplification_options());

        let root = panel.tree.root.expect("tree should have a root");
        let Some(Tile::Container(Container::Linear(linear))) = panel.tree.tiles.get(root) else {
            panic!("expected a Linear root container");
        };
        assert_eq!(linear.children.len(), 2);
        for child in &linear.children {
            let Some(Tile::Container(Container::Tabs(tabs))) = panel.tree.tiles.get(*child) else {
                panic!("stacked scope pane must be wrapped in a Tabs container");
            };
            assert_eq!(tabs.children.len(), 1);
        }
    }

    #[test]
    fn tabbed_scopes_stay_tabbed() {
        let layout = ScopeLayoutNodeSerde::Tabs {
            active_scope_id: Some(0),
            children: vec![
                ScopeLayoutNodeSerde::Pane { scope_id: 0 },
                ScopeLayoutNodeSerde::Pane { scope_id: 1 },
            ],
        };
        let mut panel = two_scope_panel_with_layout(layout);

        let mut traces = TracesCollection::default();
        let behavior = test_behavior(&mut traces);
        panel.tree.simplify(&behavior.simplification_options());

        let root = panel.tree.root.expect("tree should have a root");
        let Some(Tile::Container(Container::Tabs(tabs))) = panel.tree.tiles.get(root) else {
            panic!("expected a Tabs root container");
        };
        assert_eq!(tabs.children.len(), 2);
        for child in &tabs.children {
            assert!(matches!(panel.tree.tiles.get(*child), Some(Tile::Pane(_))));
        }
    }
}
