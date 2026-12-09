//! Custom scrollable legend overlay for scopes.
//!
//! egui_plot's built-in legend cannot scroll and its internal item list is not
//! public, so liveplot renders its own legend on top of the plot frame and
//! communicates with the plot purely through `PlotMemory`
//! (`hidden_items` / `hovered_legend_item`), which egui_plot applies during
//! the next `Plot::show`.

use egui::epaint::CircleShape;
use egui::{
    pos2, vec2, Align, Align2, Color32, Frame, Layout, PointerButton, Rect, Response, Sense,
    Shadow, Shape, TextStyle, Ui, UiBuilder,
};

use crate::data::scope::{LegendPosition, ScopeData};
use crate::data::traces::TraceRef;

/// One row in the scope legend overlay.
#[derive(Clone, Debug)]
pub struct LegendEntryData {
    /// Canonical plot item id — must match the `.id()` of the drawn item(s) so
    /// `PlotMemory::hidden_items` and `hovered_legend_item` apply to them.
    pub id: egui_plot::ItemId,
    /// Label displayed in the legend (may differ from the canonical item id,
    /// e.g. display aliases or appended info text).
    pub label: String,
    /// Color of the swatch. `Color32::TRANSPARENT` renders with the default
    /// text color, mirroring egui_plot's color-conflict fallback.
    pub color: Color32,
    /// For vector/matrix group header rows: the item ids of every element
    /// trace the row controls. Empty for ordinary entries. A group row is
    /// checked only when *all* members are visible; unchecking hides every
    /// member.
    pub member_ids: Vec<egui_plot::ItemId>,
    /// For member rows folded under a group header: the header's synthetic
    /// item id. `None` for top-level entries. Member rows only render while
    /// the header is expanded; their own id still drives hide/show.
    pub parent: Option<egui_plot::ItemId>,
}

/// Fold declared vector/matrix group elements into tree entries.
///
/// For every declared group with ≥2 element entries in `entries`, a header
/// row (`base (shape)`) is inserted at the position of the first member,
/// followed by the member rows themselves — each marked with `parent` set
/// to the header's synthetic id so the renderer can collapse/indent them.
/// The header's `member_ids` drive bulk hide/show in
/// [`render_scope_legend`]. Groups with fewer than two members present are
/// left untouched so single elements keep their own row.
pub fn group_vector_legend_entries(
    entries: &mut Vec<LegendEntryData>,
    vectors: &crate::data::vector::VectorRegistry,
) {
    use std::collections::{HashMap, HashSet};

    // entry index → declaring group base (only canonical element entries
    // match — element item ids are `trace_item_id(name)`).
    let mut base_of: Vec<Option<crate::data::traces::TraceRef>> =
        Vec::with_capacity(entries.len());
    let mut any = false;
    for e in entries.iter() {
        let mut found = None;
        for g in vectors.groups() {
            for el in &g.elements {
                if e.id == trace_item_id(el) {
                    found = Some(g.base.clone());
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        if found.is_some() {
            any = true;
        }
        base_of.push(found);
    }
    if !any {
        return;
    }
    let mut member_ids: HashMap<crate::data::traces::TraceRef, Vec<egui_plot::ItemId>> =
        HashMap::new();
    let mut member_idx: HashMap<crate::data::traces::TraceRef, Vec<usize>> = HashMap::new();
    for (i, (e, b)) in entries.iter().zip(&base_of).enumerate() {
        if let Some(b) = b {
            member_ids.entry(b.clone()).or_default().push(e.id);
            member_idx.entry(b.clone()).or_default().push(i);
        }
    }
    member_ids.retain(|_, v| v.len() >= 2);
    member_idx.retain(|b, _| member_ids.contains_key(b));
    if member_ids.is_empty() {
        return;
    }
    let src: Vec<LegendEntryData> = std::mem::take(entries);
    let mut out = Vec::with_capacity(src.len());
    let mut emitted: HashSet<crate::data::traces::TraceRef> = HashSet::new();
    for (i, e) in src.iter().enumerate() {
        match &base_of[i] {
            Some(base) if member_ids.contains_key(base) => {
                if emitted.insert(base.clone()) {
                    let header_id =
                        egui_plot::ItemId::new(("liveplot_vec_group", &base.0));
                    let label = vectors
                        .group(base)
                        .map(|g| format!("{} ({})", base.0, g.shape.label()))
                        .unwrap_or_else(|| {
                            format!("{} ({})", base.0, member_ids[base].len())
                        });
                    out.push(LegendEntryData {
                        id: header_id,
                        label,
                        color: e.color,
                        member_ids: member_ids[base].clone(),
                        parent: None,
                    });
                    for &mi in &member_idx[base] {
                        let mut m = src[mi].clone();
                        m.parent = Some(header_id);
                        out.push(m);
                    }
                }
                // Member rows are emitted with the header — skip the
                // original slot.
            }
            _ => out.push(e.clone()),
        }
    }
    *entries = out;
}

/// Item ids a legend entry controls — the member ids for group rows,
/// otherwise just the entry's own id.
pub fn entry_item_ids(entry: &LegendEntryData) -> Vec<egui_plot::ItemId> {
    if entry.member_ids.is_empty() {
        vec![entry.id]
    } else {
        entry.member_ids.clone()
    }
}

/// Right-click isolate: hide every legend entry except `hovered_id`, or
/// clear `hidden` entirely when only that entry is currently visible.
/// Group headers keep their member rows visible; member rows isolate
/// individually.
pub fn isolate_legend_entry<S: std::hash::BuildHasher>(
    entries: &[LegendEntryData],
    hovered_id: egui_plot::ItemId,
    hidden: &mut std::collections::HashSet<egui_plot::ItemId, S>,
) {
    let hovered_idx = entries.iter().position(|e| e.id == hovered_id);
    // A hovered group header keeps its member rows; a hovered member row
    // is just itself.
    let is_kept = |i: usize, e: &LegendEntryData| {
        Some(i) == hovered_idx || e.parent == Some(hovered_id)
    };
    // Ids allowed to stay visible: the hovered entry's controlled ids plus
    // the kept member rows' own ids.
    let mut keep: std::collections::HashSet<egui_plot::ItemId> =
        std::collections::HashSet::new();
    if let Some(i) = hovered_idx {
        keep.extend(entry_item_ids(&entries[i]));
    }
    for e in entries.iter().filter(|e| e.parent == Some(hovered_id)) {
        keep.extend(entry_item_ids(e));
    }
    let is_isolated = entries.iter().enumerate().all(|(i, e)| {
        is_kept(i, e)
            || entry_item_ids(e)
                .iter()
                .all(|id| hidden.contains(id) || keep.contains(id))
    });
    hidden.clear();
    if !is_isolated {
        for (i, e) in entries.iter().enumerate() {
            if is_kept(i, e) {
                continue;
            }
            for id in entry_item_ids(e) {
                if !keep.contains(&id) {
                    hidden.insert(id);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Canonical plot item ids.
//
// Item ids must not depend on display labels so that `hidden_items` survives
// legend-label changes (info text toggle, display aliases).
// ---------------------------------------------------------------------------

/// Item id for a single (time-scope) trace. Matches `PlotItemBase::new`'s
/// `ItemId::new(&name)` so explicitly setting it is a no-op for `Line`, but is
/// required for additional items like `Points` (whose default id would be the
/// legend label).
pub fn trace_item_id(name: &TraceRef) -> egui_plot::ItemId {
    egui_plot::ItemId::new(&name.0)
}

/// Item id shared by the line/points of an XY pair.
pub fn xy_pair_item_id(x: &TraceRef, y: &TraceRef) -> egui_plot::ItemId {
    egui_plot::ItemId::new(("liveplot_xy_pair", &x.0, &y.0))
}

/// Item id for one streamed XYZ series row. XYZ legend state is stored on the
/// series itself (`visible`); the index only needs to make rows unique within
/// one legend frame.
pub fn xyz_series_item_id(index: usize) -> egui_plot::ItemId {
    egui_plot::ItemId::new(("liveplot_xyz_series", index))
}

/// Item id for one XYZ math-surface row. As with series rows, visibility is
/// authoritative on the surface definition.
pub fn xyz_surface_item_id(index: usize) -> egui_plot::ItemId {
    egui_plot::ItemId::new(("liveplot_xyz_surface", index))
}

/// Item id shared by all items of a threshold definition.
pub fn threshold_item_id(name: &str) -> egui_plot::ItemId {
    egui_plot::ItemId::new(("liveplot_threshold", name))
}

/// Item id shared by all items of a trigger.
pub fn trigger_item_id(name: &str) -> egui_plot::ItemId {
    egui_plot::ItemId::new(("liveplot_trigger", name))
}

/// Item id shared by all items of a measurement.
pub fn measurement_item_id(name: &str) -> egui_plot::ItemId {
    egui_plot::ItemId::new(("liveplot_measurement", name))
}

/// Item id shared by all items of a marker.
pub fn marker_item_id(name: &str) -> egui_plot::ItemId {
    egui_plot::ItemId::new(("liveplot_marker", name))
}

/// Apply a trace-visibility request to every scope's `PlotMemory`.
///
/// `ScopePanel::update_data` derives `TraceLook::visible` from the legend's
/// `hidden_items` each frame, so toggling `tr.look.visible` alone is silently
/// reverted on the next render. Writing through `hidden_items` makes external
/// (controller-driven) visibility changes behave exactly like legend clicks —
/// including the struck-through styling in the legend itself.
pub fn set_trace_hidden_in_scope_memories(
    ctx: &egui::Context,
    scope_data: &mut Vec<&mut ScopeData>,
    name: &TraceRef,
    hidden: bool,
) {
    let item_id = trace_item_id(name);
    for scope in scope_data.iter_mut() {
        if let Some(plot_id) = scope.plot_id {
            if let Some(mut mem) = egui_plot::PlotMemory::load(ctx, plot_id) {
                if hidden {
                    mem.hidden_items.insert(item_id);
                } else {
                    mem.hidden_items.remove(&item_id);
                }
                mem.store(ctx, plot_id);
            }
        }
    }
}

/// Outcome of a legend render pass; the caller applies it to `PlotMemory`.
#[derive(Debug, Default)]
pub struct ScopeLegendResult {
    /// Ids of unchecked entries → `PlotMemory::hidden_items`.
    pub hidden_items: Vec<egui_plot::ItemId>,
    /// Entry under the pointer → `PlotMemory::hovered_legend_item`.
    pub hovered_item: Option<egui_plot::ItemId>,
    /// Rect actually covered by the legend — lets the plot ignore pointer/scroll
    /// input that lands on the legend instead of the axes.
    pub rect: Option<Rect>,
}

/// Render the scope legend as an overlay on `frame` (the plot's transform
/// frame). `is_hidden` reports whether an item id is currently in
/// `PlotMemory::hidden_items`. `salt` (e.g. the scope id) keeps per-scope
/// scroll state distinct.
///
/// Returns `None` when there is nothing to show.
pub fn render_scope_legend(
    ui: &mut Ui,
    frame: Rect,
    position: LegendPosition,
    entries: &[LegendEntryData],
    salt: usize,
    is_hidden: impl Fn(&egui_plot::ItemId) -> bool,
) -> Option<ScopeLegendResult> {
    if entries.is_empty() {
        return None;
    }

    let cross_align = match position {
        LegendPosition::LeftTop | LegendPosition::LeftBottom => Align::LEFT,
        LegendPosition::RightTop | LegendPosition::RightBottom => Align::RIGHT,
    };
    // Corner anchoring is handled explicitly via `anchored_rect` below; the
    // layout itself must stay top-down because `ScrollArea` lays out its
    // content from the top of its (top-anchored) clip rect.
    let layout = Layout::top_down(cross_align);
    let anchor = match position {
        LegendPosition::LeftTop => Align2::LEFT_TOP,
        LegendPosition::RightTop => Align2::RIGHT_TOP,
        LegendPosition::LeftBottom => Align2::LEFT_BOTTOM,
        LegendPosition::RightBottom => Align2::RIGHT_BOTTOM,
    };

    let legend_rect = frame.shrink(4.0);
    let max_height = (legend_rect.height() - 16.0).max(24.0);
    let max_width = (legend_rect.width() * 0.75).max(40.0);

    // Tree expansion state: collapsed group-header ids, kept in egui temp
    // data keyed by the scope salt. Groups default to expanded. Member
    // rows render only while their header is expanded; group headers get
    // a chevron showing the expansion state.
    let collapsed_key =
        egui::Id::unique(("liveplot_legend_collapsed", salt));
    let mut collapsed: std::collections::HashSet<egui_plot::ItemId> = ui
        .ctx()
        .data_mut(|d| {
            d.get_temp::<std::collections::HashSet<egui_plot::ItemId>>(collapsed_key)
                .unwrap_or_default()
        });

    // Group rows are checked only while every member id is visible.
    let mut checked: Vec<bool> = entries
        .iter()
        .map(|e| {
            if e.member_ids.is_empty() {
                !is_hidden(&e.id)
            } else {
                e.member_ids.iter().all(|id| !is_hidden(id))
            }
        })
        .collect();
    let mut result = ScopeLegendResult::default();

    // Same look as egui_plot's LegendWidget (alpha background, window stroke).
    let background = Frame {
        inner_margin: vec2(8.0, 4.0).into(),
        corner_radius: ui.style().visuals.window_corner_radius,
        shadow: Shadow::NONE,
        fill: ui.style().visuals.extreme_bg_color,
        stroke: ui.style().visuals.window_stroke(),
        ..Default::default()
    }
    .multiply_with_opacity(0.75);

    // `ScrollArea` anchors its rect at `available_rect_before_wrap().min` and
    // ignores the layout's cross-alignment, so for right/bottom positions the
    // frame would stretch over the whole plot. Measure the content in an
    // invisible pass, then render inside a `max_rect` anchored at the corner.
    // The measure pass must use left alignment: with a right-aligned layout
    // the frame's `min_rect` would span from the left-anchored scroll area to
    // the right-aligned seed point and measure the full plot width.
    let mut measure_ui = ui.new_child(
        UiBuilder::new()
            .id_salt(("scope_legend_measure", salt))
            .max_rect(legend_rect)
            .layout(Layout::top_down(Align::LEFT))
            .invisible(),
    );
    let measured_size = background
        .show(&mut measure_ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("liveplot_scope_legend_measure")
                .auto_shrink([true, true])
                .max_height(max_height)
                .max_width(max_width)
                .show(ui, |ui| {
                    ui.set_max_width(max_width);
                    let font_id = TextStyle::Body.resolve(ui.style());
                    for entry in entries {
                        if entry.parent.is_some_and(|p| collapsed.contains(&p)) {
                            continue;
                        }
                        legend_entry_ui(
                            ui,
                            &entry.label,
                            entry.color,
                            true,
                            &font_id,
                            entry.parent.is_some(),
                            (!entry.member_ids.is_empty())
                                .then(|| !collapsed.contains(&entry.id)),
                        );
                    }
                });
        })
        .response
        .rect
        .size();

    let anchored_rect = anchor.anchor_size(anchor.pos_in_rect(&legend_rect), measured_size);
    let mut legend_ui = ui.new_child(
        UiBuilder::new()
            .id_salt(("scope_legend", salt))
            .max_rect(anchored_rect)
            .layout(layout),
    );

    let frame_resp = background.show(&mut legend_ui, |ui| {
        // The point of this custom legend: scroll when the entries exceed the
        // plot height instead of overflowing the scope.
        egui::ScrollArea::vertical()
            .id_salt("liveplot_scope_legend")
            .auto_shrink([true, true])
            .max_height(max_height)
            .max_width(max_width)
            .show(ui, |ui| {
                ui.set_max_width(max_width);
                let font_id = TextStyle::Body.resolve(ui.style());
                let mut focus: Option<usize> = None;
                for (i, entry) in entries.iter().enumerate() {
                    if entry.parent.is_some_and(|p| collapsed.contains(&p)) {
                        continue;
                    }
                    let is_group = !entry.member_ids.is_empty();
                    let (response, chev_zone) = legend_entry_ui(
                        ui,
                        &entry.label,
                        entry.color,
                        checked[i],
                        &font_id,
                        entry.parent.is_some(),
                        is_group.then(|| !collapsed.contains(&entry.id)),
                    );
                    if response.hovered() {
                        result.hovered_item = Some(entry.id);
                    }
                    if response.clicked_by(PointerButton::Primary) {
                        // The outer ~14px strip is the expand/collapse
                        // chevron on group headers; the rest toggles
                        // visibility (all members for a header).
                        let pos = response
                            .interact_pointer_pos()
                            .or_else(|| ui.input(|inp| inp.pointer.interact_pos()));
                        let on_chevron = chev_zone
                            .zip(pos)
                            .is_some_and(|(z, p)| z.contains(p));
                        if on_chevron {
                            if !collapsed.remove(&entry.id) {
                                collapsed.insert(entry.id);
                            }
                        } else {
                            checked[i] = !checked[i];
                            if is_group {
                                for (j, e2) in entries.iter().enumerate() {
                                    if e2.parent == Some(entry.id) {
                                        checked[j] = checked[i];
                                    }
                                }
                            }
                        }
                    }
                    // Alt-click isolates one entry (same as egui_plot).
                    if response.clicked() && ui.input(|r| r.modifiers.alt) {
                        focus = Some(i);
                    }
                }
                if let Some(fi) = focus {
                    // Isolating a group header keeps its member rows;
                    // other entries hide. If only the focus entry (plus
                    // its children) is visible, re-show everything.
                    let fid = entries[fi].id;
                    let keep = |i: usize| {
                        i == fi || entries[i].parent == Some(fid)
                    };
                    let only_visible = entries
                        .iter()
                        .enumerate()
                        .all(|(i, _)| keep(i) || !checked[i]);
                    for (i, c) in checked.iter_mut().enumerate() {
                        *c = only_visible || keep(i);
                    }
                }
            });
    });
    result.rect = Some(frame_resp.response.rect);

    // Persist expansion state for next frame.
    ui.ctx()
        .data_mut(|d| d.insert_temp(collapsed_key, collapsed));

    // Unchecked leaf rows hide their item id. Group headers emit nothing:
    // their member rows carry the per-element hidden state (a header click
    // propagates to every member's `checked`), so partial visibility
    // survives across frames.
    result.hidden_items = entries
        .iter()
        .zip(checked.iter())
        .flat_map(|(e, c)| {
            if *c || !e.member_ids.is_empty() {
                Vec::new()
            } else {
                vec![e.id]
            }
        })
        .collect();
    Some(result)
}

/// Single legend row: optional tree chevron, color dot + label, styled
/// like egui_plot's `LegendEntry`. `indent` shifts the content inwards for
/// member rows; `chevron = Some(expanded)` draws the expand triangle on
/// group headers and reserves its click zone (returned as the second tuple
/// element, `None` for non-header rows).
fn legend_entry_ui(
    ui: &mut Ui,
    label: &str,
    color: Color32,
    checked: bool,
    font_id: &egui::FontId,
    indent: bool,
    chevron: Option<bool>,
) -> (Response, Option<Rect>) {
    let galley =
        ui.fonts_mut(|f| f.layout_delayed_color(label.to_owned(), font_id.clone(), f32::INFINITY));

    let icon_size = galley.size().y;
    let icon_spacing = icon_size / 5.0;
    let extra = (indent as u32 + chevron.is_some() as u32) as f32 * 14.0;
    let total_extra = vec2(icon_size + icon_spacing + extra, 0.0);
    let desired_size = total_extra + galley.size();

    let (rect, response) = ui.allocate_exact_size(desired_size, Sense::click());

    let visuals = ui.style().interact(&response);
    let label_on_the_left = ui.layout().horizontal_placement() == Align::RIGHT;

    let (icon_position_x, text_position_x, chev_zone) = if label_on_the_left {
        let right = rect.right() - extra;
        let icon_x = right - icon_size / 2.0;
        let text_x = icon_x - icon_size / 2.0 - icon_spacing - galley.size().x;
        let zone = chevron.map(|_| {
            Rect::from_min_max(pos2(rect.right() - 14.0, rect.top()), rect.max)
        });
        (icon_x, text_x, zone)
    } else {
        let left = rect.left() + extra;
        let icon_x = left + icon_size / 2.0;
        let text_x = left + icon_size + icon_spacing;
        let zone = chevron.map(|_| {
            Rect::from_min_max(rect.min, pos2(rect.left() + 14.0, rect.bottom()))
        });
        (icon_x, text_x, zone)
    };
    let icon_position = pos2(icon_position_x, rect.center().y);
    let icon_rect = Rect::from_center_size(icon_position, vec2(icon_size, icon_size));

    let painter = ui.painter();

    painter.add(CircleShape {
        center: icon_rect.center(),
        radius: icon_size * 0.35,
        fill: visuals.bg_fill,
        stroke: visuals.bg_stroke,
    });

    if checked {
        let fill = if color == Color32::TRANSPARENT {
            ui.visuals().noninteractive().fg_stroke.color
        } else {
            color
        };
        painter.add(Shape::circle_filled(
            icon_rect.center(),
            icon_size * 0.25,
            fill,
        ));
    }

    if let (Some(expanded), Some(zone)) = (chevron, chev_zone) {
        // Small filled triangle: right when collapsed, down when expanded.
        let cx = zone.center().x;
        let cy = zone.center().y;
        let tri = if expanded {
            vec![
                pos2(cx - 4.0, cy - 2.0),
                pos2(cx + 4.0, cy - 2.0),
                pos2(cx, cy + 3.0),
            ]
        } else {
            vec![
                pos2(cx - 3.0, cy - 4.0),
                pos2(cx - 3.0, cy + 4.0),
                pos2(cx + 4.0, cy),
            ]
        };
        painter.add(Shape::convex_polygon(
            tri,
            visuals.text_color(),
            egui::Stroke::NONE,
        ));
    }

    let text_position = pos2(text_position_x, rect.center().y - 0.5 * galley.size().y);
    painter.galley(text_position, galley, visuals.text_color());

    (response, chev_zone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::vector::{VectorRegistry, VectorShape};

    fn entry(name: &str) -> LegendEntryData {
        LegendEntryData {
            id: trace_item_id(&TraceRef::new(name)),
            label: name.to_string(),
            color: Color32::WHITE,
            member_ids: Vec::new(),
            parent: None,
        }
    }

    #[test]
    fn group_rows_fold_elements_into_tree() {
        let mut vectors = VectorRegistry::default();
        vectors.declare("pos", VectorShape::Vector(3));
        vectors.declare("m", VectorShape::Matrix { rows: 2, cols: 2 });

        let mut entries = vec![
            entry("plain"),
            entry("pos[0]"),
            entry("pos[1]"),
            entry("pos[2]"),
            entry("m[0,0]"),
            entry("m[0,1]"),
            entry("m[1,0]"),
            entry("m[1,1]"),
            entry("other"),
        ];
        group_vector_legend_entries(&mut entries, &vectors);

        let labels: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "plain",
                "pos (3)",
                "pos[0]",
                "pos[1]",
                "pos[2]",
                "m (2×2)",
                "m[0,0]",
                "m[0,1]",
                "m[1,0]",
                "m[1,1]",
                "other",
            ]
        );
        // Headers carry member_ids; member rows point back via parent.
        assert_eq!(entries[1].member_ids.len(), 3);
        assert_eq!(entries[5].member_ids.len(), 4);
        let pos_header = entries[1].id;
        for m in &entries[2..5] {
            assert_eq!(m.parent, Some(pos_header));
            assert!(m.member_ids.is_empty());
        }
        assert!(entries[1]
            .member_ids
            .contains(&trace_item_id(&TraceRef::new("pos[0]"))));
        assert!(entries.iter().all(|e| e.parent.is_none() || e.parent == Some(pos_header) || e.parent == Some(entries[5].id)));
    }

    #[test]
    fn group_rows_skip_single_member_and_xy_pairs() {
        let mut vectors = VectorRegistry::default();
        vectors.declare("solo", VectorShape::Vector(3));
        // Only one element has an entry → no header.
        let mut entries = vec![entry("plain"), entry("solo[0]")];
        group_vector_legend_entries(&mut entries, &vectors);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| e.member_ids.is_empty() && e.parent.is_none()));

        // Undeclared names and pair ids never fold.
        let vectors = VectorRegistry::default();
        let mut entries = vec![entry("a[0]"), entry("a[1]")];
        group_vector_legend_entries(&mut entries, &vectors);
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn isolate_toggles_group_members() {
        let mut vectors = VectorRegistry::default();
        vectors.declare("pos", VectorShape::Vector(2));
        let mut entries = vec![entry("plain"), entry("pos[0]"), entry("pos[1]")];
        group_vector_legend_entries(&mut entries, &vectors);
        // plain, header, pos[0], pos[1]
        assert_eq!(entries.len(), 4);
        let group_id = entries[1].id;

        let mut hidden = std::collections::HashSet::new();
        // Isolate the group → plain's id hidden, members visible.
        isolate_legend_entry(&entries, group_id, &mut hidden);
        assert!(hidden.contains(&trace_item_id(&TraceRef::new("plain"))));
        assert!(!hidden.contains(&trace_item_id(&TraceRef::new("pos[0]"))));
        assert!(!hidden.contains(&trace_item_id(&TraceRef::new("pos[1]"))));

        // Isolate again → everything cleared.
        isolate_legend_entry(&entries, group_id, &mut hidden);
        assert!(hidden.is_empty());
    }

    #[test]
    fn isolate_member_row_hides_siblings() {
        let mut vectors = VectorRegistry::default();
        vectors.declare("pos", VectorShape::Vector(3));
        let mut entries = vec![entry("plain"), entry("pos[0]"), entry("pos[1]"), entry("pos[2]")];
        group_vector_legend_entries(&mut entries, &vectors);
        // Isolate member pos[1] → only it stays visible.
        let member_id = entries[3].id; // pos[1] member row
        let mut hidden = std::collections::HashSet::new();
        isolate_legend_entry(&entries, member_id, &mut hidden);
        assert!(hidden.contains(&trace_item_id(&TraceRef::new("plain"))));
        assert!(!hidden.contains(&trace_item_id(&TraceRef::new("pos[1]"))));
        assert!(hidden.contains(&trace_item_id(&TraceRef::new("pos[0]"))));
        assert!(hidden.contains(&trace_item_id(&TraceRef::new("pos[2]"))));
        // Toggle again → cleared.
        isolate_legend_entry(&entries, member_id, &mut hidden);
        assert!(hidden.is_empty());
    }
}
