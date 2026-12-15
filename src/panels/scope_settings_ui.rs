use crate::data::data::LivePlotRequests;
use crate::data::scene3d::{Axis3DSource, Color3DSource, XyzSeriesBinding};
use crate::data::scope::{AxisType, LegendPosition, ScopeData, ScopeType, TimeFormat, ValueFormat};
use crate::data::trace_look::TraceLook;
use crate::data::traces::TraceRef;
use crate::data::traces::TracesCollection;
use crate::data::vector::VectorShape;
use crate::icons::{
    ICON_DELETE, ICON_DRAG_INDICATOR, ICON_EDIT, ICON_EXPAND_LESS, ICON_EXPAND_MORE, ICON_PALETTE,
};
use eframe::egui;
use egui::{Color32, Id, Ui};
use egui_table::{HeaderRow as EgHeaderRow, Table, TableDelegate};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// One draggable unit: either a single trace (time scope / traces table) or a
/// complete XY pair (XY scope).  Pairs move as a unit so X/Y association and
/// the pair look are preserved across scopes.
#[derive(Clone, Debug)]
pub enum DragItem {
    Trace(TraceRef),
    /// A declared vector/matrix group dragged as one semantic unit. Time and
    /// XY targets flatten it to element traces; XYZ targets keep the base name
    /// so shape-aware line/surface detection remains possible.
    TraceGroup {
        base: TraceRef,
        shape: VectorShape,
        elements: Vec<TraceRef>,
    },
    XyPair {
        x: Option<TraceRef>,
        y: Option<TraceRef>,
        look: TraceLook,
        color: Color3DSource,
    },
}

impl DragItem {
    /// Member traces of this item (x then y for pairs; empty for empty pairs).
    pub fn trace_refs(&self) -> Vec<TraceRef> {
        match self {
            DragItem::Trace(t) => vec![t.clone()],
            DragItem::TraceGroup { elements, .. } => elements.clone(),
            DragItem::XyPair { x, y, .. } => x.iter().chain(y.iter()).cloned().collect(),
        }
    }

    pub fn label(&self) -> String {
        match self {
            DragItem::Trace(t) => t.0.clone(),
            DragItem::TraceGroup { base, shape, .. } => format!("{} ({})", base, shape.label()),
            DragItem::XyPair { x, y, .. } => match (x, y) {
                (Some(x), Some(y)) => format!("{} vs {}", y.0, x.0),
                (Some(x), None) => format!("(empty) vs {}", x.0),
                (None, Some(y)) => format!("{} vs (empty)", y.0),
                (None, None) => "(empty pair)".to_string(),
            },
        }
    }
}

/// Drag payload carrying one or more items (from a multi-selection).
#[derive(Clone, Debug)]
pub struct DragPayload {
    pub items: Vec<DragItem>,
    /// Scope the drag originated from, if dragged out of a scope list.
    /// `None` for drags from the main traces table (copy semantics).
    pub origin_scope_id: Option<usize>,
}

impl DragPayload {
    pub fn single(trace: TraceRef, origin_scope_id: Option<usize>) -> Self {
        Self {
            items: vec![DragItem::Trace(trace)],
            origin_scope_id,
        }
    }

    /// All member traces of the payload (pairs contribute x and y).
    pub fn trace_refs(&self) -> Vec<TraceRef> {
        self.items
            .iter()
            .flat_map(|item| item.trace_refs())
            .collect()
    }

    /// Trace names that must be cleared in the source scope for move
    /// semantics. Unlike [`Self::trace_refs`], this includes vector/matrix
    /// group bases because XYZ rows bind the semantic group name rather than
    /// all expanded element traces.
    pub fn source_removal_trace_refs(&self) -> Vec<TraceRef> {
        let mut out = Vec::new();
        for item in &self.items {
            match item {
                DragItem::TraceGroup { base, elements, .. } => {
                    out.push(base.clone());
                    out.extend(elements.iter().cloned());
                }
                _ => out.extend(item.trace_refs()),
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Short label for the drag preview (`name` or `name +N`).
    pub fn preview_label(&self) -> String {
        let first = self
            .items
            .first()
            .map(|i| i.label())
            .unwrap_or_else(|| "?".to_string());
        if self.items.len() > 1 {
            format!("{} +{} more", first, self.items.len() - 1)
        } else {
            first
        }
    }
}

/// Identifies which list a selection/anchor belongs to — Ctrl/Shift range
/// selection only applies within one list.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TraceListKey {
    /// The main traces table.
    Table,
    /// A time scope's flat trace list (scope id).
    ScopeTraces(usize),
    /// An XY scope's pair list (scope id); both X and Y cells share it.
    ScopePairs(usize),
}

/// Multi-selection state shared between the traces table and all scope
/// assignment lists (owned by `TracesPanel`).
#[derive(Default)]
pub struct TraceSelection {
    /// Selected trace names.  An XY pair counts as selected when either
    /// member is in this set.
    pub traces: HashSet<TraceRef>,
    /// Shift-click anchor: the last non-shift-clicked item and its list.
    pub anchor: Option<(TraceListKey, TraceRef)>,
}

impl TraceSelection {
    pub fn clear(&mut self) {
        self.traces.clear();
        self.anchor = None;
    }

    pub fn contains(&self, t: &TraceRef) -> bool {
        self.traces.contains(t)
    }

    /// Plain click: select only this item and set the anchor.
    pub fn select_only(&mut self, key: TraceListKey, t: TraceRef) {
        self.traces.clear();
        self.traces.insert(t.clone());
        self.anchor = Some((key, t));
    }

    /// Plain click: collapse the selection to just `t`.  Clicking the sole
    /// selected item again releases the selection entirely.
    pub fn click(&mut self, key: TraceListKey, t: TraceRef) {
        let sole = self.traces.len() == 1 && self.traces.contains(&t);
        self.traces.clear();
        if !sole {
            self.traces.insert(t.clone());
        }
        self.anchor = Some((key, t));
    }

    /// Ctrl-click: toggle membership and set the anchor.
    pub fn toggle(&mut self, key: TraceListKey, t: TraceRef) {
        if !self.traces.remove(&t) {
            self.traces.insert(t.clone());
        }
        self.anchor = Some((key, t));
    }

    /// Shift-click: select the contiguous range between the anchor and the
    /// clicked item in `ordered` (the list's current order).  Falls back to a
    /// plain select when the anchor is missing or belongs to another list.
    /// `extend` (Ctrl+Shift) adds the range to the selection instead of
    /// replacing it.
    pub fn select_range(
        &mut self,
        key: TraceListKey,
        clicked: &TraceRef,
        ordered: &[TraceRef],
        extend: bool,
    ) {
        let anchor_t = match &self.anchor {
            Some((k, t)) if *k == key => t.clone(),
            _ => {
                self.select_only(key, clicked.clone());
                return;
            }
        };
        let a = ordered.iter().position(|t| t == &anchor_t);
        let b = ordered.iter().position(|t| t == clicked);
        let (Some(a), Some(b)) = (a, b) else {
            self.select_only(key, clicked.clone());
            return;
        };
        let (lo, hi) = (a.min(b), a.max(b));
        if !extend {
            self.traces.clear();
        }
        for t in &ordered[lo..=hi] {
            self.traces.insert(t.clone());
        }
    }

    /// Drop selected names that are no longer present in `valid`.
    pub fn retain(&mut self, valid: &HashSet<TraceRef>) {
        self.traces.retain(|t| valid.contains(t));
    }
}

#[derive(Default)]
pub struct ScopeSettingsResponse {
    pub type_changed: bool,
    pub scope_changed: bool,
    /// Traces that were dragged in from another scope and must be removed
    /// there: (source scope id, moved trace refs).
    pub moved_from_scope: Option<(usize, Vec<TraceRef>)>,
    pub recolor_requested: bool,
    pub sort_requested: bool,
    pub sort_ascending: bool,
}

struct TraceListArgs<'a, S: Hash + std::fmt::Debug> {
    id_salt: S,
    title: &'a str,
    global_dragging: &'a mut Option<DragPayload>,
    origin_scope_id: Option<usize>,
    traces_collection: &'a mut TracesCollection,
    traces: &'a mut Vec<Option<TraceRef>>,
    time_colors: Option<&'a mut HashMap<TraceRef, Color3DSource>>,
    empty_label: &'a str,
    preserve_slots: bool,
    open_look_editor: Option<&'a mut usize>,
    selection: &'a mut TraceSelection,
    list_key: TraceListKey,
}

/// Which cell of an XY pair row a drop landed on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PairCell {
    X,
    Y,
}

/// Which cell of an XYZ series row a drop landed on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum XyzCell {
    X,
    Y,
    Z,
    Color,
}

impl XyzCell {
    fn next(self, fixed_time_x: bool) -> (Self, bool) {
        match self {
            Self::X => (Self::Y, false),
            Self::Y => (Self::Z, false),
            Self::Z => (Self::Color, false),
            Self::Color if fixed_time_x => (Self::Y, true),
            Self::Color => (Self::X, true),
        }
    }
}

/// Bundled arguments for [`ScopeSettingsUiPanel::render_scope_assignment`].
pub struct ScopeAssignmentArgs<'a> {
    pub scope: &'a mut ScopeData,
    pub can_remove_scope: bool,
    pub pending: &'a mut LivePlotRequests,
    pub global_dragging: &'a mut Option<DragPayload>,
    pub traces_collection: &'a mut TracesCollection,
    pub look_editor_out: &'a mut Option<TraceRef>,
    pub xy_pair_look_editor_out: &'a mut Option<(usize, usize)>,
    pub selection: &'a mut TraceSelection,
}

#[derive(Default)]
pub struct ScopeSettingsUiPanel {
    renaming_scope_id: Option<usize>,
    rename_buffer: String,
    rename_focus_scope: Option<usize>,
    sort_ascending: bool,
    /// Last width recorded while each scope rendered in time mode.  The XY
    /// pair list pins itself to `min(this, available_width)` so its content
    /// can't widen the panel in a feedback loop (row overflow → wider
    /// `available_width` → wider cells → repeat).
    last_time_scope_width: HashMap<usize, f32>,
    /// Scope ids collapsed to a slim header row in the traces sidebar.
    /// Dropping traces onto a collapsed scope appends them to its end.
    pub collapsed_scopes: HashSet<usize>,
}

fn trace_tooltip(traces_collection: &TracesCollection, trace: &TraceRef) -> String {
    let info = traces_collection
        .get_trace(trace)
        .map(|tr| tr.info.as_str())
        .unwrap_or("");
    let mut tooltip = if info.trim().is_empty() {
        trace.0.clone()
    } else {
        format!("{}\n{}", trace.0, info)
    };
    if traces_collection.get_trace(trace).is_none()
        && traces_collection.vectors.group(trace).is_none()
    {
        if !tooltip.is_empty() {
            tooltip.push('\n');
        }
        tooltip.push_str("Waiting for this trace");
    }
    tooltip
}

fn trace_text_color(ui: &Ui, traces_collection: &TracesCollection, trace: &TraceRef) -> Color32 {
    if traces_collection.get_trace(trace).is_some()
        || traces_collection.vectors.group(trace).is_some()
    {
        ui.visuals().text_color()
    } else {
        ui.visuals().warn_fg_color
    }
}

impl ScopeSettingsUiPanel {
    fn axis3d_to_text(axis: &Axis3DSource) -> String {
        match axis {
            Axis3DSource::None => String::new(),
            Axis3DSource::Trace(t) => t.0.clone(),
            Axis3DSource::Time => "t".to_string(),
            Axis3DSource::Index => "index".to_string(),
            Axis3DSource::Constant(v) => format!("{v}"),
        }
    }

    fn color3d_to_text(color: &Color3DSource) -> String {
        match color {
            Color3DSource::Fixed => "fixed".to_string(),
            Color3DSource::Z => "z".to_string(),
            Color3DSource::Time => "t".to_string(),
            Color3DSource::Trace(t) => t.0.clone(),
            Color3DSource::Constant(v) => format!("{v}"),
            Color3DSource::Expression(expr) => format!("expr:{expr}"),
        }
    }

    fn xyz_axis_context_menu(ui: &mut Ui, axis: &mut Axis3DSource, changed: &mut bool) {
        if ui.button("Empty / drop target").clicked() {
            *axis = Axis3DSource::None;
            *changed = true;
            ui.close();
        }
        if ui.button("Use time").clicked() {
            *axis = Axis3DSource::Time;
            *changed = true;
            ui.close();
        }
        if ui.button("Use sample index").clicked() {
            *axis = Axis3DSource::Index;
            *changed = true;
            ui.close();
        }
        ui.horizontal(|ui| {
            ui.label("Constant");
            let mut value = match axis {
                Axis3DSource::Constant(v) => *v,
                _ => 0.0,
            };
            if ui
                .add(egui::DragValue::new(&mut value).speed(0.05))
                .changed()
            {
                *axis = Axis3DSource::Constant(value);
                *changed = true;
            }
            if !matches!(axis, Axis3DSource::Constant(_))
                && ui
                    .small_button("set")
                    .on_hover_text("Use this constant axis value")
                    .clicked()
            {
                *axis = Axis3DSource::Constant(value);
                *changed = true;
                ui.close();
            }
        });
    }

    /// Context menu for the optional scalar color channel.
    fn xyz_color_context_menu(ui: &mut Ui, color: &mut Color3DSource, changed: &mut bool) {
        if ui.button("Fixed series color").clicked() {
            *color = Color3DSource::Fixed;
            *changed = true;
            ui.close();
        }
        if ui.button("Use Z coordinate").clicked() {
            *color = Color3DSource::Z;
            *changed = true;
            ui.close();
        }
        if ui.button("Use time").clicked() {
            *color = Color3DSource::Time;
            *changed = true;
            ui.close();
        }
        ui.horizontal(|ui| {
            ui.label("Constant");
            let mut value = match color {
                Color3DSource::Constant(v) => *v,
                _ => 0.0,
            };
            if ui
                .add(egui::DragValue::new(&mut value).speed(0.05))
                .changed()
            {
                *color = Color3DSource::Constant(value);
                *changed = true;
            }
            if !matches!(color, Color3DSource::Constant(_))
                && ui
                    .small_button("set")
                    .on_hover_text("Use this constant color value")
                    .clicked()
            {
                *color = Color3DSource::Constant(value);
                *changed = true;
                ui.close();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Expression");
            let mut expr = match color {
                Color3DSource::Expression(expr) => expr.clone(),
                _ => String::new(),
            };
            if ui
                .add(
                    egui::TextEdit::singleline(&mut expr)
                        .desired_width(150.0)
                        .hint_text("x, y, z, t, {trace}, …"),
                )
                .changed()
            {
                let trimmed = expr.trim();
                *color = if trimmed.is_empty() {
                    Color3DSource::Fixed
                } else {
                    Color3DSource::Expression(trimmed.to_string())
                };
                *changed = true;
            }
        });
    }

    fn xyz_binding_is_empty(series: &XyzSeriesBinding) -> bool {
        matches!(series.x, Axis3DSource::None | Axis3DSource::Time)
            && matches!(series.y, Axis3DSource::None)
            && matches!(series.z, Axis3DSource::None)
            && matches!(series.color, Color3DSource::Fixed)
    }

    /// Apply a payload dropped onto an XYZ series cell or the list end.
    ///
    /// Lone traces fill cells cyclically from the drop cell in the order
    /// X → Y → Z → color, then continue on the next row. This mirrors the
    /// alternating X/Y behavior of XY scopes while making the fourth color
    /// channel optional: rows without a color trace keep their fixed look
    /// color.
    fn apply_xyz_drop(
        series_list: &mut Vec<XyzSeriesBinding>,
        idx: usize,
        cell: XyzCell,
        payload: &DragPayload,
        traces_collection: &TracesCollection,
        fixed_time_x: bool,
    ) {
        let mut moved = payload.trace_refs();
        for item in &payload.items {
            if let DragItem::TraceGroup { base, .. } = item {
                moved.push(base.clone());
            }
        }
        if moved.is_empty() {
            return;
        }

        // Move semantics apply within one role, not across geometry and color.
        // A trace may legitimately provide geometry in X/Y/Z and scalar color at
        // the same time; dropping it into the color cell must therefore not make
        // the geometric trace disappear (and vice versa).
        for series in series_list.iter_mut() {
            if cell != XyzCell::Color {
                for axis in [&mut series.x, &mut series.y, &mut series.z] {
                    if matches!(axis, Axis3DSource::Trace(t) if moved.contains(t)) {
                        *axis = Axis3DSource::None;
                    }
                }
            }
            if cell == XyzCell::Color
                && matches!(&series.color, Color3DSource::Trace(t) if moved.contains(t))
            {
                series.color = Color3DSource::Fixed;
            }
        }

        let mut row = idx;
        let mut cell = if fixed_time_x && cell == XyzCell::X {
            XyzCell::Y
        } else {
            cell
        };
        let place_one = |series_list: &mut Vec<XyzSeriesBinding>,
                         trace: &TraceRef,
                         row: usize,
                         cell: XyzCell| {
            while series_list.len() <= row {
                let mut new_series = XyzSeriesBinding {
                    look: TraceLook::new(series_list.len()),
                    ..Default::default()
                };
                if fixed_time_x {
                    new_series.x = Axis3DSource::Time;
                }
                series_list.push(new_series);
            }
            let series = &mut series_list[row];
            if Self::xyz_binding_is_empty(series) {
                series.look = Self::look_of(traces_collection, trace);
            }
            let own_axis = match (cell, fixed_time_x) {
                (XyzCell::X, true) => Some(crate::data::axis1d::GlobalAxis::T),
                (XyzCell::Y, true) => Some(crate::data::axis1d::GlobalAxis::X),
                (XyzCell::Z, true) => Some(crate::data::axis1d::GlobalAxis::Y),
                (XyzCell::X, false) => Some(crate::data::axis1d::GlobalAxis::X),
                (XyzCell::Y, false) => Some(crate::data::axis1d::GlobalAxis::Y),
                (XyzCell::Z, false) => Some(crate::data::axis1d::GlobalAxis::Z),
                (XyzCell::Color, _) => None,
            };
            let is_own_axis = own_axis.is_some_and(|axis| {
                traces_collection
                    .global_axis_names
                    .get(&axis)
                    .is_some_and(|axis_name| axis_name == trace)
            });
            match cell {
                XyzCell::X => {
                    series.x = if is_own_axis {
                        Axis3DSource::None
                    } else {
                        Axis3DSource::Trace(trace.clone())
                    };
                }
                XyzCell::Y => {
                    series.y = if is_own_axis {
                        Axis3DSource::None
                    } else {
                        Axis3DSource::Trace(trace.clone())
                    };
                }
                XyzCell::Z => {
                    series.z = if is_own_axis {
                        Axis3DSource::None
                    } else {
                        Axis3DSource::Trace(trace.clone())
                    };
                }
                XyzCell::Color => series.color = Color3DSource::Trace(trace.clone()),
            }
        };

        for item in payload.items.iter() {
            let mut members: Vec<TraceRef> = match item {
                DragItem::Trace(t) => vec![t.clone()],
                DragItem::TraceGroup { base, .. } => vec![base.clone()],
                DragItem::XyPair { x, y, .. } => {
                    [x.clone(), y.clone()].into_iter().flatten().collect()
                }
            };
            for trace in members.drain(..) {
                place_one(series_list, &trace, row, cell);
                let (next, next_row) = cell.next(fixed_time_x);
                cell = next;
                if next_row {
                    row += 1;
                }
            }
        }
    }

    /// Render one spatial-axis cell of the XYZ trace grid. Trace cells are
    /// draggable, empty cells are drop targets, and right-clicking any cell
    /// chooses a non-trace source such as time, index, or a constant.
    #[allow(clippy::too_many_arguments)]
    fn render_xyz_axis_cell(
        ui: &mut Ui,
        id_salt: impl Hash + std::fmt::Debug,
        scope_id: usize,
        axis: &mut Axis3DSource,
        width: f32,
        global_dragging: &mut Option<DragPayload>,
        drag_active: bool,
        traces_collection: &TracesCollection,
        changed: &mut bool,
        locked_time: bool,
        column_axis: crate::data::axis1d::GlobalAxis,
    ) -> Option<DragPayload> {
        let mut dropped = None;
        let mut clear = false;
        ui.allocate_ui(egui::vec2(width, 20.0), |ui| {
            ui.set_width(width);
            if locked_time {
                ui.centered_and_justified(|ui| {
                    ui.label("time")
                        .on_hover_text("XY-time scopes use one fixed time axis for every row");
                });
                return;
            }
            match axis.clone() {
                Axis3DSource::Trace(trace) => {
                    let trace_name = trace.0.clone();
                    ui.horizontal(|ui| {
                        let resp = ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(trace_name.clone())
                                        .color(trace_text_color(ui, traces_collection, &trace)),
                                )
                                .truncate()
                                .show_tooltip_when_elided(true)
                                .sense(egui::Sense::click_and_drag()),
                            )
                            .on_hover_text(format!(
                                "{}
Right-click for time/index/constant sources",
                                trace_tooltip(traces_collection, &trace)
                            ));
                        resp.context_menu(|ui| {
                            Self::xyz_axis_context_menu(ui, axis, changed);
                        });
                        if resp.drag_started() || resp.dragged() {
                            *global_dragging = Some(DragPayload::single(
                                TraceRef::new(trace_name.clone()),
                                Some(scope_id),
                            ));
                            ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Grabbing);
                            ui.ctx().request_repaint();
                        }
                        if ui
                            .small_button(ICON_DELETE.codepoint)
                            .on_hover_text("Clear this axis cell")
                            .clicked()
                        {
                            clear = true;
                        }
                    });
                }
                Axis3DSource::None => {
                    let _id = Id::unique(("xyz_empty_axis", id_salt));
                    let h = if drag_active { 18.0 } else { 14.0 };
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), h),
                        egui::Sense::click(),
                    );
                    resp.context_menu(|ui| {
                        Self::xyz_axis_context_menu(ui, axis, changed);
                    });
                    let visuals = ui.visuals();
                    let stroke = visuals.widgets.inactive.bg_stroke;
                    ui.painter().rect_stroke(
                        rect.shrink(1.0),
                        egui::CornerRadius::same(2),
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                    let axis_label = match column_axis {
                        crate::data::axis1d::GlobalAxis::X => "x",
                        crate::data::axis1d::GlobalAxis::Y => "y",
                        crate::data::axis1d::GlobalAxis::Z => "z",
                        crate::data::axis1d::GlobalAxis::T => "t",
                    };
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        axis_label,
                        egui::FontId::proportional(11.0),
                        visuals.text_color(),
                    );
                    if let Some(pointer) = ui.ctx().pointer_latest_pos() {
                        if drag_active && rect.contains(pointer) {
                            ui.painter().rect_filled(
                                rect.shrink2(egui::Vec2::splat(1.0)),
                                egui::CornerRadius::same(2),
                                visuals.selection.bg_fill,
                            );
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "Drop trace",
                                egui::FontId::proportional(12.0),
                                visuals.strong_text_color(),
                            );
                            ui.ctx().request_repaint();
                            if let Some(payload) = global_dragging.as_ref() {
                                if ui.input(|i| i.pointer.any_released()) {
                                    dropped = Some(payload.clone());
                                    *global_dragging = None;
                                }
                            }
                        }
                    }
                }
                special => {
                    ui.horizontal(|ui| {
                        let resp = ui
                            .label(Self::axis3d_to_text(&special))
                            .on_hover_text("Right-click to change the axis source");
                        resp.context_menu(|ui| {
                            Self::xyz_axis_context_menu(ui, axis, changed);
                        });
                        if ui
                            .small_button(ICON_DELETE.codepoint)
                            .on_hover_text("Clear special axis source")
                            .clicked()
                        {
                            clear = true;
                        }
                    });
                }
            }
        });
        if clear {
            *axis = Axis3DSource::None;
            *changed = true;
        }
        dropped
    }

    /// Render the optional color cell of the XYZ trace grid. `Fixed` is the
    /// empty state and means the series uses its fixed [`TraceLook`] color.
    /// Right-click chooses Z/time/constant scalar coloring without reopening
    /// the removed per-row advanced editors.
    #[allow(clippy::too_many_arguments)]
    fn render_xyz_color_cell(
        ui: &mut Ui,
        id_salt: impl Hash + std::fmt::Debug,
        _scope_id: usize,
        color: &mut Color3DSource,
        width: f32,
        global_dragging: &mut Option<DragPayload>,
        drag_active: bool,
        traces_collection: &TracesCollection,
        changed: &mut bool,
    ) -> Option<DragPayload> {
        let mut dropped = None;
        let mut clear = false;
        let allocated = ui.allocate_ui(egui::vec2(width, 20.0), |ui| {
            ui.set_width(width);
            match color.clone() {
                Color3DSource::Trace(trace) => {
                    let trace_name = trace.0.clone();
                    ui.horizontal(|ui| {
                        let combo_width = (ui.available_width() - 24.0).max(36.0);
                        egui::ComboBox::from_id_salt(("xyz_color_mode", &id_salt))
                            .selected_text(trace_name.clone())
                            .width(combo_width)
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(false, "Fixed series color").clicked() {
                                    *color = Color3DSource::Fixed;
                                    *changed = true;
                                }
                                if ui.selectable_label(false, "Value / Z coordinate").clicked() {
                                    *color = Color3DSource::Z;
                                    *changed = true;
                                }
                                if ui.selectable_label(false, "Time").clicked() {
                                    *color = Color3DSource::Time;
                                    *changed = true;
                                }
                                if ui.selectable_label(false, "Constant 0").clicked() {
                                    *color = Color3DSource::Constant(0.0);
                                    *changed = true;
                                }
                                ui.small("Drop another trace onto this cell to replace the scalar color trace");
                            })
                            .response
                            .on_hover_text(trace_tooltip(traces_collection, &trace));
                        if ui
                            .small_button(ICON_DELETE.codepoint)
                            .on_hover_text("Use fixed series color")
                            .clicked()
                        {
                            clear = true;
                        }
                    });
                }
                Color3DSource::Fixed => {
                    let resp = egui::ComboBox::from_id_salt(("xyz_color_mode", &id_salt))
                        .selected_text("fixed")
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            ui.small("Scalar color mode");
                            if ui.selectable_label(true, "Fixed series color").clicked() {
                                *color = Color3DSource::Fixed;
                                *changed = true;
                            }
                            if ui.selectable_label(false, "Value / Z coordinate").clicked() {
                                *color = Color3DSource::Z;
                                *changed = true;
                            }
                            if ui.selectable_label(false, "Time").clicked() {
                                *color = Color3DSource::Time;
                                *changed = true;
                            }
                            if ui.selectable_label(false, "Constant 0").clicked() {
                                *color = Color3DSource::Constant(0.0);
                                *changed = true;
                            }
                            ui.small("Drop a trace onto this cell for scalar trace coloring");
                        })
                        .response
                        .on_hover_text(
                            "Fixed series color. Choose a scalar color mode or drop a trace here.",
                        );
                    resp.context_menu(|ui| {
                        Self::xyz_color_context_menu(ui, color, changed);
                    });
                }
                special => {
                    ui.horizontal(|ui| {
                        let combo_width = (ui.available_width() - 24.0).max(36.0);
                        egui::ComboBox::from_id_salt(("xyz_color_mode", &id_salt))
                            .selected_text(Self::color3d_to_text(&special))
                            .width(combo_width)
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(false, "Fixed series color").clicked() {
                                    *color = Color3DSource::Fixed;
                                    *changed = true;
                                }
                                if ui.selectable_label(matches!(special, Color3DSource::Z), "Value / Z coordinate").clicked() {
                                    *color = Color3DSource::Z;
                                    *changed = true;
                                }
                                if ui.selectable_label(matches!(special, Color3DSource::Time), "Time").clicked() {
                                    *color = Color3DSource::Time;
                                    *changed = true;
                                }
                                if ui.selectable_label(matches!(special, Color3DSource::Constant(_)), "Constant 0").clicked() {
                                    *color = Color3DSource::Constant(0.0);
                                    *changed = true;
                                }
                                ui.small("Drop a trace onto this cell for scalar trace coloring");
                            });
                        if ui
                            .small_button(ICON_DELETE.codepoint)
                            .on_hover_text("Use fixed series color")
                            .clicked()
                        {
                            clear = true;
                        }
                    });
                }
            }
        });

        // The whole color cell is a drop target in every mode, including when
        // a trace/mode combobox already occupies it. This both assigns the
        // initial scalar trace and replaces an existing scalar trace.
        let rect = allocated.response.rect;
        if let Some(pointer) = ui.ctx().pointer_latest_pos() {
            if drag_active && rect.contains(pointer) {
                ui.painter().rect_filled(
                    rect.shrink2(egui::Vec2::splat(1.0)),
                    egui::CornerRadius::same(2),
                    ui.visuals().selection.bg_fill,
                );
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Drop color trace",
                    egui::FontId::proportional(11.0),
                    ui.visuals().strong_text_color(),
                );
                ui.ctx().request_repaint();
                if let Some(payload) = global_dragging.as_ref() {
                    if ui.input(|i| i.pointer.any_released()) {
                        dropped = Some(payload.clone());
                        *global_dragging = None;
                    }
                }
            }
        }

        if clear {
            *color = Color3DSource::Fixed;
            *changed = true;
        }
        dropped
    }

    /// Render the XYZ assignment rows as a real `egui_table`.
    ///
    /// The table owns column sizing/alignment, row drag reordering, fixed
    /// color, geometry mode, assignment cells, and drop-in behavior. Rows are
    /// created through the end drop zone and disappear when all assignment
    /// cells are cleared, matching the time/XY assignment tables.
    fn render_xyz_scope_editor(
        ui: &mut Ui,
        scope: &mut ScopeData,
        traces_collection: &TracesCollection,
        global_dragging: &mut Option<DragPayload>,
        scope_changed: &mut bool,
    ) -> Option<(usize, DragPayload)> {
        ui.label(
            egui::RichText::new("XYZ series")
                .strong()
                .color(ui.visuals().text_color()),
        );

        let scope_id = scope.id;
        let mut reorder_request: Option<(usize, bool, usize)> = None;
        let mut pending_drop: Option<(usize, XyzCell, DragPayload)> = None;

        struct XyzTableDelegate<'a> {
            scope_id: usize,
            xy_time_scope: bool,
            series: &'a mut Vec<XyzSeriesBinding>,
            traces: &'a TracesCollection,
            global_dragging: &'a mut Option<DragPayload>,
            pending_drop: &'a mut Option<(usize, XyzCell, DragPayload)>,
            reorder_request: &'a mut Option<(usize, bool, usize)>,
            changed: &'a mut bool,
        }

        impl XyzTableDelegate<'_> {
            fn drag_key(&self) -> egui::Id {
                egui::Id::unique(("xyz_row_drag", self.scope_id))
            }

            fn begin_row_drag(&self, ui: &egui::Ui, row: usize) {
                ui.ctx()
                    .data_mut(|d| d.insert_persisted(self.drag_key(), row));
                ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Grabbing);
                ui.ctx().request_repaint();
            }

            fn maybe_reorder(&mut self, ui: &egui::Ui, row: usize) {
                if self.reorder_request.is_some() {
                    return;
                }
                let key = self.drag_key();
                let source = ui
                    .ctx()
                    .data_mut(|d| d.get_persisted::<usize>(key))
                    .unwrap_or(usize::MAX);
                if source == usize::MAX || !ui.input(|i| i.pointer.any_released()) {
                    return;
                }
                let Some(pointer) = ui.ctx().pointer_latest_pos() else {
                    return;
                };
                let rect = ui.max_rect();
                if rect.contains(pointer) {
                    ui.ctx().data_mut(|d| d.insert_persisted(key, usize::MAX));
                    if source != row {
                        let insert_after = pointer.y > rect.center().y;
                        *self.reorder_request = Some((row, insert_after, source));
                    }
                }
            }
        }

        impl TableDelegate for XyzTableDelegate<'_> {
            fn header_cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::HeaderCellInfo) {
                // XY-time scopes hide the locked internal time column. Their
                // two editable spatial columns are user-facing x/y even though
                // they are stored in the Y/Z slots of the shared row model.
                let logical_col = if self.xy_time_scope && cell.col_range.start >= 3 {
                    cell.col_range.start + 1
                } else {
                    cell.col_range.start
                };
                let text = match logical_col {
                    2 => "Mode",
                    3 => "X",
                    4 if self.xy_time_scope => "X",
                    4 => "Y",
                    5 if self.xy_time_scope => "Y",
                    5 => "Z",
                    6 => "Color",
                    _ => "",
                };
                if logical_col >= 3 {
                    ui.centered_and_justified(|ui| {
                        ui.strong(text);
                    });
                } else if !text.is_empty() {
                    ui.add_space(4.0);
                    ui.strong(text);
                }
            }

            fn row_ui(&mut self, ui: &mut egui::Ui, _row_nr: u64) {
                ui.spacing_mut().item_spacing.x = 2.0;
            }

            fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::CellInfo) {
                let row = cell.row_nr as usize;
                if row >= self.series.len() {
                    return;
                }
                self.maybe_reorder(ui, row);
                let drag_active = self.global_dragging.is_some();
                let series = &mut self.series[row];
                let logical_col = if self.xy_time_scope && cell.col_nr >= 3 {
                    cell.col_nr + 1
                } else {
                    cell.col_nr
                };
                match logical_col {
                    0 => {
                        ui.centered_and_justified(|ui| {
                            let resp = ui.add(
                                egui::Label::new(ICON_DRAG_INDICATOR).sense(egui::Sense::drag()),
                            );
                            if resp.drag_started() || resp.dragged() {
                                self.begin_row_drag(ui, row);
                            }
                        });
                    }
                    1 => {
                        ui.centered_and_justified(|ui| {
                            let scalar_active = !matches!(series.color, Color3DSource::Fixed);
                            let response = ui
                                .add_enabled_ui(!scalar_active, |ui| {
                                    ui.color_edit_button_srgba(&mut series.look.color)
                                })
                                .inner
                                .on_hover_text(if scalar_active {
                                    "Fixed color is inactive while scalar coloring is enabled"
                                } else {
                                    "Fixed series color (used when the color cell is empty)"
                                });
                            if response.changed() {
                                *self.changed = true;
                            }
                        });
                    }
                    2 => {
                        use crate::data::scene3d::XyzRowMode;
                        let selected = match series.mode {
                            XyzRowMode::Auto => "Auto",
                            XyzRowMode::Line => "Line",
                            XyzRowMode::Surface => "Surface",
                        };
                        let response =
                            egui::ComboBox::from_id_salt(("xyz_row_mode", self.scope_id, row))
                                .selected_text(selected)
                                .width(ui.available_width().max(44.0))
                                .show_ui(ui, |ui| {
                                    let mut select = |mode, label, tip| {
                                        if ui
                                            .selectable_label(series.mode == mode, label)
                                            .on_hover_text(tip)
                                            .clicked()
                                        {
                                            series.mode = mode;
                                            *self.changed = true;
                                        }
                                    };
                                    select(
                                        XyzRowMode::Auto,
                                        "Auto",
                                        "Infer line or surface from the assigned axes and traces",
                                    );
                                    select(
                                        XyzRowMode::Line,
                                        "Line",
                                        "Force this row to render as a 3D line",
                                    );
                                    select(
                                        XyzRowMode::Surface,
                                        "Surface",
                                        "Force this row to render as a 3D surface",
                                    );
                                });
                        response.response.clone().on_hover_text(
                            "Geometry mode: Auto infers line/surface; Line and Surface override detection",
                        );
                        response.response.context_menu(|ui| {
                            ui.label("Line width");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut series.look.width)
                                        .range(0.5..=12.0)
                                        .speed(0.1),
                                )
                                .changed()
                            {
                                *self.changed = true;
                            }
                            ui.label("Max points");
                            if ui
                                .add(
                                    egui::DragValue::new(&mut series.max_render_points)
                                        .range(32..=100_000),
                                )
                                .changed()
                            {
                                *self.changed = true;
                            }
                        });
                    }
                    3..=5 => {
                        let (cell_kind, salt, axis) = match logical_col {
                            3 => (XyzCell::X, "x", &mut series.x),
                            4 => (XyzCell::Y, "y", &mut series.y),
                            _ => (XyzCell::Z, "z", &mut series.z),
                        };
                        let locked_time = self.xy_time_scope && cell_kind == XyzCell::X;
                        if let Some(payload) = ScopeSettingsUiPanel::render_xyz_axis_cell(
                            ui,
                            ("xyz_cell", self.scope_id, row, salt),
                            self.scope_id,
                            axis,
                            ui.available_width().max(28.0),
                            self.global_dragging,
                            drag_active,
                            self.traces,
                            self.changed,
                            locked_time,
                            match (cell_kind, self.xy_time_scope) {
                                (XyzCell::X, true) => crate::data::axis1d::GlobalAxis::T,
                                (XyzCell::Y, true) => crate::data::axis1d::GlobalAxis::X,
                                (XyzCell::Z, true) => crate::data::axis1d::GlobalAxis::Y,
                                (XyzCell::X, false) => crate::data::axis1d::GlobalAxis::X,
                                (XyzCell::Y, false) => crate::data::axis1d::GlobalAxis::Y,
                                (XyzCell::Z, false) => crate::data::axis1d::GlobalAxis::Z,
                                (XyzCell::Color, _) => crate::data::axis1d::GlobalAxis::T,
                            },
                        ) {
                            *self.pending_drop = Some((row, cell_kind, payload));
                        }
                    }
                    6 => {
                        if let Some(payload) = ScopeSettingsUiPanel::render_xyz_color_cell(
                            ui,
                            ("xyz_cell", self.scope_id, row, "color"),
                            self.scope_id,
                            &mut series.color,
                            ui.available_width().max(32.0),
                            self.global_dragging,
                            drag_active,
                            self.traces,
                            self.changed,
                        ) {
                            *self.pending_drop = Some((row, XyzCell::Color, payload));
                        }
                    }
                    _ => {}
                }
            }

            fn default_row_height(&self) -> f32 {
                22.0
            }
        }

        let row_count = scope.xyz_series.len();
        {
            let mut delegate = XyzTableDelegate {
                scope_id,
                xy_time_scope: scope.scope_type.is_xy_time(),
                series: &mut scope.xyz_series,
                traces: traces_collection,
                global_dragging,
                pending_drop: &mut pending_drop,
                reorder_request: &mut reorder_request,
                changed: scope_changed,
            };
            let mut columns = vec![
                egui_table::Column::new(22.0)
                    .range(egui::Rangef::new(20.0, 26.0))
                    .resizable(false),
                egui_table::Column::new(30.0)
                    .range(egui::Rangef::new(28.0, 42.0))
                    .resizable(false),
                egui_table::Column::new(58.0)
                    .range(egui::Rangef::new(50.0, 76.0))
                    .resizable(false),
                egui_table::Column::new(94.0).range(egui::Rangef::new(58.0, 240.0)),
                egui_table::Column::new(94.0).range(egui::Rangef::new(58.0, 240.0)),
                egui_table::Column::new(94.0).range(egui::Rangef::new(58.0, 240.0)),
                egui_table::Column::new(94.0).range(egui::Rangef::new(58.0, 240.0)),
            ];
            if scope.scope_type.is_xy_time() {
                // Hide the locked internal time-X column. Logical column
                // translation in the delegate maps the remaining editable
                // cells to user-facing x/y/color.
                columns.remove(3);
            }
            let content_h = 24.0 + row_count as f32 * 22.0 + 4.0;
            let table_h = content_h.clamp(48.0, 280.0);
            let width = ui.available_width();
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(width, table_h), egui::Sense::hover());
            let mut table_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Min)),
            );
            table_ui.style_mut().interaction.selectable_labels = false;
            Table::new()
                .id_salt(("xyz_assignment_table", scope_id))
                .auto_size_mode(egui_table::AutoSizeMode::OnParentResize)
                .num_rows(row_count as u64)
                .columns(columns)
                .headers(vec![EgHeaderRow::new(24.0)])
                .show(&mut table_ui, &mut delegate);
        }
        if ui.input(|i| i.pointer.any_released()) {
            ui.ctx().data_mut(|d| {
                d.insert_persisted(egui::Id::unique(("xyz_row_drag", scope_id)), usize::MAX)
            });
        }

        if let Some((target, insert_after, source)) = reorder_request {
            if source < scope.xyz_series.len() {
                let row = scope.xyz_series.remove(source);
                let mut insertion = target + usize::from(insert_after);
                if source < insertion {
                    insertion = insertion.saturating_sub(1);
                }
                scope
                    .xyz_series
                    .insert(insertion.min(scope.xyz_series.len()), row);
                *scope_changed = true;
            }
        }

        if let Some(payload) = Self::render_drop_slot(
            ui,
            ("xyz_series_drop_end", scope_id),
            global_dragging.as_ref(),
            global_dragging.is_some(),
            if scope.scope_type.is_xy_time() {
                "Drop trace(s) — fills x/y/color columns; time is fixed"
            } else {
                "Drop trace(s) — fills X/Y/Z/color columns"
            },
        ) {
            let default_cell = XyzCell::Z;
            pending_drop = Some((scope.xyz_series.len(), default_cell, payload));
            *global_dragging = None;
        }

        let mut dropped_payload = None;
        if let Some((idx, cell, payload)) = pending_drop {
            // Color assignment is a secondary role and uses copy semantics even
            // when the payload originated in another scope. Geometry drops keep
            // the normal cross-scope move semantics.
            if cell != XyzCell::Color {
                dropped_payload = Some((idx, payload.clone()));
            }
            let target_row = idx.min(scope.xyz_series.len());
            Self::apply_xyz_drop(
                &mut scope.xyz_series,
                target_row,
                cell,
                &payload,
                traces_collection,
                scope.scope_type.is_xy_time(),
            );
            *scope_changed = true;
        }

        // Like XY rows, an XYZ row disappears once every assignment cell has
        // been cleared. Rows are created by the end drop zone rather than by
        // a separate Add Row button.
        let before_len = scope.xyz_series.len();
        scope
            .xyz_series
            .retain(|series| !Self::xyz_binding_is_empty(series));
        if scope.xyz_series.len() != before_len {
            *scope_changed = true;
        }

        // Keep the scope membership list synchronized with the XYZ grid. This
        // makes controller state, persistence, hover/recolor logic, and trace
        // removal behave like time/XY scopes even though XYZ rows carry a
        // richer four-column binding.
        let mut order = Vec::new();
        for series in &scope.xyz_series {
            for trace in series.trace_refs() {
                if !order.contains(&trace) {
                    order.push(trace);
                }
            }
        }
        if scope.trace_order != order {
            scope.trace_order = order;
            *scope_changed = true;
        }

        dropped_payload
    }

    fn render_scope_settings(
        &mut self,
        ui: &mut Ui,
        scope: &mut ScopeData,
        can_remove_scope: bool,
        pending: &mut LivePlotRequests,
    ) -> ScopeSettingsResponse {
        let scope_id = scope.id;
        let prev_type = scope.scope_type;
        let mut resp = ScopeSettingsResponse {
            type_changed: false,
            scope_changed: false,
            moved_from_scope: None,
            recolor_requested: false,
            sort_requested: false,
            sort_ascending: self.sort_ascending,
        };

        let is_renaming = self.renaming_scope_id == Some(scope_id);

        ui.horizontal(|ui| {
            let collapsed = self.collapsed_scopes.contains(&scope_id);
            let collapse_icon = if collapsed {
                ICON_EXPAND_MORE
            } else {
                ICON_EXPAND_LESS
            };
            if ui
                .add(egui::Label::new(collapse_icon.codepoint).sense(egui::Sense::click()))
                .on_hover_text(if collapsed {
                    "Expand scope"
                } else {
                    "Collapse scope"
                })
                .clicked()
            {
                if collapsed {
                    self.collapsed_scopes.remove(&scope_id);
                } else {
                    self.collapsed_scopes.insert(scope_id);
                }
            }

            if is_renaming {
                if self.rename_buffer.is_empty() {
                    self.rename_buffer = scope.name.clone();
                }

                let edit_id = Id::unique(("scope_rename", scope_id));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.rename_buffer)
                        .id(edit_id)
                        .font(egui::TextStyle::Heading)
                        .desired_width(240.0),
                );

                if self.rename_focus_scope == Some(scope_id) {
                    ui.memory_mut(|m| m.request_focus(edit_id));
                    self.rename_focus_scope = None;
                }

                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                let has_focus = ui.memory(|m| m.has_focus(edit_id));
                let commit = (enter && has_focus) || r.lost_focus();
                if commit {
                    let new_name = self.rename_buffer.trim();
                    if !new_name.is_empty() {
                        scope.name = new_name.to_string();
                    }
                    self.renaming_scope_id = None;
                    self.rename_buffer.clear();
                }
            } else {
                let head_resp = ui.add(
                    egui::Label::new(egui::RichText::new(scope.name.clone()).heading())
                        .truncate()
                        .show_tooltip_when_elided(true)
                        .sense(egui::Sense::click()),
                );
                if head_resp.double_clicked() {
                    self.renaming_scope_id = Some(scope_id);
                    self.rename_buffer = scope.name.clone();
                    self.rename_focus_scope = Some(scope_id);
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(can_remove_scope, egui::Button::new(ICON_DELETE.codepoint))
                    .on_hover_text("Remove this scope from layout")
                    .clicked()
                {
                    pending.remove_scope = Some(scope_id);
                }

                if ui
                    .small_button(ICON_EDIT.codepoint)
                    .on_hover_text("Rename")
                    .clicked()
                {
                    self.renaming_scope_id = Some(scope_id);
                    self.rename_buffer = scope.name.clone();
                    self.rename_focus_scope = Some(scope_id);
                }
            });
        });

        ui.horizontal(|ui| {
            ui.checkbox(&mut scope.show_legend, "Legend")
                .on_hover_text("Show the plot legend");
            if !scope.show_legend {
                scope.show_info_in_legend = false;
            }
            ui.add_enabled_ui(scope.show_legend, |ui| {
                ui.checkbox(&mut scope.show_info_in_legend, "Info")
                    .on_hover_text("Append each trace's info text to its legend label");

                let positions = [
                    (LegendPosition::LeftTop, "Left Top"),
                    (LegendPosition::RightTop, "Right Top"),
                    (LegendPosition::LeftBottom, "Left Bottom"),
                    (LegendPosition::RightBottom, "Right Bottom"),
                ];
                let selected_label = positions
                    .iter()
                    .find(|(pos, _)| *pos == scope.legend_position)
                    .map(|(_, label)| *label)
                    .unwrap_or("Left Top");
                ui.horizontal(|ui| {
                    ui.label("Position");
                    let _ = egui::ComboBox::from_id_salt(("legend_position", scope_id))
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (pos, label) in positions {
                                ui.selectable_value(&mut scope.legend_position, pos, label);
                            }
                        });
                });
            });
        });

        ui.horizontal(|ui| {
            let was_xy_time = scope.scope_type.is_xy_time();
            if ui
                .small_button(ICON_PALETTE.codepoint)
                .on_hover_text("Recolor traces to match legend order")
                .clicked()
            {
                resp.recolor_requested = true;
            }

            let sort_icon = if self.sort_ascending {
                ICON_EXPAND_LESS
            } else {
                ICON_EXPAND_MORE
            };
            if ui
                .small_button(sort_icon)
                .on_hover_text(if self.sort_ascending {
                    "Sort traces alphabetically (ascending)"
                } else {
                    "Sort traces alphabetically (descending)"
                })
                .clicked()
            {
                resp.sort_requested = true;
                resp.sort_ascending = self.sort_ascending;
                self.sort_ascending = !self.sort_ascending;
            }

            let time_sel = scope.scope_type == ScopeType::TimeScope;
            if ui
                .selectable_label(time_sel, "Time-Scope")
                .on_hover_text("Time window / scrolling time axis")
                .clicked()
            {
                scope.scope_type = ScopeType::TimeScope;
                scope.x_axis.axis_type = AxisType::Time(TimeFormat::default());
                scope.x_axis.name = None;
                scope.y_axis.name = None;
                scope.x_axis.show_label = false;
                scope.y_axis.show_label = false;
            }

            let xy_sel = scope.scope_type == ScopeType::XYScope;
            if ui
                .selectable_label(xy_sel, "XY-Scope")
                .on_hover_text("X/Y plot (trace pairing)")
                .clicked()
            {
                scope.scope_type = ScopeType::XYScope;
                scope.x_axis.axis_type = AxisType::Value(ValueFormat::default());
                scope.x_axis.name = None;
                scope.y_axis.name = None;
                scope.x_axis.show_label = true;
                scope.y_axis.show_label = true;
            }

            let xyz_sel = scope.scope_type == ScopeType::XYZScope;
            if ui
                .selectable_label(xyz_sel, "XYZ-Scope")
                .on_hover_text("3D lines and math surfaces")
                .clicked()
            {
                scope.scope_type = ScopeType::XYZScope;
                scope.x_axis.axis_type = AxisType::Value(ValueFormat::default());
                scope.y_axis.axis_type = AxisType::Value(ValueFormat::default());
                scope.z_axis.axis_type = AxisType::Value(ValueFormat::default());
                scope.x_axis.show_label = true;
                scope.y_axis.show_label = true;
                scope.z_axis.show_label = true;
                scope.x_axis.auto_fit = true;
                scope.y_axis.auto_fit = true;
                scope.z_axis.auto_fit = true;
                if scope.xyz_series.is_empty() {
                    scope
                        .xyz_series
                        .push(crate::data::scene3d::XyzSeriesBinding::default());
                }
            }

            let xy_time_sel = scope.scope_type == ScopeType::XYTimeScope;
            if ui
                .selectable_label(xy_time_sel, "XY-time-Scope")
                .on_hover_text("3D plot with one fixed time axis on the right-pointing X axis")
                .clicked()
            {
                scope.scope_type = ScopeType::XYTimeScope;
                scope.x_axis.axis_type = AxisType::Time(TimeFormat::default());
                scope.y_axis.axis_type = AxisType::Value(ValueFormat::default());
                scope.z_axis.axis_type = AxisType::Value(ValueFormat::default());
                scope.x_axis.show_label = true;
                scope.y_axis.show_label = true;
                scope.z_axis.show_label = true;
                scope.x_axis.auto_fit = true;
                scope.y_axis.auto_fit = true;
                scope.z_axis.auto_fit = true;
                // A zero yaw puts the fixed X/time axis on the screen-horizontal
                // right direction in the default camera, matching time scopes.
                scope.camera3d.yaw = 0.0;
                if scope.xyz_series.is_empty() {
                    scope
                        .xyz_series
                        .push(crate::data::scene3d::XyzSeriesBinding::default());
                }
                scope.enforce_xy_time_axis();
            }

            if was_xy_time && !scope.scope_type.is_xy_time() {
                scope.clear_fixed_xy_time_row_axes();
            }
        });

        resp.type_changed = prev_type != scope.scope_type;
        resp
    }

    fn reorder_trace_order_pairs_first(scope: &mut ScopeData) {
        let mut ordered: Vec<TraceRef> = Vec::new();
        for (x, y, _look, _color) in scope.xy_pairs.iter() {
            let (Some(x), Some(y)) = (x.as_ref(), y.as_ref()) else {
                continue;
            };
            ordered.push(x.clone());
            ordered.push(y.clone());
        }
        for t in scope.trace_order.iter() {
            if !ordered.contains(t) {
                ordered.push(t.clone());
            }
        }
        scope.trace_order = ordered;
    }

    fn render_drop_slot(
        ui: &mut Ui,
        id_salt: impl Hash + std::fmt::Debug,
        dragging: Option<&DragPayload>,
        drag_active: bool,
        label: &str,
    ) -> Option<DragPayload> {
        let _id = Id::unique(("drop_slot", id_salt));
        let ctx = ui.ctx().clone();

        let h = if drag_active { 18.0 } else { 14.0 };
        let (rect, _resp) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover());

        let visuals = ui.visuals();
        let stroke = visuals.widgets.inactive.bg_stroke;
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            egui::CornerRadius::same(2),
            stroke,
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(12.0),
            visuals.text_color(),
        );

        if let Some(pointer) = ctx.pointer_latest_pos() {
            if drag_active && rect.contains(pointer) {
                ui.painter().rect_filled(
                    rect.shrink2(egui::Vec2::splat(1.0)),
                    egui::CornerRadius::same(2),
                    visuals.selection.bg_fill,
                );
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(12.0),
                    visuals.strong_text_color(),
                );
                ctx.request_repaint();
                if let Some(payload) = dragging {
                    if ui.input(|i| i.pointer.any_released()) {
                        return Some(payload.clone());
                    }
                }
            }
        }

        None
    }

    /// Fill slot `idx` of a slotted list with the payload's first member trace,
    /// then spill remaining members into following empty slots or the list end.
    /// Moved members are removed from any other slot first (move semantics).
    fn apply_slot_drop(traces: &mut Vec<Option<TraceRef>>, idx: usize, payload: &DragPayload) {
        let flat = payload.trace_refs();
        if flat.is_empty() {
            return;
        }
        for (j, other) in traces.iter_mut().enumerate() {
            if j != idx && flat.iter().any(|t| other.as_ref() == Some(t)) {
                *other = None;
            }
        }
        let mut it = flat.into_iter();
        if let Some(first) = it.next() {
            if idx < traces.len() {
                traces[idx] = Some(first);
            } else {
                traces.push(Some(first));
            }
        }
        for t in it {
            if let Some(slot) = traces.iter_mut().skip(idx + 1).find(|s| s.is_none()) {
                *slot = Some(t);
            } else {
                traces.push(Some(t));
            }
        }
    }

    /// Move all rows matching `is_moved` to the boundary of `target` while
    /// preserving their pre-drag relative order. `before` is the row order from
    /// before the frame; row indices in drop hit-testing refer to that order.
    /// Rows not present in `before` (for example slots changed by clicks in the
    /// same frame) are retained as non-moved rows.
    fn reorder_grouped_rows<T: Clone>(
        rows: &mut Vec<T>,
        before: &[T],
        target: usize,
        insert_after: bool,
        is_moved: impl Fn(&T) -> bool,
    ) {
        let moved_rows: Vec<T> = before.iter().filter(|row| is_moved(row)).cloned().collect();
        if moved_rows.is_empty() {
            return;
        }
        let insertion_base = target + usize::from(insert_after);
        let removed_before = before
            .iter()
            .take(insertion_base)
            .filter(|row| is_moved(row))
            .count();
        let mut reordered: Vec<T> = rows.iter().filter(|row| !is_moved(row)).cloned().collect();
        let insert_at = insertion_base
            .saturating_sub(removed_before)
            .min(reordered.len());
        for (offset, row) in moved_rows.into_iter().enumerate() {
            reordered.insert((insert_at + offset).min(reordered.len()), row);
        }
        *rows = reordered;
    }

    /// Render a time-scope assignment list as a real `egui_table`.
    ///
    /// Row reordering is implemented on top of the table rather than through
    /// `egui_dnd`: dragging a row creates the normal shared payload, and
    /// releasing it over another row moves the dragged selection there. Drops
    /// from other scopes or from the traces table still use empty rows and the
    /// end drop slot, preserving the established move/copy semantics.
    fn render_trace_list<S: Hash + std::fmt::Debug>(
        ui: &mut Ui,
        args: TraceListArgs<'_, S>,
    ) -> (bool, Option<(usize, DragPayload)>) {
        let TraceListArgs {
            id_salt,
            title,
            global_dragging,
            origin_scope_id,
            traces_collection,
            traces,
            time_colors,
            empty_label,
            preserve_slots,
            mut open_look_editor,
            selection,
            list_key,
        } = args;
        let before = traces.clone();
        let mut removed: HashSet<TraceRef> = HashSet::new();
        let mut pending_place: Option<(usize, DragPayload)> = None;
        let mut dropped_payload: Option<(usize, DragPayload)> = None;
        let mut sel_click: Option<(TraceRef, usize, egui::Modifiers)> = None;
        let mut open_editor_request: Option<usize> = None;
        let mut reorder_request: Option<(usize, bool, DragPayload)> = None;
        let mut ui_changed = false;

        struct TimeTableDelegate<'a> {
            rows: &'a mut Vec<Option<TraceRef>>,
            time_colors: Option<&'a mut HashMap<TraceRef, Color3DSource>>,
            before: &'a [Option<TraceRef>],
            traces_collection: &'a mut TracesCollection,
            selection: &'a mut TraceSelection,
            global_dragging: &'a mut Option<DragPayload>,
            origin_scope_id: Option<usize>,
            empty_label: &'a str,
            removed: &'a mut HashSet<TraceRef>,
            pending_place: &'a mut Option<(usize, DragPayload)>,
            dropped_payload: &'a mut Option<(usize, DragPayload)>,
            sel_click: &'a mut Option<(TraceRef, usize, egui::Modifiers)>,
            open_editor_request: &'a mut Option<usize>,
            reorder_request: &'a mut Option<(usize, bool, DragPayload)>,
            ui_changed: &'a mut bool,
        }

        impl TimeTableDelegate<'_> {
            fn payload_for(&self, trace: &TraceRef) -> DragPayload {
                let mut items: Vec<DragItem> = if self.selection.traces.contains(trace) {
                    self.before
                        .iter()
                        .flatten()
                        .filter(|candidate| self.selection.traces.contains(*candidate))
                        .cloned()
                        .map(DragItem::Trace)
                        .collect()
                } else {
                    Vec::new()
                };
                if items.is_empty() {
                    items.push(DragItem::Trace(trace.clone()));
                }
                DragPayload {
                    items,
                    origin_scope_id: self.origin_scope_id,
                }
            }

            fn begin_drag(&mut self, ui: &egui::Ui, trace: &TraceRef) {
                let payload = self.payload_for(trace);
                *self.global_dragging = Some(payload);
                ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Grabbing);
                ui.ctx().request_repaint();
            }

            fn maybe_reorder(&mut self, ui: &egui::Ui, row: usize, occupied: bool) {
                if !occupied || self.reorder_request.is_some() {
                    return;
                }
                let Some(payload) = self.global_dragging.clone() else {
                    return;
                };
                if payload.origin_scope_id != self.origin_scope_id
                    || !ui.input(|i| i.pointer.any_released())
                {
                    return;
                }
                let Some(pointer) = ui.ctx().pointer_latest_pos() else {
                    return;
                };
                let rect = ui.max_rect();
                if !rect.contains(pointer) {
                    return;
                }
                let insert_after = pointer.y > rect.center().y;
                *self.reorder_request = Some((row, insert_after, payload));
            }
        }

        impl TableDelegate for TimeTableDelegate<'_> {
            fn header_cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::HeaderCellInfo) {
                let text = match cell.col_range.start {
                    2 => "Trace",
                    3 => "Color",
                    _ => "",
                };
                ui.add_space(4.0);
                ui.strong(text);
            }

            fn is_row_selected(&self, row_nr: u64) -> bool {
                self.rows
                    .get(row_nr as usize)
                    .and_then(|row| row.as_ref())
                    .is_some_and(|trace| self.selection.traces.contains(trace))
            }

            fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::CellInfo) {
                let row = cell.row_nr as usize;
                let Some(slot) = self.rows.get(row).cloned() else {
                    return;
                };
                self.maybe_reorder(ui, row, slot.is_some());
                match (cell.col_nr, slot) {
                    (0, Some(trace)) => {
                        ui.centered_and_justified(|ui| {
                            let resp = ui.add(
                                egui::Label::new(ICON_DRAG_INDICATOR).sense(egui::Sense::drag()),
                            );
                            if resp.drag_started() || resp.dragged() {
                                self.begin_drag(ui, &trace);
                            }
                        });
                    }
                    (1, Some(trace)) => {
                        ui.centered_and_justified(|ui| {
                            let scalar_active = self
                                .time_colors
                                .as_deref()
                                .and_then(|colors| colors.get(&trace))
                                .is_some_and(|source| !matches!(source, Color3DSource::Fixed));
                            let mut color = self
                                .traces_collection
                                .get_trace(&trace)
                                .map(|tr| tr.look.color)
                                .unwrap_or(Color32::WHITE);
                            let response = ui
                                .add_enabled_ui(!scalar_active, |ui| {
                                    ui.color_edit_button_srgba(&mut color)
                                })
                                .inner;
                            if response.changed() {
                                let targets: Vec<TraceRef> = if self.selection.traces.len() > 1
                                    && self.selection.traces.contains(&trace)
                                {
                                    self.selection.traces.iter().cloned().collect()
                                } else {
                                    vec![trace.clone()]
                                };
                                for target in targets {
                                    if let Some(tr) = self.traces_collection.get_trace_mut(&target)
                                    {
                                        tr.look.color = color;
                                    }
                                }
                            }
                        });
                    }
                    (2, Some(trace)) => {
                        let selected = self.selection.traces.contains(&trace);
                        let text = if selected {
                            egui::RichText::new(trace.0.clone()).strong()
                        } else {
                            egui::RichText::new(trace.0.clone())
                        };
                        let resp = ui
                            .add(
                                egui::Label::new(text)
                                    .truncate()
                                    .show_tooltip_when_elided(true)
                                    .sense(egui::Sense::click_and_drag()),
                            )
                            .on_hover_text(trace_tooltip(self.traces_collection, &trace));
                        if resp.hovered() {
                            self.traces_collection.hover_trace = Some(vec![trace.clone()]);
                        }
                        if resp.drag_started() || resp.dragged() {
                            self.begin_drag(ui, &trace);
                        }
                        if resp.clicked() {
                            *self.sel_click = Some((trace, row, ui.input(|i| i.modifiers)));
                        }
                    }
                    (2, None) => {
                        let dragging = self.global_dragging.clone();
                        if let Some(dropped) = ScopeSettingsUiPanel::render_drop_slot(
                            ui,
                            ("slot", row),
                            dragging.as_ref(),
                            dragging.is_some(),
                            self.empty_label,
                        ) {
                            *self.pending_place = Some((row, dropped.clone()));
                            *self.dropped_payload = Some((row, dropped));
                            *self.global_dragging = None;
                        }
                    }
                    (3, Some(trace)) => {
                        let Some(time_colors) = self.time_colors.as_deref_mut() else {
                            return;
                        };
                        let color_src = time_colors.entry(trace.clone()).or_default();
                        let drag_active = self.global_dragging.is_some();
                        if let Some(payload) = ScopeSettingsUiPanel::render_xyz_color_cell(
                            ui,
                            ("time_color_cell", self.origin_scope_id, row),
                            self.origin_scope_id.unwrap_or(usize::MAX),
                            color_src,
                            ui.available_width().max(32.0),
                            self.global_dragging,
                            drag_active,
                            self.traces_collection,
                            self.ui_changed,
                        ) {
                            if let Some(trace) = payload.trace_refs().first() {
                                *color_src = Color3DSource::Trace(trace.clone());
                            }
                            *self.global_dragging = None;
                        }
                    }
                    (4, Some(_trace)) => {
                        ui.centered_and_justified(|ui| {
                            if ui
                                .small_button(ICON_PALETTE.codepoint)
                                .on_hover_text("Edit trace style")
                                .clicked()
                            {
                                *self.open_editor_request = Some(row);
                            }
                        });
                    }
                    (5, Some(trace)) => {
                        ui.centered_and_justified(|ui| {
                            if ui
                                .small_button(ICON_DELETE)
                                .on_hover_text("Remove")
                                .clicked()
                            {
                                let targets: Vec<TraceRef> = if self.selection.traces.len() > 1
                                    && self.selection.traces.contains(&trace)
                                {
                                    self.selection.traces.iter().cloned().collect()
                                } else {
                                    vec![trace.clone()]
                                };
                                self.removed.extend(targets);
                            }
                        });
                    }
                    _ => {}
                }
            }

            fn default_row_height(&self) -> f32 {
                22.0
            }
        }

        ui.vertical(|ui| {
            ui.strong(title);
            ui.separator();
            let row_count = traces.len();
            {
                let mut delegate = TimeTableDelegate {
                    rows: traces,
                    time_colors,
                    before: &before,
                    traces_collection,
                    selection,
                    global_dragging,
                    origin_scope_id,
                    empty_label,
                    removed: &mut removed,
                    pending_place: &mut pending_place,
                    dropped_payload: &mut dropped_payload,
                    sel_click: &mut sel_click,
                    open_editor_request: &mut open_editor_request,
                    reorder_request: &mut reorder_request,
                    ui_changed: &mut ui_changed,
                };
                let columns = vec![
                    egui_table::Column::new(22.0)
                        .range(egui::Rangef::new(20.0, 26.0))
                        .resizable(false),
                    egui_table::Column::new(30.0)
                        .range(egui::Rangef::new(28.0, 40.0))
                        .resizable(false),
                    egui_table::Column::new(180.0).range(egui::Rangef::new(90.0, 420.0)),
                    egui_table::Column::new(82.0).range(egui::Rangef::new(58.0, 180.0)),
                    egui_table::Column::new(28.0)
                        .range(egui::Rangef::new(26.0, 34.0))
                        .resizable(false),
                    egui_table::Column::new(28.0)
                        .range(egui::Rangef::new(26.0, 34.0))
                        .resizable(false),
                ];
                let content_h = 24.0 + row_count as f32 * 22.0 + 4.0;
                let table_h = content_h.clamp(48.0, 280.0);
                let width = ui.available_width();
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, table_h), egui::Sense::hover());
                let mut table_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Min)),
                );
                table_ui.style_mut().interaction.selectable_labels = false;
                Table::new()
                    .id_salt(("time_assignment_table", &id_salt))
                    .auto_size_mode(egui_table::AutoSizeMode::OnParentResize)
                    .num_rows(row_count as u64)
                    .columns(columns)
                    .headers(vec![EgHeaderRow::new(24.0)])
                    .show(&mut table_ui, &mut delegate);
            }

            let dragging = global_dragging.clone();
            if let Some(payload) = Self::render_drop_slot(
                ui,
                ("drop_end", &id_salt),
                dragging.as_ref(),
                dragging.is_some(),
                empty_label,
            ) {
                let idx = traces.len();
                dropped_payload = Some((idx, payload.clone()));
                *global_dragging = None;
                pending_place = Some((idx, payload));
            }
        });

        if let Some((target, insert_after, payload)) = reorder_request {
            let moved: HashSet<TraceRef> = payload.trace_refs().into_iter().collect();
            let moved_in_order: Vec<TraceRef> = before
                .iter()
                .flatten()
                .filter(|trace| moved.contains(*trace))
                .cloned()
                .collect();
            if !moved_in_order.is_empty() {
                Self::reorder_grouped_rows(traces, &before, target, insert_after, |slot| {
                    slot.as_ref().is_some_and(|trace| moved.contains(trace))
                });
            }
            *global_dragging = None;
        }

        if let Some(idx) = open_editor_request {
            if let Some(open_out) = open_look_editor.as_mut() {
                **open_out = idx;
            }
        }

        // Ctrl/Shift-aware selection clicks collected in the rows are resolved
        // here where the full list order is available.
        if let Some((trace, idx, mods)) = sel_click {
            if mods.shift {
                let ordered: Vec<TraceRef> = traces.iter().flatten().cloned().collect();
                selection.select_range(list_key, &trace, &ordered, mods.command);
            } else if mods.command {
                selection.toggle(list_key, trace);
            } else {
                selection.click(list_key, trace);
                // Preserve the existing plain-click behavior of opening the
                // trace look editor.
                if let Some(open_out) = open_look_editor.as_mut() {
                    **open_out = idx;
                }
            }
        }

        if !removed.is_empty() {
            if preserve_slots {
                for slot in traces.iter_mut() {
                    if slot.as_ref().is_some_and(|trace| removed.contains(trace)) {
                        *slot = None;
                    }
                }
            } else {
                traces.retain(|slot| slot.as_ref().is_none_or(|trace| !removed.contains(trace)));
            }
        }

        if let Some((idx, dropped)) = pending_place {
            Self::apply_slot_drop(traces, idx, &dropped);
        }

        // A completed drop releases the multi-selection.
        if dropped_payload.is_some() {
            selection.clear();
        }

        (*traces != before || ui_changed, dropped_payload)
    }

    /// Look for a newly-created pair slot from the dropped trace's own look.
    fn look_of(traces_collection: &TracesCollection, t: &TraceRef) -> TraceLook {
        traces_collection
            .get_trace(t)
            .map(|tr| tr.look.clone())
            .unwrap_or_default()
    }

    /// Apply a payload dropped onto a pair-list cell or the list end.
    /// `idx` is the pair row index (or `pairs.len()` for the end slot) and
    /// `cell` is the target cell for `DragItem::Trace` items (`XyPair` items
    /// always fill a whole row).
    fn apply_pair_drop(
        pairs: &mut Vec<(
            Option<TraceRef>,
            Option<TraceRef>,
            TraceLook,
            crate::data::scene3d::Color3DSource,
        )>,
        idx: usize,
        cell: PairCell,
        payload: &DragPayload,
        traces_collection: &TracesCollection,
    ) {
        let moved: Vec<TraceRef> = payload.trace_refs();
        if moved.is_empty() {
            return;
        }

        // Move semantics: clear the moved members from all other rows.
        for (j, (x, y, _, _)) in pairs.iter_mut().enumerate() {
            if j == idx {
                continue;
            }
            if x.as_ref().is_some_and(|t| moved.contains(t)) {
                *x = None;
            }
            if y.as_ref().is_some_and(|t| moved.contains(t)) {
                *y = None;
            }
        }

        let place = |pairs: &mut Vec<(
            Option<TraceRef>,
            Option<TraceRef>,
            TraceLook,
            crate::data::scene3d::Color3DSource,
        )>,
                     row: usize,
                     cell: PairCell,
                     item: &DragItem| match item {
            DragItem::XyPair { x, y, look, color } => {
                if row < pairs.len() {
                    pairs[row] = (x.clone(), y.clone(), look.clone(), color.clone());
                } else {
                    pairs.push((x.clone(), y.clone(), look.clone(), color.clone()));
                }
            }
            DragItem::Trace(t) => {
                if row < pairs.len() {
                    let p = &mut pairs[row];
                    let was_empty = p.0.is_none() && p.1.is_none();
                    let own_axis = match cell {
                        PairCell::X => crate::data::axis1d::GlobalAxis::X,
                        PairCell::Y => crate::data::axis1d::GlobalAxis::Y,
                    };
                    let is_own_axis = traces_collection
                        .global_axis_names
                        .get(&own_axis)
                        .is_some_and(|axis_name| axis_name == t);
                    match cell {
                        PairCell::X => {
                            p.0 = (!is_own_axis).then(|| t.clone());
                        }
                        PairCell::Y => {
                            p.1 = (!is_own_axis).then(|| t.clone());
                        }
                    }
                    if was_empty {
                        p.2 = Self::look_of(traces_collection, t);
                    }
                } else {
                    // New rows: a lone trace lands on the dragged side so the
                    // pair can be completed by a later drop on the other cell.
                    let look = Self::look_of(traces_collection, t);
                    match cell {
                        PairCell::X => {
                            let axis_name = traces_collection
                                .global_axis_names
                                .get(&crate::data::axis1d::GlobalAxis::X);
                            let x = if axis_name.is_some_and(|axis| axis == t) {
                                None
                            } else {
                                Some(t.clone())
                            };
                            pairs.push((x, None, look, Color3DSource::Fixed));
                        }
                        PairCell::Y => {
                            let axis_name = traces_collection
                                .global_axis_names
                                .get(&crate::data::axis1d::GlobalAxis::Y);
                            let y = if axis_name.is_some_and(|axis| axis == t) {
                                None
                            } else {
                                Some(t.clone())
                            };
                            pairs.push((None, y, look, Color3DSource::Fixed));
                        }
                    }
                }
            }
            // Groups are expanded by the caller before placement.
            DragItem::TraceGroup { .. } => {}
        };

        // Consecutive lone traces alternate cells starting at the dropped
        // cell, so a flat multi-selection dropped onto an XY scope forms
        // pairs (x, y, x, y, ...) instead of all landing in one column.
        let mut row = idx;
        let mut side = cell;
        for item in payload.items.iter() {
            match item {
                DragItem::XyPair { .. } => {
                    place(pairs, row, PairCell::X, item);
                    row += 1;
                    side = PairCell::X;
                }
                DragItem::Trace(_) => {
                    place(pairs, row, side, item);
                    match side {
                        PairCell::X => side = PairCell::Y,
                        PairCell::Y => {
                            side = PairCell::Y;
                            row += 1;
                        }
                    }
                }
                DragItem::TraceGroup { elements, .. } => {
                    // XY scopes have no grouped-pair model, so preserve the old
                    // expanded-drag behavior here: every element becomes a lone
                    // trace and participates in x/y alternating pair formation.
                    for element in elements {
                        let item = DragItem::Trace(element.clone());
                        place(pairs, row, side, &item);
                        match side {
                            PairCell::X => side = PairCell::Y,
                            PairCell::Y => {
                                side = PairCell::Y;
                                row += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Render one row-per-pair XY assignment table.
    ///
    /// As in the time-scope table, reordering is layered onto `egui_table`:
    /// dragging a row creates a whole-pair payload and releasing it over
    /// another row moves the dragged pair selection there. X/Y drop behavior,
    /// alternating pair formation, cross-scope moves and multi-selection are
    /// unchanged because they still flow through `apply_pair_drop`.
    #[allow(clippy::too_many_arguments)]
    fn render_pair_list<S: Hash + std::fmt::Debug>(
        ui: &mut Ui,
        id_salt: S,
        global_dragging: &mut Option<DragPayload>,
        origin_scope_id: usize,
        traces_collection: &mut TracesCollection,
        pairs: &mut Vec<(
            Option<TraceRef>,
            Option<TraceRef>,
            TraceLook,
            crate::data::scene3d::Color3DSource,
        )>,
        selection: &mut TraceSelection,
        list_key: TraceListKey,
        open_pair_editor: &mut usize,
        list_width: f32,
    ) -> (bool, Option<(usize, DragPayload)>) {
        let before: Vec<(Option<TraceRef>, Option<TraceRef>)> = pairs
            .iter()
            .map(|(x, y, _, _)| (x.clone(), y.clone()))
            .collect();
        let pairs_snapshot = pairs.clone();
        let mut pending_drop: Option<(usize, PairCell, DragPayload)> = None;
        let mut dropped_payload: Option<(usize, DragPayload)> = None;
        let mut sel_click: Option<(usize, TraceRef, egui::Modifiers)> = None;
        let mut open_editor_request: Option<usize> = None;
        let mut removed_x: HashSet<TraceRef> = HashSet::new();
        let mut removed_y: HashSet<TraceRef> = HashSet::new();
        let mut reorder_request: Option<(usize, bool, DragPayload)> = None;
        let mut ui_changed = false;

        struct PairTableDelegate<'a> {
            scope_id: usize,
            pairs: &'a mut Vec<(
                Option<TraceRef>,
                Option<TraceRef>,
                TraceLook,
                crate::data::scene3d::Color3DSource,
            )>,
            snapshot: &'a [(Option<TraceRef>, Option<TraceRef>, TraceLook, Color3DSource)],
            traces_collection: &'a mut TracesCollection,
            selection: &'a mut TraceSelection,
            global_dragging: &'a mut Option<DragPayload>,
            pending_drop: &'a mut Option<(usize, PairCell, DragPayload)>,
            dropped_payload: &'a mut Option<(usize, DragPayload)>,
            sel_click: &'a mut Option<(usize, TraceRef, egui::Modifiers)>,
            open_editor_request: &'a mut Option<usize>,
            removed_x: &'a mut HashSet<TraceRef>,
            removed_y: &'a mut HashSet<TraceRef>,
            reorder_request: &'a mut Option<(usize, bool, DragPayload)>,
            ui_changed: &'a mut bool,
        }

        impl PairTableDelegate<'_> {
            fn pair_selected(&self, row: usize) -> bool {
                self.pairs.get(row).is_some_and(|(x, y, _, _)| {
                    x.as_ref()
                        .is_some_and(|t| self.selection.traces.contains(t))
                        || y.as_ref()
                            .is_some_and(|t| self.selection.traces.contains(t))
                })
            }

            fn payload_for(&self, row: usize) -> Option<DragPayload> {
                let (x, y, look, color) = self.pairs.get(row)?.clone();
                if x.is_none() && y.is_none() {
                    return None;
                }
                let mut items: Vec<DragItem> = if self.pair_selected(row) {
                    self.snapshot
                        .iter()
                        .filter(|(px, py, _, _)| {
                            px.as_ref()
                                .is_some_and(|t| self.selection.traces.contains(t))
                                || py
                                    .as_ref()
                                    .is_some_and(|t| self.selection.traces.contains(t))
                        })
                        .map(|(px, py, look, color)| DragItem::XyPair {
                            x: px.clone(),
                            y: py.clone(),
                            look: look.clone(),
                            color: color.clone(),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                if items.is_empty() {
                    items.push(DragItem::XyPair { x, y, look, color });
                }
                Some(DragPayload {
                    items,
                    origin_scope_id: Some(self.scope_id),
                })
            }

            fn begin_drag(&mut self, ui: &egui::Ui, row: usize) {
                if let Some(payload) = self.payload_for(row) {
                    *self.global_dragging = Some(payload);
                    ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Grabbing);
                    ui.ctx().request_repaint();
                }
            }

            fn maybe_reorder(&mut self, ui: &egui::Ui, row: usize) {
                if self.reorder_request.is_some() {
                    return;
                }
                let Some(payload) = self.global_dragging.clone() else {
                    return;
                };
                if payload.origin_scope_id != Some(self.scope_id)
                    || !ui.input(|i| i.pointer.any_released())
                {
                    return;
                }
                let Some(pointer) = ui.ctx().pointer_latest_pos() else {
                    return;
                };
                let rect = ui.max_rect();
                if rect.contains(pointer) {
                    let insert_after = pointer.y > rect.center().y;
                    *self.reorder_request = Some((row, insert_after, payload));
                }
            }

            #[allow(clippy::too_many_arguments)]
            fn member_cell(&mut self, ui: &mut egui::Ui, row: usize, cell: PairCell) {
                let member = match cell {
                    PairCell::X => self.pairs[row].0.clone(),
                    PairCell::Y => self.pairs[row].1.clone(),
                };
                match member {
                    Some(trace) => {
                        let mut clear_member = false;
                        ui.horizontal(|ui| {
                            let resp = ui
                                .add(
                                    egui::Label::new(trace.0.clone())
                                        .truncate()
                                        .show_tooltip_when_elided(true)
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text(trace_tooltip(self.traces_collection, &trace));
                            if resp.hovered() {
                                self.traces_collection.hover_trace = Some(vec![trace.clone()]);
                            }
                            if resp.clicked() {
                                *self.sel_click =
                                    Some((row, trace.clone(), ui.input(|i| i.modifiers)));
                            }
                            if ui
                                .small_button(ICON_DELETE)
                                .on_hover_text(match cell {
                                    PairCell::X => "Remove X",
                                    PairCell::Y => "Remove Y",
                                })
                                .clicked()
                            {
                                if self.selection.traces.len() > 1
                                    && self.selection.traces.contains(&trace)
                                {
                                    match cell {
                                        PairCell::X => self
                                            .removed_x
                                            .extend(self.selection.traces.iter().cloned()),
                                        PairCell::Y => self
                                            .removed_y
                                            .extend(self.selection.traces.iter().cloned()),
                                    }
                                } else {
                                    clear_member = true;
                                }
                            }
                        });
                        if clear_member {
                            match cell {
                                PairCell::X => self.pairs[row].0 = None,
                                PairCell::Y => self.pairs[row].1 = None,
                            }
                        }
                    }
                    None => {
                        let dragging = self.global_dragging.clone();
                        let (salt, label) = match cell {
                            PairCell::X => ("pair_slot_x", "x"),
                            PairCell::Y => ("pair_slot_y", "y"),
                        };
                        if let Some(dropped) = ScopeSettingsUiPanel::render_drop_slot(
                            ui,
                            (salt, self.scope_id, row),
                            dragging.as_ref(),
                            dragging.is_some(),
                            label,
                        ) {
                            *self.pending_drop = Some((row, cell, dropped.clone()));
                            *self.dropped_payload = Some((row, dropped));
                            *self.global_dragging = None;
                        }
                    }
                }
            }
        }

        impl TableDelegate for PairTableDelegate<'_> {
            fn header_cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::HeaderCellInfo) {
                let text = match cell.col_range.start {
                    3 => "X",
                    4 => "Y",
                    5 => "Color",
                    _ => "",
                };
                if cell.col_range.start >= 3 {
                    ui.centered_and_justified(|ui| {
                        ui.strong(text);
                    });
                }
            }

            fn is_row_selected(&self, row_nr: u64) -> bool {
                self.pair_selected(row_nr as usize)
            }

            fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::CellInfo) {
                let row = cell.row_nr as usize;
                if row >= self.pairs.len() {
                    return;
                }
                self.maybe_reorder(ui, row);
                match cell.col_nr {
                    0 => {
                        ui.centered_and_justified(|ui| {
                            let resp = ui.add(
                                egui::Label::new(ICON_DRAG_INDICATOR).sense(egui::Sense::drag()),
                            );
                            if resp.drag_started() || resp.dragged() {
                                self.begin_drag(ui, row);
                            }
                        });
                    }
                    1 => {
                        ui.centered_and_justified(|ui| {
                            let pair = &mut self.pairs[row];
                            let scalar_active = !matches!(pair.3, Color3DSource::Fixed);
                            let response = ui
                                .add_enabled_ui(!scalar_active, |ui| {
                                    ui.color_edit_button_srgba(&mut pair.2.color)
                                })
                                .inner;
                            if response.changed() {
                                *self.ui_changed = true;
                            }
                            response.on_hover_text(if scalar_active {
                                "Fixed color is inactive while scalar coloring is enabled"
                            } else {
                                "Change pair color"
                            });
                        });
                    }
                    2 => {
                        ui.centered_and_justified(|ui| {
                            if ui
                                .small_button(ICON_PALETTE.codepoint)
                                .on_hover_text("Edit pair style")
                                .clicked()
                            {
                                *self.open_editor_request = Some(row);
                            }
                        });
                    }
                    3 => {
                        self.member_cell(ui, row, PairCell::X);
                    }
                    4 => {
                        self.member_cell(ui, row, PairCell::Y);
                    }
                    5 => {
                        let drag_active = self.global_dragging.is_some();
                        let color_src = &mut self.pairs[row].3;
                        if let Some(payload) = ScopeSettingsUiPanel::render_xyz_color_cell(
                            ui,
                            ("xy_color_cell", self.scope_id, row),
                            self.scope_id,
                            color_src,
                            ui.available_width().max(32.0),
                            self.global_dragging,
                            drag_active,
                            self.traces_collection,
                            self.ui_changed,
                        ) {
                            if let Some(trace) = payload.trace_refs().first() {
                                *color_src = Color3DSource::Trace(trace.clone());
                            }
                            *self.global_dragging = None;
                        }
                    }
                    _ => {}
                }
            }

            fn default_row_height(&self) -> f32 {
                22.0
            }
        }

        let target_w = list_width.min(ui.available_width());
        ui.allocate_ui(egui::vec2(target_w, 0.0), |ui| {
            ui.set_width(target_w);
            ui.vertical(|ui| {
                let row_count = pairs.len();
                {
                    let mut delegate = PairTableDelegate {
                        scope_id: origin_scope_id,
                        pairs,
                        snapshot: &pairs_snapshot,
                        traces_collection,
                        selection,
                        global_dragging,
                        pending_drop: &mut pending_drop,
                        dropped_payload: &mut dropped_payload,
                        sel_click: &mut sel_click,
                        open_editor_request: &mut open_editor_request,
                        removed_x: &mut removed_x,
                        removed_y: &mut removed_y,
                        reorder_request: &mut reorder_request,
                        ui_changed: &mut ui_changed,
                    };
                    let columns = vec![
                        egui_table::Column::new(22.0)
                            .range(egui::Rangef::new(20.0, 26.0))
                            .resizable(false),
                        egui_table::Column::new(30.0)
                            .range(egui::Rangef::new(28.0, 40.0))
                            .resizable(false),
                        egui_table::Column::new(28.0)
                            .range(egui::Rangef::new(26.0, 34.0))
                            .resizable(false),
                        egui_table::Column::new(120.0).range(egui::Rangef::new(62.0, 280.0)),
                        egui_table::Column::new(120.0).range(egui::Rangef::new(62.0, 280.0)),
                        egui_table::Column::new(88.0).range(egui::Rangef::new(58.0, 180.0)),
                    ];
                    let content_h = 24.0 + row_count as f32 * 22.0 + 4.0;
                    let table_h = content_h.clamp(48.0, 280.0);
                    let width = ui.available_width();
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(width, table_h), egui::Sense::hover());
                    let mut table_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Min)),
                    );
                    table_ui.style_mut().interaction.selectable_labels = false;
                    Table::new()
                        .id_salt(("xy_assignment_table", &id_salt))
                        .auto_size_mode(egui_table::AutoSizeMode::OnParentResize)
                        .num_rows(row_count as u64)
                        .columns(columns)
                        .headers(vec![EgHeaderRow::new(24.0)])
                        .show(&mut table_ui, &mut delegate);
                }

                let dragging = global_dragging.clone();
                if let Some(dropped) = Self::render_drop_slot(
                    ui,
                    ("pair_drop_end", &id_salt),
                    dragging.as_ref(),
                    dragging.is_some(),
                    "Drop trace / pair here",
                ) {
                    let idx = pairs.len();
                    dropped_payload = Some((idx, dropped.clone()));
                    *global_dragging = None;
                    pending_drop = Some((idx, PairCell::Y, dropped));
                }
            });
        });

        if let Some((target, insert_after, payload)) = reorder_request {
            let moved: HashSet<TraceRef> = payload.trace_refs().into_iter().collect();
            let is_moved =
                |pair: &(Option<TraceRef>, Option<TraceRef>, TraceLook, Color3DSource)| {
                    pair.0.as_ref().is_some_and(|t| moved.contains(t))
                        || pair.1.as_ref().is_some_and(|t| moved.contains(t))
                };
            let moved_rows: Vec<_> = pairs_snapshot
                .iter()
                .filter(|pair| is_moved(pair))
                .cloned()
                .collect();
            if !moved_rows.is_empty() {
                Self::reorder_grouped_rows(pairs, &pairs_snapshot, target, insert_after, is_moved);
            }
            *global_dragging = None;
        }

        if let Some(idx) = open_editor_request {
            *open_pair_editor = idx;
        }

        // Pair-level selection: clicking a member selects the whole pair.
        if let Some((_idx, member, mods)) = sel_click {
            let idx = pairs
                .iter()
                .position(|(px, py, _, _)| {
                    px.as_ref() == Some(&member) || py.as_ref() == Some(&member)
                })
                .unwrap_or(0);
            let pair_key = pairs
                .get(idx)
                .and_then(|(px, py, _, _)| px.clone().or_else(|| py.clone()));
            if let Some(key_ref) = pair_key {
                if mods.shift {
                    let ordered: Vec<TraceRef> = pairs
                        .iter()
                        .filter_map(|(px, py, _, _)| px.clone().or_else(|| py.clone()))
                        .collect();
                    let anchor_t = selection
                        .anchor
                        .as_ref()
                        .and_then(|(k, t)| (*k == list_key).then(|| t.clone()));
                    let a = anchor_t
                        .and_then(|t| ordered.iter().position(|o| o == &t))
                        .unwrap_or(idx);
                    let (lo, hi) = (a.min(idx), a.max(idx));
                    if !mods.command {
                        selection.traces.clear();
                    }
                    for (px, py, _, _) in pairs.iter().take(hi + 1).skip(lo) {
                        if let Some(t) = px {
                            selection.traces.insert(t.clone());
                        }
                        if let Some(t) = py {
                            selection.traces.insert(t.clone());
                        }
                    }
                    selection.anchor = Some((list_key, key_ref));
                } else if mods.command {
                    let (px, py, _, _) = &pairs[idx];
                    let members: Vec<TraceRef> =
                        [px.clone(), py.clone()].into_iter().flatten().collect();
                    let selected = members.iter().any(|t| selection.traces.contains(t));
                    if selected {
                        for t in &members {
                            selection.traces.remove(t);
                        }
                    } else {
                        for t in members {
                            selection.traces.insert(t);
                        }
                    }
                    selection.anchor = Some((list_key, key_ref));
                } else {
                    let members: Vec<TraceRef> = [pairs[idx].0.clone(), pairs[idx].1.clone()]
                        .into_iter()
                        .flatten()
                        .collect();
                    let sole = !members.is_empty()
                        && selection.traces.len() == members.len()
                        && members.iter().all(|t| selection.traces.contains(t));
                    selection.traces.clear();
                    if !sole {
                        selection.traces.extend(members);
                    }
                    selection.anchor = Some((list_key, key_ref));
                }
            }
        }

        // Apply bulk cell clears collected from multi-selected rows.
        if !removed_x.is_empty() || !removed_y.is_empty() {
            for (px, py, _, _) in pairs.iter_mut() {
                if px.as_ref().is_some_and(|t| removed_x.contains(t)) {
                    *px = None;
                }
                if py.as_ref().is_some_and(|t| removed_y.contains(t)) {
                    *py = None;
                }
            }
        }

        // Drop empty rows and apply pending drops.
        pairs.retain(|(x, y, _, _)| x.is_some() || y.is_some());
        if let Some((idx, cell, payload)) = pending_drop {
            Self::apply_pair_drop(
                pairs,
                idx.min(pairs.len()),
                cell,
                &payload,
                traces_collection,
            );
            pairs.retain(|(x, y, _, _)| x.is_some() || y.is_some());
        }

        // A completed drop releases the multi-selection.
        if dropped_payload.is_some() {
            selection.clear();
        }

        let after: Vec<(Option<TraceRef>, Option<TraceRef>)> = pairs
            .iter()
            .map(|(x, y, _, _)| (x.clone(), y.clone()))
            .collect();
        (after != before || ui_changed, dropped_payload)
    }

    /// Slim one-line rendering for a collapsed scope: expand toggle, name,
    /// member count, and a drop zone.  Dropped traces are appended to the
    /// scope's end (`assign_new_traces` re-forms XY pairs consecutively).
    fn render_collapsed_scope(
        &mut self,
        ui: &mut Ui,
        scope: &mut ScopeData,
        global_dragging: &mut Option<DragPayload>,
        traces_collection: &mut TracesCollection,
        selection: &mut TraceSelection,
    ) -> ScopeSettingsResponse {
        let mut resp = ScopeSettingsResponse::default();
        let scope_id = scope.id;
        ui.horizontal(|ui| {
            if ui
                .add(egui::Label::new(ICON_EXPAND_MORE.codepoint).sense(egui::Sense::click()))
                .on_hover_text("Expand scope")
                .clicked()
            {
                self.collapsed_scopes.remove(&scope_id);
            }
            ui.label(egui::RichText::new(scope.name.clone()).strong());
            let n = scope.trace_order.len();
            ui.weak(format!("({n} {})", if n == 1 { "trace" } else { "traces" }));
        });

        let dragging = global_dragging.as_ref();
        let drag_active = dragging.is_some();
        if let Some(payload) = Self::render_drop_slot(
            ui,
            ("collapsed_scope", scope_id),
            dragging,
            drag_active,
            "Drop traces — added to end",
        ) {
            let refs = payload.trace_refs();
            if let Some(src) = payload.origin_scope_id {
                if src != scope_id {
                    resp.moved_from_scope = Some((src, payload.source_removal_trace_refs()));
                }
            }
            scope.assign_new_traces(refs, traces_collection);
            *global_dragging = None;
            selection.clear();
            resp.scope_changed = true;
        }
        resp
    }

    /// Render a complete scope assignment block: header/settings + either trace list (time) or
    /// X/Y pairing UI (XY).
    pub fn render_scope_assignment(
        &mut self,
        ui: &mut Ui,
        args: ScopeAssignmentArgs<'_>,
    ) -> ScopeSettingsResponse {
        let ScopeAssignmentArgs {
            scope,
            can_remove_scope,
            pending,
            global_dragging,
            traces_collection,
            look_editor_out,
            xy_pair_look_editor_out,
            selection,
        } = args;

        if self.collapsed_scopes.contains(&scope.id) {
            return self.render_collapsed_scope(
                ui,
                scope,
                global_dragging,
                traces_collection,
                selection,
            );
        }

        let mut resp = self.render_scope_settings(ui, scope, can_remove_scope, pending);
        let mut scope_changed = false;

        if resp.recolor_requested {
            traces_collection.recolor_by_order(&scope.trace_order);
        }

        if resp.sort_requested {
            if resp.sort_ascending {
                scope.trace_order.sort_by(|a, b| a.0.cmp(&b.0));
            } else {
                scope.trace_order.sort_by(|a, b| b.0.cmp(&a.0));
            }
            if scope.scope_type == ScopeType::XYScope {
                scope.rebuild_xy_pairs_from_trace_order(traces_collection);
            }
            scope_changed = true;
        }

        if resp.type_changed {
            match scope.scope_type {
                ScopeType::XYScope => {
                    scope.rebuild_xy_pairs_from_trace_order(traces_collection);
                }
                ScopeType::TimeScope => {
                    scope.rebuild_trace_order_from_xy_pairs();
                }
                ScopeType::XYZScope | ScopeType::XYTimeScope => {
                    scope.enforce_xy_time_axis();
                }
            }
            Self::reorder_trace_order_pairs_first(scope);
        }

        match scope.scope_type {
            ScopeType::TimeScope => {
                // Remember the sane (non-inflated) width for the XY pin below.
                self.last_time_scope_width
                    .insert(scope.id, ui.available_width());

                let mut tmp: Vec<Option<TraceRef>> =
                    scope.trace_order.iter().cloned().map(Some).collect();

                let mut open_editor_idx = usize::MAX;

                let (changed, dropped) = Self::render_trace_list(
                    ui,
                    TraceListArgs {
                        id_salt: ("time_scope", scope.id),
                        title: "Trace",
                        global_dragging,
                        origin_scope_id: Some(scope.id),
                        traces_collection,
                        traces: &mut tmp,
                        time_colors: Some(&mut scope.time_colors),
                        empty_label: "Drop trace here",
                        preserve_slots: false,
                        open_look_editor: Some(&mut open_editor_idx),
                        selection,
                        list_key: TraceListKey::ScopeTraces(scope.id),
                    },
                );

                if open_editor_idx != usize::MAX {
                    if let Some(Some(tr)) = tmp.get(open_editor_idx) {
                        *xy_pair_look_editor_out = None;
                        *look_editor_out = Some(tr.clone());
                    }
                }

                if changed {
                    scope.trace_order = tmp.into_iter().flatten().collect();
                }
                scope_changed |= changed;

                if let Some(dropped) = dropped {
                    if let Some(src) = dropped.1.origin_scope_id {
                        if src != scope.id {
                            resp.moved_from_scope =
                                Some((src, dropped.1.source_removal_trace_refs()));
                        }
                    }
                }
            }
            ScopeType::XYScope => {
                // Pin to the width last recorded in time mode (falling back
                // to the current width, and only ever shrinking): the row
                // widths below derive from `available_width`, so an unclamped
                // value would feed back into itself and grow the panel
                // unbounded.
                let target_w = self
                    .last_time_scope_width
                    .get(&scope.id)
                    .copied()
                    .unwrap_or_else(|| ui.available_width())
                    .min(ui.available_width());
                self.last_time_scope_width.insert(scope.id, target_w);

                // Auto-pair declared vector/matrix group elements:
                // x[i] × y[i] for consecutive groups in this scope.
                let auto_pairable = {
                    let mut bases: Vec<&TraceRef> = Vec::new();
                    for name in &scope.trace_order {
                        if let Some(g) = traces_collection.vectors.group_of(name) {
                            if !bases.contains(&&g.base) {
                                bases.push(&g.base);
                            }
                        }
                    }
                    bases.len() >= 2
                };
                if auto_pairable
                    && ui
                        .button("Auto-pair vectors")
                        .on_hover_text(
                            "Pair x[i] × y[i] for declared vector/matrix groups in this scope",
                        )
                        .clicked()
                {
                    scope.auto_pair_vector_elements(traces_collection);
                    scope_changed = true;
                }

                // Merged pair list: one row per XY pair; reorder and multi-drag
                // move whole pairs (members + pair look travel together).
                let mut open_editor_idx = usize::MAX;
                let (changed, dropped) = Self::render_pair_list(
                    ui,
                    ("xy_scope", scope.id),
                    global_dragging,
                    scope.id,
                    traces_collection,
                    &mut scope.xy_pairs,
                    selection,
                    TraceListKey::ScopePairs(scope.id),
                    &mut open_editor_idx,
                    target_w,
                );
                scope_changed |= changed;

                if open_editor_idx != usize::MAX {
                    *look_editor_out = None;
                    *xy_pair_look_editor_out = Some((scope.id, open_editor_idx));
                }

                if let Some(dropped) = dropped {
                    if let Some(src) = dropped.1.origin_scope_id {
                        if src != scope.id {
                            resp.moved_from_scope =
                                Some((src, dropped.1.source_removal_trace_refs()));
                        }
                    }
                }
            }
            ScopeType::XYZScope | ScopeType::XYTimeScope => {
                scope.enforce_xy_time_axis();
                // Pin the four-column trace grid the same way as the XY pair
                // list so cell widths cannot feed back into sidebar width.
                let target_w = self
                    .last_time_scope_width
                    .get(&scope.id)
                    .copied()
                    .unwrap_or_else(|| ui.available_width())
                    .min(ui.available_width());
                self.last_time_scope_width.insert(scope.id, target_w);
                let mut xyz_dropped = None;
                ui.allocate_ui(egui::vec2(target_w, 0.0), |ui| {
                    ui.set_width(target_w);
                    xyz_dropped = Self::render_xyz_scope_editor(
                        ui,
                        scope,
                        traces_collection,
                        global_dragging,
                        &mut scope_changed,
                    );
                });
                if let Some((_, dropped)) = xyz_dropped {
                    if let Some(src) = dropped.origin_scope_id {
                        if src != scope.id {
                            resp.moved_from_scope =
                                Some((src, dropped.source_removal_trace_refs()));
                        }
                    }
                    selection.clear();
                }
            }
        }

        resp.scope_changed = scope_changed;
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tref(name: &str) -> TraceRef {
        TraceRef(name.to_string())
    }

    fn trace_payload(names: &[&str]) -> DragPayload {
        DragPayload {
            items: names.iter().map(|n| DragItem::Trace(tref(n))).collect(),
            origin_scope_id: None,
        }
    }

    #[test]
    fn pair_drop_alternates_traces_into_xy_cells() {
        // A flat selection forms an explicit pair from the target cell, then defaults further traces to independent-x Y rows.
        let mut pairs = Vec::new();
        let traces = TracesCollection::default();
        ScopeSettingsUiPanel::apply_pair_drop(
            &mut pairs,
            0,
            PairCell::X,
            &trace_payload(&["a", "b", "c", "d"]),
            &traces,
        );
        assert_eq!(
            pairs
                .iter()
                .map(|(x, y, _, _)| (x.clone(), y.clone()))
                .collect::<Vec<_>>(),
            vec![
                (Some(tref("a")), Some(tref("b"))),
                (None, Some(tref("c"))),
                (None, Some(tref("d"))),
            ]
        );
    }

    #[test]
    fn pair_drop_on_y_cell_starts_alternation_on_y() {
        // Dropping onto a Y cell fills that cell first; following traces default to independent-x Y rows.
        let mut pairs = vec![(
            Some(tref("x0")),
            None,
            TraceLook::default(),
            Color3DSource::Fixed,
        )];
        let traces = TracesCollection::default();
        ScopeSettingsUiPanel::apply_pair_drop(
            &mut pairs,
            0,
            PairCell::Y,
            &trace_payload(&["a", "b", "c"]),
            &traces,
        );
        assert_eq!(pairs[0].0, Some(tref("x0")));
        assert_eq!(pairs[0].1, Some(tref("a")));
        assert_eq!(pairs[1].0, None);
        assert_eq!(pairs[1].1, Some(tref("b")));
        assert_eq!(pairs[2].0, None);
        assert_eq!(pairs[2].1, Some(tref("c")));
    }

    #[test]
    fn pair_drop_moves_existing_members() {
        // Dropping a trace already in another row clears it there (move).
        let mut pairs = vec![
            (
                Some(tref("a")),
                Some(tref("b")),
                TraceLook::default(),
                Color3DSource::Fixed,
            ),
            (
                Some(tref("c")),
                Some(tref("d")),
                TraceLook::default(),
                Color3DSource::Fixed,
            ),
        ];
        let traces = TracesCollection::default();
        ScopeSettingsUiPanel::apply_pair_drop(
            &mut pairs,
            0,
            PairCell::X,
            &trace_payload(&["c"]),
            &traces,
        );
        assert_eq!(pairs[0].0, Some(tref("c")));
        assert_eq!(pairs[0].1, Some(tref("b")));
        // Row 1 lost its only... c moved out; d remains.
        assert_eq!(pairs[1].0, None);
        assert_eq!(pairs[1].1, Some(tref("d")));
    }

    #[test]
    fn xyz_group_payload_source_removal_includes_group_base() {
        let payload = DragPayload {
            items: vec![DragItem::TraceGroup {
                base: tref("sig"),
                shape: VectorShape::Vector(2),
                elements: vec![tref("sig[0]"), tref("sig[1]")],
            }],
            origin_scope_id: Some(1),
        };
        let refs = payload.source_removal_trace_refs();
        assert!(refs.contains(&tref("sig")));
        assert!(refs.contains(&tref("sig[0]")));
        assert!(refs.contains(&tref("sig[1]")));
    }

    #[test]
    fn xyz_drop_fills_xyz_then_optional_color_and_next_row() {
        let mut series = Vec::new();
        let traces = TracesCollection::default();
        ScopeSettingsUiPanel::apply_xyz_drop(
            &mut series,
            0,
            XyzCell::X,
            &trace_payload(&["x", "y", "z", "c", "x2"]),
            &traces,
            false,
        );

        assert_eq!(series.len(), 2);
        assert!(matches!(&series[0].x, Axis3DSource::Trace(t) if t == &tref("x")));
        assert!(matches!(&series[0].y, Axis3DSource::Trace(t) if t == &tref("y")));
        assert!(matches!(&series[0].z, Axis3DSource::Trace(t) if t == &tref("z")));
        assert!(matches!(&series[0].color, Color3DSource::Trace(t) if t == &tref("c")));
        assert!(matches!(&series[1].x, Axis3DSource::Trace(t) if t == &tref("x2")));
        assert!(matches!(series[1].color, Color3DSource::Fixed));
    }

    #[test]
    fn xy_time_drop_skips_fixed_x_and_cycles_yz_color() {
        let mut series = Vec::new();
        let traces = TracesCollection::default();
        ScopeSettingsUiPanel::apply_xyz_drop(
            &mut series,
            0,
            XyzCell::X,
            &trace_payload(&["y", "z", "c", "y2"]),
            &traces,
            true,
        );

        assert_eq!(series.len(), 2);
        assert!(matches!(series[0].x, Axis3DSource::Time));
        assert!(matches!(&series[0].y, Axis3DSource::Trace(t) if t == &tref("y")));
        assert!(matches!(&series[0].z, Axis3DSource::Trace(t) if t == &tref("z")));
        assert!(matches!(&series[0].color, Color3DSource::Trace(t) if t == &tref("c")));
        assert!(matches!(series[1].x, Axis3DSource::Time));
        assert!(matches!(&series[1].y, Axis3DSource::Trace(t) if t == &tref("y2")));
    }

    #[test]
    fn xyz_drop_on_color_cell_is_optional_and_continues_on_next_row() {
        let mut series = vec![XyzSeriesBinding::default()];
        let traces = TracesCollection::default();
        ScopeSettingsUiPanel::apply_xyz_drop(
            &mut series,
            0,
            XyzCell::Color,
            &trace_payload(&["c", "x"]),
            &traces,
            false,
        );

        assert!(matches!(series[0].x, Axis3DSource::None));
        assert!(matches!(&series[0].color, Color3DSource::Trace(t) if t == &tref("c")));
        assert!(matches!(&series[1].x, Axis3DSource::Trace(t) if t == &tref("x")));
    }

    #[test]
    fn xyz_color_drop_preserves_geometry_role() {
        let mut series = vec![
            XyzSeriesBinding::xyz_traces("a", "b", "c"),
            XyzSeriesBinding::xyz_traces("x", "y", "z"),
        ];
        let traces = TracesCollection::default();
        ScopeSettingsUiPanel::apply_xyz_drop(
            &mut series,
            0,
            XyzCell::Color,
            &trace_payload(&["x"]),
            &traces,
            false,
        );

        assert!(matches!(&series[0].color, Color3DSource::Trace(t) if t == &tref("x")));
        assert!(matches!(&series[1].x, Axis3DSource::Trace(t) if t == &tref("x")));
        assert!(matches!(&series[1].y, Axis3DSource::Trace(t) if t == &tref("y")));
    }

    #[test]
    fn grouped_reorder_places_contiguous_selection_before_and_after_target() {
        let before: Vec<Option<TraceRef>> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|name| Some(tref(name)))
            .collect();
        let is_moved = |slot: &Option<TraceRef>| {
            slot.as_ref()
                .is_some_and(|trace| trace == &tref("a") || trace == &tref("b"))
        };

        let mut rows = before.clone();
        ScopeSettingsUiPanel::reorder_grouped_rows(&mut rows, &before, 3, false, is_moved);
        assert_eq!(
            rows,
            ["c", "a", "b", "d", "e"]
                .iter()
                .map(|name| Some(tref(name)))
                .collect::<Vec<_>>()
        );

        let mut rows = before.clone();
        ScopeSettingsUiPanel::reorder_grouped_rows(&mut rows, &before, 3, true, is_moved);
        assert_eq!(
            rows,
            ["c", "d", "a", "b", "e"]
                .iter()
                .map(|name| Some(tref(name)))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn grouped_reorder_preserves_empty_slots_and_pair_rows() {
        // Slotted time rows keep holes as holes while the moved group becomes contiguous.
        let before: Vec<Option<TraceRef>> =
            vec![Some(tref("a")), None, Some(tref("b")), Some(tref("c"))];
        let mut rows = before.clone();
        let is_moved = |slot: &Option<TraceRef>| {
            slot.as_ref()
                .is_some_and(|trace| trace == &tref("a") || trace == &tref("b"))
        };
        ScopeSettingsUiPanel::reorder_grouped_rows(&mut rows, &before, 3, true, is_moved);
        assert_eq!(
            rows,
            vec![None, Some(tref("c")), Some(tref("a")), Some(tref("b"))]
        );

        // Pair rows use the same helper with whole-row identity.
        let pair = |x: &str, y: &str| (Some(tref(x)), Some(tref(y)), TraceLook::default());
        let before_pairs = vec![pair("x0", "y0"), pair("x1", "y1"), pair("x2", "y2")];
        let mut rows = before_pairs.clone();
        let is_moved_pair = |p: &(Option<TraceRef>, Option<TraceRef>, TraceLook)| {
            p.0.as_ref() == Some(&tref("x0")) || p.0.as_ref() == Some(&tref("x2"))
        };
        ScopeSettingsUiPanel::reorder_grouped_rows(
            &mut rows,
            &before_pairs,
            1,
            true,
            is_moved_pair,
        );
        let members =
            |p: &(Option<TraceRef>, Option<TraceRef>, TraceLook)| (p.0.clone(), p.1.clone());
        assert_eq!(members(&rows[0]), (Some(tref("x1")), Some(tref("y1"))));
        assert_eq!(members(&rows[1]), (Some(tref("x0")), Some(tref("y0"))));
        assert_eq!(members(&rows[2]), (Some(tref("x2")), Some(tref("y2"))));
    }

    #[test]
    fn shift_select_range_spans_anchor_to_click() {
        let key = TraceListKey::Table;
        let ordered = ["a", "b", "c", "d"]
            .iter()
            .map(|n| tref(n))
            .collect::<Vec<_>>();
        let set = |names: &[&str]| -> HashSet<TraceRef> { names.iter().map(|n| tref(n)).collect() };
        let mut sel = TraceSelection::default();
        // Plain click selects one row and anchors the range.
        sel.click(key, tref("b"));
        assert_eq!(sel.traces, set(&["b"]));
        // Shift-click a distant row selects the whole range.
        sel.select_range(key, &tref("d"), &ordered, false);
        assert_eq!(sel.traces, set(&["b", "c", "d"]));
        // Shift-click backwards from a new anchor.
        sel.click(key, tref("c"));
        sel.select_range(key, &tref("a"), &ordered, false);
        assert_eq!(sel.traces, set(&["a", "b", "c"]));
        // Ctrl-click toggles without moving the range.
        sel.toggle(key, tref("d"));
        assert_eq!(sel.traces, set(&["a", "b", "c", "d"]));
        // Ctrl+Shift-click adds the range to the selection.
        sel.select_range(key, &tref("b"), &ordered, true);
        assert_eq!(sel.traces, set(&["a", "b", "c", "d"]));
    }
    #[test]
    fn xyz_color_assignment_does_not_clear_geometry_binding() {
        let mut series = vec![XyzSeriesBinding {
            z: Axis3DSource::Trace(tref("z")),
            ..Default::default()
        }];
        let traces = TracesCollection::default();
        ScopeSettingsUiPanel::apply_xyz_drop(
            &mut series,
            0,
            XyzCell::Color,
            &trace_payload(&["z"]),
            &traces,
            false,
        );

        assert!(matches!(&series[0].z, Axis3DSource::Trace(t) if t == &tref("z")));
        assert!(matches!(&series[0].color, Color3DSource::Trace(t) if t == &tref("z")));
    }
}
