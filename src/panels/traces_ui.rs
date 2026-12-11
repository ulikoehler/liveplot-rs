use super::panel_trait::{Panel, PanelState};
use crate::data::scope::ScopeType;
use crate::data::{data::LivePlotData, traces::TraceRef};
use eframe::egui;
use egui::{Color32, Id, Ui};
use crate::icons::{
    ICON_ADD, ICON_CALL_SPLIT, ICON_CLOSE, ICON_DELETE_SWEEP, ICON_DRAG_INDICATOR,
    ICON_EXPAND_LESS, ICON_EXPAND_MORE, ICON_PALETTE, ICON_STYLE, ICON_TRENDING_UP,
    ICON_VISIBILITY, ICON_VISIBILITY_OFF,
};
use egui_table::{HeaderRow as EgHeaderRow, Table, TableDelegate};

use super::scope_settings_ui::{
    DragItem, DragPayload, ScopeAssignmentArgs, ScopeSettingsUiPanel, TraceListKey, TraceSelection,
};
use super::trace_look_ui::render_trace_look_editor_inner;

fn trace_tooltip(name: &TraceRef, info: &str) -> String {
    if info.trim().is_empty() {
        name.0.clone()
    } else {
        format!("{}\n{}", name.0, info)
    }
}

pub struct TracesPanel {
    pub state: PanelState,
    pub look_editor_trace: Option<TraceRef>,
    pub look_editor_xy_pair: Option<(usize, usize)>,
    /// Group whose style editor is open in the bottom panel — edits apply
    /// to every arrived element of the group.
    pub look_editor_group: Option<TraceRef>,
    /// Scratch look edited while `look_editor_group` is open; copied into
    /// every element each frame so the editor stays authoritative.
    group_look_scratch: Option<crate::data::trace_look::TraceLook>,
    /// Traces targeted by the multi-select style editor (opened via the
    /// scope-list style button while several traces are selected).
    /// Empty = closed.
    pub look_editor_multi: Vec<TraceRef>,
    /// Scratch look for `look_editor_multi`, fanned out to all targets.
    multi_look_scratch: Option<crate::data::trace_look::TraceLook>,
    /// Previous frame's `look_editor_trace` target — used to detect a
    /// freshly opened editor so a multi-selection can claim it.
    look_editor_prev_target: Option<TraceRef>,
    /// Collapsed vector/matrix group bases (default: expanded).
    pub collapsed_groups: std::collections::HashSet<TraceRef>,
    /// Open "split to scopes" dialog state (`None` = closed).
    split_dialog: Option<SplitDialogState>,
    pub hover_trace: Option<Vec<TraceRef>>,
    pub dragging_trace: Option<DragPayload>,
    /// Ctrl/Shift multi-selection shared between the table and scope lists.
    pub selection: TraceSelection,

    scope_settings_ui: ScopeSettingsUiPanel,
}

/// State of the floating "Split vector scopes" dialog.
struct SplitDialogState {
    /// Bases selected for splitting (scope *i* gets element *i* of each).
    bases: Vec<TraceRef>,
    layout: crate::data::data::SplitLayout,
    remove_from_original: bool,
}

impl Default for TracesPanel {
    fn default() -> Self {
        Self {
            state: PanelState::new("Traces", ICON_TRENDING_UP.codepoint),
            look_editor_trace: None,
            look_editor_xy_pair: None,
            look_editor_group: None,
            group_look_scratch: None,
            look_editor_multi: Vec::new(),
            multi_look_scratch: None,
            look_editor_prev_target: None,
            collapsed_groups: std::collections::HashSet::new(),
            split_dialog: None,
            hover_trace: None,
            dragging_trace: None,
            selection: TraceSelection::default(),

            scope_settings_ui: ScopeSettingsUiPanel::default(),
        }
    }
}

impl Panel for TracesPanel {
    fn state(&self) -> &PanelState {
        &self.state
    }
    fn state_mut(&mut self) -> &mut PanelState {
        &mut self.state
    }

    fn hotkey_name(&self) -> Option<crate::data::hotkeys::HotkeyName> {
        Some(crate::data::hotkeys::HotkeyName::Traces)
    }

    fn render_menu(
        &mut self,
        ui: &mut egui::Ui,
        data: &mut LivePlotData<'_>,
        collapsed: bool,
        tooltip: &str,
    ) {
        let label = if collapsed {
            self.icon_only()
                .map(|s| s.to_string())
                .unwrap_or_else(|| self.title().to_string())
        } else {
            self.title_and_icon()
        };
        let menu_cfg = egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let mr = egui::containers::menu::MenuButton::new(label)
            .config(menu_cfg)
            .ui(ui, |ui| {
                // Show Traces: open the Traces panel and focus dock
                if ui.button("Show Traces").clicked() {
                    let st = self.state_mut();
                    st.visible = true;
                    st.request_focus = true;
                    ui.close();
                }

                ui.separator();

                // Data Points slider (mirror of panel control)
                ui.horizontal(|ui| {
                    ui.label("Data Points:");
                    ui.add(egui::Slider::new(
                        &mut data.traces.max_points,
                        data.traces.points_bounds.0..=data.traces.points_bounds.1,
                    ));
                });

                // Max Age slider (time-based pruning)
                ui.horizontal(|ui| {
                    ui.label("Max Age:");
                    ui.add(
                        egui::Slider::new(
                            &mut data.traces.max_age_secs,
                            data.traces.max_age_bounds.0..=data.traces.max_age_bounds.1,
                        )
                        .suffix(" s")
                        .text("0 = disabled"),
                    );
                });

                ui.separator();

                if ui
                    .button(format!("{} Clear All", ICON_DELETE_SWEEP.codepoint))
                    .clicked()
                {
                    data.traces.clear_all();
                    ui.close();
                }
            });
        if !tooltip.is_empty() {
            mr.0.on_hover_text(tooltip);
        }
    }

    fn render_panel(&mut self, ui: &mut Ui, data: &mut LivePlotData<'_>) {
        if data.scope_data.is_empty() {
            ui.label("No scopes available.");
            return;
        }

        // Prune selections of traces that no longer exist.
        let valid: std::collections::HashSet<TraceRef> =
            data.traces.all_trace_names().into_iter().collect();
        self.selection.retain(&valid);

        // Esc releases the multi-selection and aborts an in-progress drag.
        if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            self.dragging_trace = None;
            self.selection.clear();
        }

        // Render the trace look editor in a bottom panel so it stays visible
        // without scrolling.
        let has_editor = self.look_editor_trace.is_some()
            || self.look_editor_xy_pair.is_some()
            || self.look_editor_group.is_some()
            || !self.look_editor_multi.is_empty();
        if has_editor {
            egui::Panel::bottom("traces_look_editor_panel")
                .default_size(180.0)
                .min_size(120.0)
                .max_size(ui.available_height() * 0.45)
                .resizable(true)
                .show(ui, |ui| {
                    if let Some(base) = self.look_editor_group.clone() {
                        // Group style editor: the scratch look is
                        // authoritative — every edit is mirrored into all
                        // arrived elements immediately.
                        let elements = data
                            .traces
                            .vectors
                            .group(&base)
                            .map(|g| g.elements.clone())
                            .unwrap_or_default();
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.strong(format!("Group Style: {}", base));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button(format!(
                                                "{} Close",
                                                ICON_CLOSE.codepoint
                                            ))
                                            .clicked()
                                        {
                                            self.look_editor_group = None;
                                            self.group_look_scratch = None;
                                        }
                                    },
                                );
                            });
                            ui.separator();
                            if let Some(scratch) = self.group_look_scratch.as_mut() {
                                #[cfg(feature = "volcano")]
                                let volcano = data
                                    .scope_data
                                    .iter()
                                    .find(|s| {
                                        elements.iter().any(|e| s.trace_order.contains(e))
                                    })
                                    .is_some_and(|s| s.volcano_enabled);
                                #[cfg(not(feature = "volcano"))]
                                let volcano = false;
                                render_trace_look_editor_inner(scratch, ui, true, volcano);
                                for el in &elements {
                                    if let Some(tr) = data.traces.get_trace_mut(el) {
                                        tr.look = scratch.clone();
                                    }
                                }
                            } else {
                                // Seed the scratch from the first arrived
                                // element so the group keeps its look.
                                if let Some(first) = elements
                                    .iter()
                                    .find_map(|el| data.traces.get_trace(el))
                                {
                                    self.group_look_scratch = Some(first.look.clone());
                                } else {
                                    self.look_editor_group = None;
                                }
                            }
                        });
                    } else if !self.look_editor_multi.is_empty() {
                        // Multi-select style editor: the scratch look is
                        // authoritative — every edit fans out to all
                        // selected traces (same pattern as the group
                        // editor).
                        self.look_editor_multi
                            .retain(|t| data.traces.contains_key(t));
                        if self.look_editor_multi.is_empty() {
                            self.multi_look_scratch = None;
                        } else {
                            egui::Frame::group(ui.style()).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.strong(format!(
                                        "Style: {} traces",
                                        self.look_editor_multi.len()
                                    ));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .small_button(format!(
                                                    "{} Close",
                                                    ICON_CLOSE.codepoint
                                                ))
                                                .clicked()
                                            {
                                                self.look_editor_multi.clear();
                                                self.multi_look_scratch = None;
                                            }
                                        },
                                    );
                                });
                                ui.separator();
                                #[cfg(feature = "volcano")]
                                let volcano = data
                                    .scope_data
                                    .iter()
                                    .any(|s| {
                                        self.look_editor_multi
                                            .iter()
                                            .any(|t| s.trace_order.contains(t))
                                            && s.volcano_enabled
                                    });
                                #[cfg(not(feature = "volcano"))]
                                let volcano = false;
                                if let Some(scratch) = self.multi_look_scratch.as_mut() {
                                    render_trace_look_editor_inner(
                                        scratch, ui, true, volcano,
                                    );
                                    for t in self.look_editor_multi.clone() {
                                        if let Some(tr) =
                                            data.traces.get_trace_mut(&t)
                                        {
                                            tr.look = scratch.clone();
                                        }
                                    }
                                } else if let Some(first) = self
                                    .look_editor_multi
                                    .iter()
                                    .find_map(|t| data.traces.get_trace(t))
                                {
                                    self.multi_look_scratch = Some(first.look.clone());
                                }
                            });
                        }
                    } else if let Some(tn) = self.look_editor_trace.clone() {
                        self.look_editor_xy_pair = None;
                        if let Some(tr) = data.traces.get_trace_mut(&tn) {
                            egui::Frame::group(ui.style()).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.strong(format!("Style: {}", tn));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .small_button(format!(
                                                    "{} Close",
                                                    ICON_CLOSE.codepoint
                                                ))
                                                .clicked()
                                            {
                                                self.look_editor_trace = None;
                                            }
                                        },
                                    );
                                });
                                ui.separator();
                                #[cfg(feature = "volcano")]
                                let volcano = data
                                    .scope_data
                                    .iter()
                                    .find(|s| s.trace_order.contains(&tn))
                                    .is_some_and(|s| s.volcano_enabled);
                                #[cfg(not(feature = "volcano"))]
                                let volcano = false;
                                render_trace_look_editor_inner(&mut tr.look, ui, true, volcano);
                            });
                        } else {
                            ui.label("Trace not found.");
                            self.look_editor_trace = None;
                        }
                    } else if let Some((scope_id, pair_idx)) = self.look_editor_xy_pair {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.strong(format!("XY Pair Style: #{}", pair_idx + 1));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button(format!("{} Close", ICON_CLOSE.codepoint))
                                            .clicked()
                                        {
                                            self.look_editor_xy_pair = None;
                                        }
                                    },
                                );
                            });
                            ui.separator();

                            if let Some(scope) =
                                data.scope_data.iter_mut().find(|s| s.id == scope_id)
                            {
                                #[cfg(feature = "volcano")]
                                let volcano = scope.volcano_enabled;
                                #[cfg(not(feature = "volcano"))]
                                let volcano = false;
                                if let Some((_x, _y, look)) = scope.xy_pairs.get_mut(pair_idx) {
                                    render_trace_look_editor_inner(look, ui, true, volcano);
                                } else {
                                    ui.label("XY pair not found.");
                                }
                            } else {
                                ui.label("Scope not found.");
                            }
                        });
                    }
                });
        }

        egui::ScrollArea::vertical()
            .id_salt("traces_panel_scroll")
            .show(ui, |ui| {
                self.render_scope_assignments(ui, data);
                ui.separator();

                ui.label("Data Points:");
                ui.add(egui::Slider::new(
                    &mut data.traces.max_points,
                    data.traces.points_bounds.0..=data.traces.points_bounds.1,
                ));

                ui.label("Max Age:");
                ui.add(
                    egui::Slider::new(
                        &mut data.traces.max_age_secs,
                        data.traces.max_age_bounds.0..=data.traces.max_age_bounds.1,
                    )
                    .suffix(" s")
                    .text("0 = disabled"),
                );

                ui.separator();

                self.hover_trace = None;

                #[derive(Clone)]
                enum RowKind {
                    /// Ordinary trace (or a `name[i]`-looking trace whose
                    /// base was never declared).
                    Plain,
                    /// Declared vector/matrix group header.
                    Group {
                        base: TraceRef,
                        shape: crate::data::vector::VectorShape,
                        /// Declared elements that currently exist.
                        arrived: Vec<TraceRef>,
                        total: usize,
                    },
                    /// Element row of a declared group (indented).
                    Element,
                }

                #[derive(Clone)]
                struct Row {
                    /// Trace name for Plain/Element rows, base name for Group.
                    name: TraceRef,
                    kind: RowKind,
                }

                // Build the row list: each declared group is a unit sorted
                // at its earliest arrived element; plain traces keep their
                // own creation order.
                let creation_index = |n: &TraceRef| {
                    data.traces
                        .get_trace(n)
                        .map(|t| t.creation_index)
                        .unwrap_or(usize::MAX)
                };
                let mut units: Vec<(usize, Vec<Row>)> = Vec::new();
                for g in data.traces.vectors.groups() {
                    let arrived: Vec<TraceRef> = g
                        .elements
                        .iter()
                        .filter(|e| data.traces.contains_key(e))
                        .cloned()
                        .collect();
                    let pos = arrived.iter().map(&creation_index).min().unwrap_or(usize::MAX);
                    let mut unit = vec![Row {
                        name: g.base.clone(),
                        kind: RowKind::Group {
                            base: g.base.clone(),
                            shape: g.shape,
                            arrived: arrived.clone(),
                            total: g.elements.len(),
                        },
                    }];
                    if !self.collapsed_groups.contains(&g.base) {
                        unit.extend(arrived.iter().map(|e| Row {
                            name: e.clone(),
                            kind: RowKind::Element,
                        }));
                    }
                    units.push((pos, unit));
                }
                for n in data.traces.all_trace_names() {
                    if data.traces.vectors.is_element(&n) {
                        continue;
                    }
                    let pos = creation_index(&n);
                    units.push((
                        pos,
                        vec![Row {
                            name: n,
                            kind: RowKind::Plain,
                        }],
                    ));
                }
                units.sort_by_key(|(pos, _)| *pos);
                let rows: Vec<Row> = units.into_iter().flat_map(|(_, u)| u).collect();

                /// Bulk action requested by a group header cell — applied
                /// after the table where `scope_data` is reachable.
                enum GroupAction {
                    SetHidden { elements: Vec<TraceRef>, hide: bool },
                    RequestSplit { base: TraceRef },
                }

                struct TracesDelegate<'a> {
                    traces: &'a mut crate::data::traces::TracesCollection,
                    hover_out: &'a mut Option<Vec<TraceRef>>,
                    look_toggle: &'a mut Option<TraceRef>,
                    look_group_toggle: &'a mut Option<TraceRef>,
                    drag_out: &'a mut Option<DragPayload>,
                    selection: &'a mut TraceSelection,
                    collapsed: &'a mut std::collections::HashSet<TraceRef>,
                    group_actions: &'a mut Vec<GroupAction>,
                    rows: Vec<Row>,
                }
                impl<'a> TracesDelegate<'a> {
                    /// Payload for dragging `name`: the whole selection (in row
                    /// order) when `name` is selected, else just `name`.
                    fn drag_items(&self, name: &TraceRef) -> Vec<DragItem> {
                        if !self.selection.traces.contains(name) {
                            return vec![DragItem::Trace(name.clone())];
                        }
                        let items: Vec<DragItem> = self
                            .rows
                            .iter()
                            .map(|r| &r.name)
                            .filter(|n| self.selection.traces.contains(*n))
                            .cloned()
                            .map(DragItem::Trace)
                            .collect();
                        if items.is_empty() {
                            vec![DragItem::Trace(name.clone())]
                        } else {
                            items
                        }
                    }

                    /// `[i]` / `[r,c]` suffix of an element name for the
                    /// indented display label.
                    fn element_suffix(name: &TraceRef) -> &str {
                        name.as_str()
                            .rfind('[')
                            .map(|i| &name.as_str()[i..])
                            .unwrap_or_else(|| name.as_str())
                    }
                }
                impl<'a> TableDelegate for TracesDelegate<'a> {
                    fn header_cell_ui(
                        &mut self,
                        ui: &mut egui::Ui,
                        cell: &egui_table::HeaderCellInfo,
                    ) {
                        let col = cell.col_range.start;
                        let text = match col {
                            0 => "",
                            1 => "",
                            2 => "Trace",
                            3 => "Offset",
                            4 => "Info",
                            _ => "",
                        };

                        // Center certain headers; keep Trace/Info left-aligned.
                        let centered_cols = [0usize, 1, 3];
                        if centered_cols.contains(&col) {
                            ui.with_layout(
                                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| {
                                    ui.strong(text);
                                },
                            );
                        } else {
                            ui.add_space(4.0);
                            ui.strong(text);
                        }
                    }
                    fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &egui_table::CellInfo) {
                        let row = cell.row_nr as usize;
                        let col = cell.col_nr;
                        if row >= self.rows.len() {
                            return;
                        }
                        let r = self.rows[row].clone();

                        // Group header rows render their own cells.
                        if let RowKind::Group {
                            base,
                            shape,
                            arrived,
                            total,
                        } = &r.kind
                        {
                            let base = base.clone();
                            let shape = *shape;
                            let arrived = arrived.clone();
                            let total = *total;
                            match col {
                                0 => {
                                    // Collapse arrow.
                                    ui.with_layout(
                                        egui::Layout::centered_and_justified(
                                            egui::Direction::LeftToRight,
                                        ),
                                        |ui| {
                                            let icon = if self.collapsed.contains(&base) {
                                                ICON_EXPAND_MORE
                                            } else {
                                                ICON_EXPAND_LESS
                                            };
                                            if ui
                                                .add(
                                                    egui::Label::new(icon.codepoint)
                                                        .sense(egui::Sense::click()),
                                                )
                                                .on_hover_text("Collapse / expand group")
                                                .clicked()
                                                && !self.collapsed.remove(&base) {
                                                    self.collapsed.insert(base.clone());
                                                }
                                        },
                                    );
                                }
                                1 => {}
                                2 => {
                                    ui.add_space(4.0);
                                    let label = if arrived.len() == total {
                                        format!("{} ({})", base, shape.label())
                                    } else {
                                        format!(
                                            "{} ({}, {}/{})",
                                            base,
                                            shape.label(),
                                            arrived.len(),
                                            total
                                        )
                                    };
                                    let resp = ui
                                        .add(
                                            egui::Label::new(label)
                                                .truncate()
                                                .show_tooltip_when_elided(true)
                                                .sense(egui::Sense::click_and_drag()),
                                        )
                                        .on_hover_text(format!(
                                            "{} — {}/{} elements. Click to collapse, drag to a scope, \
                                             ctrl+click to select all elements.",
                                            base,
                                            arrived.len(),
                                            total
                                        ));
                                    if resp.hovered() {
                                        *self.hover_out = Some(arrived.clone());
                                    }
                                    if resp.drag_started() || resp.dragged() {
                                        *self.drag_out = Some(DragPayload {
                                            items: vec![DragItem::TraceGroup {
                                                base: base.clone(),
                                                shape,
                                                elements: arrived.clone(),
                                            }],
                                            origin_scope_id: None,
                                        });
                                        ui.output_mut(|o| {
                                            o.cursor_icon = egui::CursorIcon::Grabbing
                                        });
                                    }
                                    if resp.clicked() {
                                        let mods = ui.input(|i| i.modifiers);
                                        if mods.command {
                                            // ctrl+click toggles whole-group selection.
                                            let all_sel = arrived.iter().all(|e| {
                                                self.selection.traces.contains(e)
                                            });
                                            if all_sel {
                                                for e in &arrived {
                                                    self.selection.traces.remove(e);
                                                }
                                            } else {
                                                for e in &arrived {
                                                    self.selection.traces.insert(e.clone());
                                                }
                                            }
                                        } else if !self.collapsed.remove(&base) {
                                            self.collapsed.insert(base.clone());
                                        }
                                    }
                                }
                                3 => {
                                    // Eye: hide/show all arrived elements.
                                    ui.with_layout(
                                        egui::Layout::centered_and_justified(
                                            egui::Direction::LeftToRight,
                                        ),
                                        |ui| {
                                            let any_visible = arrived.iter().any(|e| {
                                                self.traces
                                                    .get_trace(e)
                                                    .is_some_and(|t| t.look.visible)
                                            });
                                            let icon = if any_visible {
                                                ICON_VISIBILITY
                                            } else {
                                                ICON_VISIBILITY_OFF
                                            };
                                            if ui
                                                .add(
                                                    egui::Label::new(icon.codepoint)
                                                        .sense(egui::Sense::click()),
                                                )
                                                .on_hover_text(if any_visible {
                                                    "Hide all elements"
                                                } else {
                                                    "Show all elements"
                                                })
                                                .clicked()
                                            {
                                                self.group_actions.push(GroupAction::SetHidden {
                                                    elements: arrived.clone(),
                                                    hide: any_visible,
                                                });
                                            }
                                        },
                                    );
                                }
                                4 => {
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::Label::new(ICON_PALETTE.codepoint)
                                                    .sense(egui::Sense::click()),
                                            )
                                            .on_hover_text(
                                                "Recolor group elements over the active palette",
                                            )
                                            .clicked()
                                        {
                                            self.traces.recolor_group(&arrived);
                                        }
                                        if ui
                                            .add(
                                                egui::Label::new(ICON_STYLE.codepoint)
                                                    .sense(egui::Sense::click()),
                                            )
                                            .on_hover_text("Edit style for all elements")
                                            .clicked()
                                        {
                                            *self.look_group_toggle = Some(base.clone());
                                        }
                                        if ui
                                            .add(
                                                egui::Label::new(ICON_CALL_SPLIT.codepoint)
                                                    .sense(egui::Sense::click()),
                                            )
                                            .on_hover_text(
                                                "Split elements into per-element scopes…",
                                            )
                                            .clicked()
                                        {
                                            self.group_actions.push(GroupAction::RequestSplit {
                                                base: base.clone(),
                                            });
                                        }
                                    });
                                }
                                _ => {}
                            }
                            return;
                        }

                        // Precomputed here so the cell closures don't need to
                        // borrow `self` for `drag_items` (which would conflict
                        // with the mutable `drag_out`/`hover_out` captures).
                        let drag_items = self.drag_items(&r.name);

                        // Highlight the whole row when it is part of the
                        // multi-selection.
                        if self.selection.traces.contains(&r.name) {
                            ui.painter().rect_filled(
                                ui.max_rect(),
                                egui::CornerRadius::ZERO,
                                ui.visuals().selection.bg_fill.linear_multiply(0.25),
                            );
                        }

                        match col {
                            0 => {
                                // Drag handle centered.
                                ui.with_layout(
                                    egui::Layout::centered_and_justified(
                                        egui::Direction::LeftToRight,
                                    ),
                                    |ui| {
                                        let resp = ui
                                            .add(
                                                egui::Label::new(ICON_DRAG_INDICATOR)
                                                    .sense(egui::Sense::click_and_drag()),
                                            )
                                            .on_hover_text("Drag into a scope / XY slot");

                                        if resp.hovered() {
                                            *self.hover_out = Some(vec![r.name.clone()]);
                                            ui.output_mut(|o| {
                                                o.cursor_icon = egui::CursorIcon::Grab
                                            });
                                        }
                                        if resp.drag_started() || resp.dragged() {
                                            *self.drag_out = Some(DragPayload {
                                                items: drag_items.clone(),
                                                origin_scope_id: None,
                                            });
                                            ui.output_mut(|o| {
                                                o.cursor_icon = egui::CursorIcon::Grabbing
                                            });
                                        }
                                    },
                                );
                            }
                            1 => {
                                // Color editor centered.
                                ui.with_layout(
                                    egui::Layout::centered_and_justified(
                                        egui::Direction::LeftToRight,
                                    ),
                                    |ui| {
                                        let cur = self
                                            .traces
                                            .get_trace(&r.name)
                                            .map(|tr| tr.look.color)
                                            .unwrap_or(Color32::WHITE);
                                        let mut c = cur;
                                        let resp = ui
                                            .color_edit_button_srgba(&mut c)
                                            .on_hover_text("Change trace color");
                                        if resp.hovered() {
                                            *self.hover_out = Some(vec![r.name.clone()]);
                                        }
                                        if resp.changed() {
                                            // Editing a selected row
                                            // recolors the whole selection.
                                            let targets: Vec<TraceRef> =
                                                if self.selection.traces.len() > 1
                                                    && self
                                                        .selection
                                                        .traces
                                                        .contains(&r.name)
                                                {
                                                    self.selection
                                                        .traces
                                                        .iter()
                                                        .cloned()
                                                        .collect()
                                                } else {
                                                    vec![r.name.clone()]
                                                };
                                            for t in targets {
                                                if let Some(tr) =
                                                    self.traces.get_trace_mut(&t)
                                                {
                                                    tr.look.color = c;
                                                }
                                            }
                                        }
                                    },
                                );
                            }
                            2 => {
                                ui.add_space(4.0);
                                let tooltip = self
                                    .traces
                                    .get_trace(&r.name)
                                    .map(|tr| trace_tooltip(&r.name, &tr.info))
                                    .unwrap_or_else(|| r.name.0.clone());
                                // Group elements show just their indented
                                // `[i]` / `[r,c]` suffix; the header carries
                                // the base name.
                                let label = match &r.kind {
                                    RowKind::Element => format!(
                                        "   {}",
                                        TracesDelegate::element_suffix(&r.name)
                                    ),
                                    _ => r.name.0.clone(),
                                };
                                let resp = ui
                                    .add(
                                        egui::Label::new(label)
                                            .truncate()
                                            .show_tooltip_when_elided(true)
                                            .sense(egui::Sense::click_and_drag()),
                                    )
                                    .on_hover_text(tooltip);
                                if resp.hovered() {
                                    *self.hover_out = Some(vec![r.name.clone()]);
                                }
                                if resp.drag_started() || resp.dragged() {
                                    *self.drag_out = Some(DragPayload {
                                        items: drag_items.clone(),
                                        origin_scope_id: None,
                                    });
                                    ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Grabbing);
                                }
                                if resp.clicked() {
                                    let mods = ui.input(|i| i.modifiers);
                                    if mods.shift {
                                        let ordered: Vec<TraceRef> =
                                            self.rows.iter().map(|r| r.name.clone()).collect();
                                        self.selection.select_range(
                                            TraceListKey::Table,
                                            &r.name,
                                            &ordered,
                                            mods.command,
                                        );
                                    } else if mods.command {
                                        self.selection.toggle(TraceListKey::Table, r.name.clone());
                                    } else {
                                        self.selection.click(TraceListKey::Table, r.name.clone());
                                        *self.look_toggle = Some(r.name.clone());
                                    }
                                }
                            }
                            3 => {
                                // Offset DragValue centered.
                                ui.with_layout(
                                    egui::Layout::centered_and_justified(
                                        egui::Direction::LeftToRight,
                                    ),
                                    |ui| {
                                        if let Some(tr) = self.traces.get_trace_mut(&r.name) {
                                            let mut off = tr.offset;
                                            let resp = ui.add(
                                                egui::DragValue::new(&mut off)
                                                    .speed(0.01)
                                                    .range(-1.0e12..=1.0e12),
                                            );
                                            if resp.hovered() {
                                                *self.hover_out = Some(vec![r.name.clone()]);
                                            }
                                            if resp.changed() {
                                                tr.offset = off;
                                            }
                                        }
                                    },
                                );
                            }
                            4 => {
                                ui.add_space(4.0);
                                if let Some(tr) = self.traces.get_trace(&r.name) {
                                    let text = tr.info.clone();
                                    let tooltip = trace_tooltip(&r.name, &text);
                                    let resp = ui
                                        .add(
                                            egui::Label::new(text.clone())
                                                .truncate()
                                                .show_tooltip_when_elided(true)
                                                .sense(egui::Sense::click()),
                                        )
                                        .on_hover_text(tooltip);
                                    if resp.hovered() {
                                        *self.hover_out = Some(vec![r.name.clone()]);
                                    }
                                    if resp.clicked() {
                                        ui.ctx().copy_text(text);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }

                // Auto-size columns, but constrain them with min/max ranges.
                // Columns: Drag, Color, Trace, Offset, Info.
                let cols = vec![
                    // Drag handle: very compact
                    egui_table::Column::new(18.0).range(egui::Rangef::new(18.0, 18.0)),
                    // Color editor: compact
                    egui_table::Column::new(28.0).range(egui::Rangef::new(22.0, 40.0)),
                    // Trace name: flexible
                    egui_table::Column::new(140.0).range(egui::Rangef::new(80.0, 320.0)),
                    // Offset: medium
                    egui_table::Column::new(50.0).range(egui::Rangef::new(50.0, 50.0)),
                    // Info: flexible (large max so the table can still fill wide panels)
                    egui_table::Column::new(200.0).range(egui::Rangef::new(100.0, 360.0)),
                ];
                // Compute a preferred height for the table; size it relative to available height
                let header_h = 24.0_f32;
                let row_h = 22.0_f32;
                let rows_len = rows.len() as f32;
                let editor_open = self.look_editor_trace.is_some()
                    || self.look_editor_xy_pair.is_some()
                    || self.look_editor_group.is_some()
                    || !self.look_editor_multi.is_empty();
                let preferred = header_h + row_h * rows_len + 8.0;
                let avail_h = ui.available_height();
                // With the editor placed below the table, give the table a larger share when open.
                let max_h = if editor_open {
                    (avail_h * 0.65).max(200.0)
                } else {
                    (avail_h * 0.85).max(200.0)
                };
                let table_h = preferred.clamp(120.0, max_h);

                // Draw the table first (style editor is rendered below).
                let rows_clone = rows.clone();
                {
                    let mut hover_tmp: Option<Vec<TraceRef>> = None;
                    let mut look_toggle_req: Option<TraceRef> = None;
                    let mut look_group_req: Option<TraceRef> = None;
                    let mut drag_from_table: Option<DragPayload> = None;
                    let mut group_actions: Vec<GroupAction> = Vec::new();
                    // Borrow traces mutably for the table drawing scope only.
                    let traces_ref = &mut *data.traces;
                    let mut delegate = TracesDelegate {
                        traces: traces_ref,
                        hover_out: &mut hover_tmp,
                        look_toggle: &mut look_toggle_req,
                        look_group_toggle: &mut look_group_req,
                        drag_out: &mut drag_from_table,
                        selection: &mut self.selection,
                        collapsed: &mut self.collapsed_groups,
                        group_actions: &mut group_actions,
                        rows: rows_clone,
                    };

                    let avail_w = ui.available_width();
                    let (rect, _resp) =
                        ui.allocate_exact_size(egui::vec2(avail_w, table_h), egui::Sense::hover());
                    let ui_builder = egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Min));
                    let mut table_ui = ui.new_child(ui_builder);

                    // Avoid text selection/marking during drag gestures inside the table.
                    table_ui.style_mut().interaction.selectable_labels = false;

                    Table::new()
                        .id_salt("traces_table")
                        .auto_size_mode(egui_table::AutoSizeMode::OnParentResize)
                        .num_rows(delegate.rows.len() as u64)
                        .columns(cols)
                        .headers(vec![EgHeaderRow::new(24.0)])
                        .show(&mut table_ui, &mut delegate);

                    // Write back hover and selection state after drawing table.
                    self.hover_trace = hover_tmp;
                    if let Some(dragged) = drag_from_table {
                        self.dragging_trace = Some(dragged);
                    }
                    if let Some(tn) = look_toggle_req {
                        if self.look_editor_trace.as_deref() == Some(tn.as_str()) {
                            self.look_editor_trace = None;
                        } else {
                            self.look_editor_trace = Some(tn);
                            self.look_editor_group = None;
                            self.group_look_scratch = None;
                            self.hover_trace = None;
                        }
                    }
                    if let Some(base) = look_group_req {
                        if self.look_editor_group.as_deref() == Some(base.as_str()) {
                            self.look_editor_group = None;
                            self.group_look_scratch = None;
                        } else {
                            self.look_editor_group = Some(base);
                            self.look_editor_trace = None;
                            self.look_editor_xy_pair = None;
                            self.group_look_scratch = None;
                            self.hover_trace = None;
                        }
                    }

                    // Apply bulk group actions — needs `scope_data`, which
                    // the delegate can't reach.
                    for action in group_actions {
                        match action {
                            GroupAction::SetHidden { elements, hide } => {
                                Self::set_group_hidden(ui.ctx(), data, &elements, hide);
                            }
                            GroupAction::RequestSplit { base } => {
                                self.split_dialog = Some(SplitDialogState {
                                    bases: vec![base],
                                    layout: crate::data::data::SplitLayout::Tabs,
                                    remove_from_original: false,
                                });
                            }
                        }
                    }
                }

                // Floating "Split vector scopes" dialog.
                let mut split_request: Option<crate::data::data::SplitVectorRequest> = None;
                let mut dialog_open = self.split_dialog.is_some();
                if let Some(dlg) = self.split_dialog.as_mut() {
                    let all_bases: Vec<TraceRef> = data
                        .traces
                        .vectors
                        .groups()
                        .map(|g| g.base.clone())
                        .collect();
                    egui::Window::new("Split vector scopes")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                        .show(ui.ctx(), |ui| {
                            ui.label("Scope i gets element i of each selected group:");
                            for base in &all_bases {
                                let mut checked = dlg.bases.contains(base);
                                if ui.checkbox(&mut checked, base.as_str()).changed() {
                                    if checked {
                                        dlg.bases.push(base.clone());
                                    } else {
                                        dlg.bases.retain(|b| b != base);
                                    }
                                }
                            }
                            ui.separator();
                            ui.horizontal(|ui| {
                                ui.label("Layout:");
                                ui.radio_value(
                                    &mut dlg.layout,
                                    crate::data::data::SplitLayout::Tabs,
                                    "Tabs",
                                );
                                ui.radio_value(
                                    &mut dlg.layout,
                                    crate::data::data::SplitLayout::Grid,
                                    "Grid",
                                );
                            });
                            ui.checkbox(
                                &mut dlg.remove_from_original,
                                "Remove elements from existing scopes",
                            );
                            ui.separator();
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(!dlg.bases.is_empty(), egui::Button::new("Split"))
                                    .clicked()
                                {
                                    split_request = Some(crate::data::data::SplitVectorRequest {
                                        bases: dlg.bases.clone(),
                                        layout: dlg.layout,
                                        remove_from_original: dlg.remove_from_original,
                                    });
                                }
                                if ui.button("Cancel").clicked() {
                                    dialog_open = false;
                                }
                            });
                        });
                }
                if let Some(req) = split_request {
                    data.pending_requests.split_vector = Some(req);
                    dialog_open = false;
                }
                if !dialog_open {
                    self.split_dialog = None;
                }

                // Drag preview for drags originating from the main traces list.
                if let Some(dragging) = self.dragging_trace.clone() {
                    // Store the active drag payload in egui's temp data so scope
                    // panels (rendered later in the central panel) can detect a
                    // drop on their plot area.
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(Id::unique("liveplot_active_trace_drag"), dragging.clone());
                    });

                    if let Some(pos) = ui.ctx().pointer_latest_pos() {
                        egui::Area::new(Id::unique((
                            "trace_drag_preview",
                            dragging.preview_label(),
                        )))
                        .order(egui::Order::Foreground)
                        .fixed_pos(pos + egui::vec2(16.0, 16.0))
                        .interactable(false)
                        .show(ui.ctx(), |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(ICON_DRAG_INDICATOR);
                                    ui.label(dragging.preview_label());
                                });
                            });
                        });
                    }
                } else {
                    // Drag was consumed (e.g. by a drop slot) or released —
                    // remove stale temp data so scope panels don't see it.
                    ui.ctx().data_mut(|d| {
                        d.remove::<DragPayload>(Id::unique("liveplot_active_trace_drag"));
                    });
                }

                if let Some(hover_trace) = self.hover_trace.clone() {
                    data.traces.hover_trace = Some(hover_trace);
                }

                // Releasing the pointer ends a drag (drop or abort) and
                // releases the multi-selection.  Runs after the drag-preview
                // block so the payload temp data still exists on the release
                // frame for scope plot-area drops rendered later this frame.
                if self.dragging_trace.is_some() && ui.ctx().input(|i| i.pointer.any_released()) {
                    self.dragging_trace = None;
                    self.selection.clear();
                }
            }); // end ScrollArea
    }

    fn settings_snapshot(&self, data: &LivePlotData<'_>) -> Option<String> {
        let mut trace_styles: Vec<crate::persistence::TraceStyleSerde> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for scope in data.scope_data.iter() {
            for name in scope.trace_order.iter() {
                if seen.insert(name.0.clone()) {
                    if let Some(tr) = data.traces.get_trace(name) {
                        trace_styles.push(crate::persistence::TraceStyleSerde {
                            name: name.0.clone(),
                            look: crate::persistence::TraceLookSerde::from(&tr.look),
                            offset: tr.offset,
                            display_name: tr.display_name.clone(),
                        });
                    }
                }
            }
        }
        let scope_orders: Vec<(usize, Vec<String>)> = data
            .scope_data
            .iter()
            .map(|s| (s.id, s.trace_order.iter().map(|t| t.0.clone()).collect()))
            .collect();
        let xy_pairs: Vec<(usize, Vec<crate::persistence::XYPairSerde>)> = data
            .scope_data
            .iter()
            .map(|s| {
                (
                    s.id,
                    s.xy_pairs
                        .iter()
                        .map(|(x, y, look)| crate::persistence::XYPairSerde {
                            x: x.as_ref().map(|t| t.0.clone()),
                            y: y.as_ref().map(|t| t.0.clone()),
                            look: crate::persistence::TraceLookSerde::from(look),
                        })
                        .collect(),
                )
            })
            .collect();
        let snap = (
            trace_styles,
            scope_orders,
            xy_pairs,
            data.traces.max_points,
            data.traces.max_age_secs,
        );
        serde_json::to_string(&snap).ok()
    }
}

impl TracesPanel {
    /// Hide/show every element of a group across all scopes — the same
    /// write path as a legend eye toggle (`PlotMemory.hidden_items` for
    /// egui + `legend_hidden_items` for volcano/observability).
    pub fn set_group_hidden(
        ctx: &egui::Context,
        data: &mut LivePlotData<'_>,
        elements: &[TraceRef],
        hide: bool,
    ) {
        for el in elements {
            crate::panels::scope_legend::set_trace_hidden_in_scope_memories(
                ctx,
                &mut data.scope_data,
                el,
                hide,
            );
            let item_id = crate::panels::scope_legend::trace_item_id(el);
            for scope in data.scope_data.iter_mut() {
                if hide {
                    scope.legend_hidden_items.insert(item_id);
                } else {
                    scope.legend_hidden_items.remove(&item_id);
                }
            }
        }
    }

    /// Collapse a vector/matrix group in the traces table.
    pub fn collapse_group(&mut self, base: &TraceRef) {
        self.collapsed_groups.insert(base.clone());
    }

    /// Expand a vector/matrix group in the traces table.
    pub fn expand_group(&mut self, base: &TraceRef) {
        self.collapsed_groups.remove(base);
    }

    fn render_scope_assignments(&mut self, ui: &mut Ui, data: &mut LivePlotData<'_>) {
        let can_remove_scope = data.scope_data.len() > 1;
        if ui
            .button(format!("{} Add scope", ICON_ADD.codepoint))
            .clicked()
        {
            data.pending_requests.add_scope = true;
        }
        ui.add_space(4.0);
        let mut moved: Vec<(usize, Vec<TraceRef>)> = Vec::new();
        for scope in data.scope_data.iter_mut() {
            ui.separator();
            ui.add_space(4.0);

            let settings_resp = self.scope_settings_ui.render_scope_assignment(
                ui,
                ScopeAssignmentArgs {
                    scope,
                    can_remove_scope,
                    pending: data.pending_requests,
                    global_dragging: &mut self.dragging_trace,
                    traces_collection: &mut *data.traces,
                    look_editor_out: &mut self.look_editor_trace,
                    xy_pair_look_editor_out: &mut self.look_editor_xy_pair,
                    selection: &mut self.selection,
                },
            );

            if let Some(m) = settings_resp.moved_from_scope {
                moved.push(m);
            }

            if settings_resp.type_changed {
                match scope.scope_type {
                    ScopeType::TimeScope => scope.fit_y_bounds(&*data.traces, false),
                    ScopeType::XYScope => scope.fit_bounds(&*data.traces, false),
                    ScopeType::XYZScope | ScopeType::XYTimeScope => scope.fit_xyz_view(),
                }
            }

            if settings_resp.type_changed || settings_resp.scope_changed {
                ui.ctx().request_repaint();
            }
        }

        // A style-editor request that lands on a selected row while a
        // multi-selection is active edits every selected trace. Only fires
        // on the frame the single-trace editor target changes, so an
        // already-open editor isn't hijacked by a later selection.
        let editor_just_opened = self.look_editor_trace.is_some()
            && self.look_editor_trace != self.look_editor_prev_target;
        self.look_editor_prev_target = self.look_editor_trace.clone();
        if editor_just_opened
            && self.look_editor_multi.is_empty()
            && self.selection.traces.len() > 1
            && self
                .look_editor_trace
                .as_ref()
                .is_some_and(|t| self.selection.traces.contains(t))
        {
            self.look_editor_multi = self.selection.traces.iter().cloned().collect();
            self.look_editor_trace = None;
            self.multi_look_scratch = None;
        }

        if !moved.is_empty() {
            for (src_id, traces) in moved {
                if let Some(src_scope) = data.scope_data.iter_mut().find(|s| s.id == src_id) {
                    for tr in traces {
                        src_scope.remove_trace(&tr);
                    }
                }
            }
            ui.ctx().request_repaint();
        }
    }
}
