//! Per-frame update logic for [`LivePlotPanel`].
//!
//! This module contains the methods that drive each frame of the LivePlot UI:
//!
//! * **[`update`](LivePlotPanel::update)** – the top-level entry point called every
//!   frame.  It ingests new data, renders the menu bar and side panels, and
//!   finally draws the central plot area with panel overlays.
//! * **[`update_embedded`](LivePlotPanel::update_embedded)** – convenience wrapper
//!   that additionally applies embedded controllers after the normal update.
//! * **[`update_data`](LivePlotPanel::update_data)** – the data-only pass that
//!   processes incoming [`PlotCommand`](crate::PlotCommand)s, refreshes every
//!   sub-panel, and evaluates threshold/trigger logic.
//! * **[`fit_all_bounds`](LivePlotPanel::fit_all_bounds)** – utility to reset all
//!   scope axes to fit the current data.

use eframe::egui;

use crate::data::data::LivePlotData;
use crate::data::data::ScreenshotRequest;
use crate::TraceRef;

use super::LivePlotPanel;

impl LivePlotPanel {
    fn screenshot_default_name(&self, multi_scope: bool) -> String {
        let prefix = if multi_scope { "scopes" } else { "scope" };
        format!(
            "{}_{:.0}.png",
            prefix,
            chrono::Local::now().timestamp_millis()
        )
    }

    fn sanitize_screenshot_name(name: &str) -> String {
        let sanitized: String = name
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        sanitized.trim_matches('_').to_string()
    }

    fn build_image_from_screenshot(image: &egui::ColorImage) -> image::RgbaImage {
        let [w, h] = image.resolution();
        let mut out = image::RgbaImage::new(w as u32, h as u32);
        for y in 0..h {
            for x in 0..w {
                let p = image.pixels()[y * w + x];
                out.put_pixel(
                    x as u32,
                    y as u32,
                    image::Rgba([p.r(), p.g(), p.b(), p.a()]),
                );
            }
        }
        out
    }

    fn handle_completed_screenshot(&mut self) {
        let Some(pending) = self.pending_screenshot_capture.clone() else {
            return;
        };
        let Some(image_arc) = self
            .screenshot_image_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        else {
            return;
        };
        self.pending_screenshot_capture = None;

        if pending.targets.is_empty() {
            return;
        }

        let viewport_image = Self::build_image_from_screenshot(&image_arc);
        let base_path = match pending.path.clone() {
            Some(path) => Some(path),
            None => rfd::FileDialog::new()
                .set_file_name(self.screenshot_default_name(pending.targets.len() > 1))
                .add_filter("PNG", &["png"])
                .save_file(),
        };
        let Some(base_path) = base_path else {
            return;
        };

        let ext = base_path
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| !ext.is_empty())
            .unwrap_or("png")
            .to_string();
        let stem = base_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .unwrap_or("screenshot")
            .to_string();
        let parent = base_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from("."));

        for (idx, target) in pending.targets.iter().enumerate() {
            let left = ((target.rect[0] - pending.content_origin[0]) * pending.pixels_per_point)
                .floor()
                .max(0.0) as u32;
            let top = ((target.rect[1] - pending.content_origin[1]) * pending.pixels_per_point)
                .floor()
                .max(0.0) as u32;
            let right = ((target.rect[2] - pending.content_origin[0]) * pending.pixels_per_point)
                .ceil()
                .min(viewport_image.width() as f32) as u32;
            let bottom = ((target.rect[3] - pending.content_origin[1]) * pending.pixels_per_point)
                .ceil()
                .min(viewport_image.height() as f32) as u32;
            if right <= left || bottom <= top {
                continue;
            }

            let cropped =
                image::imageops::crop_imm(&viewport_image, left, top, right - left, bottom - top)
                    .to_image();

            let output_path = if pending.targets.len() == 1 {
                base_path.clone()
            } else {
                let scope_name = Self::sanitize_screenshot_name(&target.scope_name);
                let suffix = if scope_name.is_empty() {
                    format!("scope_{}", target.scope_id + 1)
                } else {
                    scope_name
                };
                parent.join(format!("{stem}__{suffix}_{idx}.{ext}"))
            };

            match cropped.save(&output_path) {
                Ok(()) => {
                    if let Some(ctrl) = &self.event_ctrl {
                        let mut event =
                            crate::events::PlotEvent::new(crate::events::EventKind::SCREENSHOT);
                        event.export = Some(crate::events::ExportMeta {
                            format: "png".to_string(),
                            path: Some(output_path.to_string_lossy().to_string()),
                        });
                        ctrl.emit_filtered(event);
                    }
                }
                Err(err) => {
                    eprintln!("Failed to save scope screenshot: {err}");
                }
            }
        }
    }

    fn queue_screenshot_capture(&mut self, ctx: &egui::Context, request: ScreenshotRequest) {
        if self.pending_screenshot_capture.is_some() {
            self.pending_requests.screenshot = Some(request);
            return;
        }

        let expand_scope_rect =
            |rect: [f32; 4], show_x_axis_label: bool, show_y_axis_label: bool| {
                let mut out = rect;
                let x_pad = if show_y_axis_label { 56.0 } else { 28.0 };
                let y_pad = if show_x_axis_label { 44.0 } else { 20.0 };
                out[0] -= x_pad;
                out[1] -= 10.0;
                out[2] += 16.0;
                out[3] += y_pad;
                out
            };

        let targets = match request.target {
            crate::data::data::ScreenshotTarget::CenterPanel => {
                vec![super::ScreenshotCropTarget {
                    scope_id: usize::MAX,
                    scope_name: "center_panel".to_string(),
                    rect: self.last_widget_rect,
                }]
            }
            crate::data::data::ScreenshotTarget::ScopeRect {
                scope_id,
                scope_name,
                rect,
                show_x_axis_label,
                show_y_axis_label,
            } => {
                vec![super::ScreenshotCropTarget {
                    scope_id,
                    scope_name,
                    rect: expand_scope_rect(rect, show_x_axis_label, show_y_axis_label),
                }]
            }
            _ => self.liveplot_panel.screenshot_targets(&request.target),
        };
        if targets.is_empty() {
            return;
        }

        let content_rect = ctx.input(|i| i.content_rect());
        self.pending_screenshot_capture = Some(super::PendingScreenshotCapture {
            targets,
            path: request.path,
            pixels_per_point: ctx.pixels_per_point(),
            content_origin: [content_rect.left(), content_rect.top()],
        });
        let slot = self.screenshot_image_slot.clone();
        ctx.request_screenshot(move |image| {
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(image);
            }
        });
    }

    /// Main per-frame update: ingest data, render menu / side panels, then draw the plot.
    ///
    /// Call this from an egui `Ui` context each frame.  In standalone mode it is
    /// called by [`LivePlotApp::update`](super::LivePlotApp); in embedded mode the host
    /// application calls it directly (or via [`update_embedded`](Self::update_embedded)).
    pub fn update(&mut self, ui: &mut egui::Ui) {
        // Global hotkeys (panel toggles, pause, fit, …) live here so
        // embedded hosts get them too — previously only the standalone
        // `LivePlotApp` called `handle_hotkeys`, so embedded panels
        // silently ignored every binding.
        crate::data::hotkeys::handle_hotkeys(self, ui.ctx());

        // Use `push_id` to ensure that all widgets created by this panel instance
        // stay isolated from other panels (critical for embedded tile dashboards).
        ui.push_id(self.panel_id, |ui| {
            // ── Keyboard shortcuts for undo/redo (standalone mode only) ─────
            // Processed before any widgets are rendered so key events are
            // captured before they can be consumed by other widgets.
            if self.show_undo_redo_buttons {
                let ctx = ui.ctx();
                let wants_text_input = ctx.egui_wants_keyboard_input()
                    || ctx.input(|i| {
                        i.events.iter().any(|e| {
                            matches!(
                                e,
                                egui::Event::Text { .. }
                                    | egui::Event::Key {
                                        key: egui::Key::Tab,
                                        ..
                                    }
                            )
                        })
                    });
                if !wants_text_input {
                    let ctrl_z = ctx.input(|i| {
                        i.key_pressed(egui::Key::Z) && i.modifiers.ctrl && !i.modifiers.shift
                    });
                    let ctrl_y = ctx.input(|i| i.key_pressed(egui::Key::Y) && i.modifiers.ctrl);
                    let ctrl_shift_z = ctx.input(|i| {
                        i.key_pressed(egui::Key::Z) && i.modifiers.ctrl && i.modifiers.shift
                    });
                    if ctrl_z && self.undo_stack.can_undo() {
                        self.pending_undo = true;
                    }
                    if (ctrl_y || ctrl_shift_z) && self.undo_stack.can_redo() {
                        self.pending_redo = true;
                    }
                }
            }

            // ── Undo/redo processing (standalone mode) ───────────────────────
            if self.pending_undo {
                self.pending_undo = false;
                if let Some(entry) = self.undo_stack.pop_undo() {
                    // Capture current state as the redo entry.
                    let redo_state = self.build_state_snapshot();
                    self.suppress_undo = true;
                    self.apply_state_snapshot(&entry.old_state);
                    self.undo_stack.push_redo(crate::undo::LivePlotUndoEntry {
                        old_state: entry.old_state,
                        new_state: redo_state,
                        description: entry.description,
                    });
                    // Update last_settings_json so the next real change detects
                    // the correct baseline.  Also consume any stale flags set
                    // by panel rendering during the undo frame.
                    let after = self.build_state_snapshot();
                    if let Ok(json) = crate::persistence::state_to_json(&after) {
                        self.last_settings_json = Some(json);
                    }
                    self.liveplot_panel.take_settings_changed();
                    self.side_panels_changed = false;
                }
            }
            if self.pending_redo {
                self.pending_redo = false;
                if let Some(entry) = self.undo_stack.pop_redo() {
                    let undo_state = self.build_state_snapshot();
                    self.suppress_undo = true;
                    self.apply_state_snapshot(&entry.new_state);
                    self.undo_stack.push_undo(crate::undo::LivePlotUndoEntry {
                        old_state: undo_state,
                        new_state: entry.new_state,
                        description: entry.description,
                    });
                    // Update last_settings_json so the next real change detects
                    // the correct baseline.  Also consume any stale flags set
                    // by panel rendering during the redo frame.
                    let after = self.build_state_snapshot();
                    if let Ok(json) = crate::persistence::state_to_json(&after) {
                        self.last_settings_json = Some(json);
                    }
                    self.liveplot_panel.take_settings_changed();
                    self.side_panels_changed = false;
                }
            }

            // ── Capture whether we should check for undo changes ────────────
            // We only push undo entries when a setting actually changed, detected
            // via snapshot comparison in ScopePanel::render_controls.
            let check_undo = !self.suppress_undo;

            let widget_rect = ui.max_rect();
            self.last_widget_rect = [
                widget_rect.left(),
                widget_rect.top(),
                widget_rect.right(),
                widget_rect.bottom(),
            ];

            // Capture the full widget size BEFORE any layout (top bar, sidebars, etc.)
            // is applied.  This is the total area available to the entire plot widget
            // and is used for responsive min-width / min-height decisions.
            self.last_plot_size = widget_rect.size();

            self.update_data();
            self.handle_completed_screenshot();

            // Propagate the event controller to scope panels (handles new scopes too).
            self.liveplot_panel
                .set_event_controller(self.event_ctrl.clone());

            // Propagate the total widget size to every scope panel so their tick-label
            // hide decisions also use the complete widget dimensions.
            self.liveplot_panel
                .set_total_widget_size(self.last_plot_size);

            // ── Emit resize event if size changed ─────────────────────────────
            if let Some(ctrl) = &self.event_ctrl {
                let cur_size = [self.last_plot_size.x, self.last_plot_size.y];
                let size_changed = {
                    let inner = ctrl.inner.lock().unwrap();
                    inner.last_size.is_none_or(|prev| {
                        (prev[0] - cur_size[0]).abs() > 0.5 || (prev[1] - cur_size[1]).abs() > 0.5
                    })
                };
                if size_changed {
                    {
                        let mut inner = ctrl.inner.lock().unwrap();
                        inner.last_size = Some(cur_size);
                    }
                    let mut evt = crate::events::PlotEvent::new(crate::events::EventKind::RESIZE);
                    evt.resize = Some(crate::events::ResizeMeta {
                        width: cur_size[0],
                        height: cur_size[1],
                    });
                    ctrl.emit_filtered(evt);
                }
            }

            // ── Emit key-press events ─────────────────────────────────────────
            if let Some(ctrl) = &self.event_ctrl {
                let keys: Vec<(String, crate::events::KeyModifiers)> = ui.ctx().input(|i| {
                    i.events
                        .iter()
                        .filter_map(|e| match e {
                            egui::Event::Key {
                                key,
                                pressed: true,
                                modifiers,
                                ..
                            } => Some((
                                format!("{:?}", key),
                                crate::events::KeyModifiers {
                                    ctrl: modifiers.ctrl,
                                    alt: modifiers.alt,
                                    shift: modifiers.shift,
                                    command: modifiers.command,
                                },
                            )),
                            _ => None,
                        })
                        .collect()
                });
                for (key, mods) in keys {
                    let mut evt =
                        crate::events::PlotEvent::new(crate::events::EventKind::KEY_PRESSED);
                    evt.key_press = Some(crate::events::KeyPressMeta {
                        key,
                        modifiers: mods,
                    });
                    ctrl.emit_filtered(evt);
                }
            }

            // In compact mode, skip all chrome (menu bar, sidebars, bottom panels)
            // so the plot fills the entire allocated area.  This avoids collapsed
            // panel stubs stealing space from very small embedded cells.
            if !self.compact {
                self.render_menu(ui);
                self.render_panels(ui);
            }

            // Render the central plot area with overlay support from sub-panels.
            let central_panel = egui::CentralPanel::default();
            let central_panel = if self.compact {
                central_panel.frame(egui::Frame::NONE)
            } else {
                central_panel
            };
            central_panel.show(ui, |ui| {
                use std::cell::RefCell;
                // Temporarily take panel lists to build a local overlay drawer
                // without borrowing `self` mutably (needed because the liveplot
                // render callback borrows traces_data through self).
                let left = RefCell::new(std::mem::take(&mut self.left_side_panels));
                let right = RefCell::new(std::mem::take(&mut self.right_side_panels));
                let bottom = RefCell::new(std::mem::take(&mut self.bottom_panels));
                let detached = RefCell::new(std::mem::take(&mut self.detached_panels));
                let empty = RefCell::new(std::mem::take(&mut self.empty_panels));

                let mut draw_overlays = |plot_ui: &mut dyn crate::panels::plot_backend::PlotBackend,
                                         scope: &crate::data::scope::ScopeData,
                                         traces: &crate::data::traces::TracesCollection,
                                         legend_entries: &mut Vec<
                    crate::panels::scope_legend::LegendEntryData,
                >| {
                    for p in right
                        .borrow_mut()
                        .iter_mut()
                        .chain(left.borrow_mut().iter_mut())
                        .chain(bottom.borrow_mut().iter_mut())
                        .chain(detached.borrow_mut().iter_mut())
                        .chain(empty.borrow_mut().iter_mut())
                    {
                        p.draw(plot_ui, scope, traces);
                        p.legend_entries(scope, traces, legend_entries);
                    }
                    // invoke optional user overlay callback after panel overlays
                    // (its items are not introspectable — they get no legend
                    // entry but still render and honor `hidden_items` if the
                    // user sets ids explicitly).
                    if let Some(cb) = &mut self.overlays {
                        cb(plot_ui, scope, traces);
                    }
                };

                // Render the liveplot panel; `draw_overlays` supplies per-panel overlays.
                self.liveplot_panel.clear_rendered_flags();
                self.liveplot_panel
                    .render_panel(ui, &mut draw_overlays, &mut self.traces_data);

                // Return panel lists back to self.
                self.left_side_panels = left.into_inner();
                self.right_side_panels = right.into_inner();
                self.bottom_panels = bottom.into_inner();
                self.detached_panels = detached.into_inner();
                self.empty_panels = empty.into_inner();

                self.traces_data.hover_trace = None;
            });

            // Collect any pending view changes from scope panels (zoom/pan/slider/fit).
            if let Some(vc) = self.liveplot_panel.collect_view_changes() {
                self.pending_view_change = Some(vc);
            }

            // Collect pause requests raised by measurement/marker clicks so
            // hosts can propagate the pause to other plots (BroadcastPause).
            if let Some(paused) = self.liveplot_panel.collect_pause_change() {
                self.pending_explicit_pause = Some(paused);
            }

            // Collect any pending marker-list change from the measurement panel
            // so hosts can sync markers externally (e.g. across plot tabs).
            if let Some(mp) = self.measurement_panel_mut() {
                if mp.take_markers_dirty() {
                    self.pending_marker_change = Some(mp.markers().to_vec());
                }
            }

            let screenshot_request = self
                .liveplot_panel
                .take_scope_screenshot_request()
                .or_else(|| self.pending_requests.screenshot.take());
            if let Some(request) = screenshot_request {
                self.queue_screenshot_capture(ui.ctx(), request);
            }

            // ── Undo detection: only when a setting actually changed ────────
            // ScopePanel sets settings_changed when its snapshot comparison
            // detects a user-initiated change.  Side panels set the flag via
            // LivePlotData.settings_changed, collected into self.side_panels_changed.
            // This avoids false positives from auto-fit axis bound changes and
            // avoids serialization every frame.
            //
            // In embedded mode (show_undo_redo_buttons == false), the host app
            // (e.g. ASX) consumes these flags itself, so we skip the standalone
            // undo logic here to avoid consuming the flags prematurely.
            if check_undo && self.show_undo_redo_buttons && !self.pending_undo && !self.pending_redo
            {
                let settings_changed = self.liveplot_panel.take_settings_changed()
                    || std::mem::take(&mut self.side_panels_changed);
                if settings_changed {
                    let after = self.build_state_snapshot();
                    let after_json = crate::persistence::state_to_json(&after);
                    if let Ok(after_json) = after_json {
                        if let Some(ref old_json) = self.last_settings_json {
                            if *old_json != after_json {
                                if let Ok(old_state) = crate::persistence::state_from_json(old_json)
                                {
                                    self.undo_stack.push(crate::undo::LivePlotUndoEntry {
                                        old_state,
                                        new_state: after,
                                        description: "Settings change".to_string(),
                                    });
                                }
                            }
                        }
                        self.last_settings_json = Some(after_json);
                    }
                }
            }

            // Reset suppress_undo flag after the frame is complete.
            // If suppressing (undo/redo frame), also consume any stale
            // settings_changed flags set by panel rendering, otherwise
            // they'd trigger a spurious undo entry next frame that
            // clears the redo stack.
            if self.suppress_undo {
                self.liveplot_panel.take_settings_changed();
                self.side_panels_changed = false;
            }
            self.suppress_undo = false;
        });
    }

    /// Update and render the panel when embedded in a parent app, then apply controllers.
    ///
    /// This is the convenience entry point for embedded use: it calls
    /// [`update`](Self::update) followed by
    /// [`apply_controllers_embedded`](Self::apply_controllers_embedded).
    pub fn update_embedded(&mut self, ui: &mut egui::Ui) {
        self.update(ui);
        self.apply_controllers_embedded(ui.ctx());
    }

    /// Programmatically trigger "Fit to View" (both X and Y axes) on every scope.
    ///
    /// Call this e.g. after a window resize to ensure all plots fill their bounds.
    pub fn fit_all_bounds(&mut self) {
        for scope in self.liveplot_panel.get_data_mut() {
            if scope.scope_type == crate::data::scope::ScopeType::XYZScope {
                scope.fit_xyz_view();
            } else {
                scope.fit_bounds(&self.traces_data, false);
            }
        }
    }

    /// Ingest new data from the command channel, refresh all sub-panels, and
    /// evaluate threshold/trigger logic.
    ///
    /// Called at the start of every frame before any rendering.
    pub(crate) fn update_data(&mut self) {
        // Process incoming plot commands; collect any newly created traces.
        let new_traces = self.traces_data.update();

        // ── Emit data-update event when new traces arrive ─────────────────
        if !new_traces.is_empty() {
            if let Some(ctrl) = &self.event_ctrl {
                let mut evt = crate::events::PlotEvent::new(crate::events::EventKind::DATA_UPDATED);
                evt.data_update = Some(crate::events::DataUpdateMeta {
                    traces: new_traces.clone(),
                    new_point_count: 0,
                });
                ctrl.emit_filtered(evt);
            }
        }

        // Apply any queued threshold add/remove requests before processing data so new defs
        // participate in this frame's evaluation.
        self.apply_threshold_controller_requests();

        // Collect existing trace names only when traces were registered
        // externally (via update_background) since the last update_data call.
        // This avoids O(traces × trace_order) work every frame.
        let all_trace_names: Vec<TraceRef> = if self.traces_dirty {
            self.traces_data.keys().cloned().collect()
        } else {
            Vec::new()
        };

        // Regenerate XY view-axis traces (`x-<scope>` / `y-<scope>`) from the
        // scopes' current bounds before panels consume the trace set.
        self.liveplot_panel
            .sync_view_traces(&mut self.traces_data);
        self.liveplot_panel.update_data(&self.traces_data);
        let default_scope_id = self.liveplot_panel.default_scope_id();
        let data = &mut LivePlotData {
            scope_data: self.liveplot_panel.get_data_mut(),
            traces: &mut self.traces_data,
            pending_requests: &mut self.pending_requests,
            event_ctrl: self.event_ctrl.clone(),
            settings_changed: false,
        };

        // Attach newly created traces to the default target scope (the scope
        // a datafield/trace was last dropped on) or the primary (first) scope.
        // A name is only appended if it is not assigned to ANY scope — checking
        // only the target scope would re-add traces the user already moved to
        // another scope whenever new data arrives.
        {
            let mut assigned: std::collections::HashSet<TraceRef> =
                std::collections::HashSet::new();
            for s in data.scope_data.iter() {
                assigned.extend(s.trace_order.iter().cloned());
                for (x, y, _) in s.xy_pairs.iter() {
                    assigned.extend(x.iter().cloned());
                    assigned.extend(y.iter().cloned());
                }
            }
            let mut to_add: Vec<TraceRef> = new_traces
                .into_iter()
                .chain(all_trace_names)
                .filter(|name| !assigned.contains(name))
                .collect();
            // Sort alphabetically so vector/array field traces (which arrive in
            // HashMap/channel order) are added in a deterministic,
            // user-friendly order.
            to_add.sort_by(|a, b| a.0.cmp(&b.0));
            to_add.dedup();
            if !to_add.is_empty() {
                let scope_data = &mut data.scope_data;
                let mut first: Option<&mut crate::data::scope::ScopeData> = None;
                let mut target: Option<&mut crate::data::scope::ScopeData> = None;
                for s in scope_data.iter_mut() {
                    if Some(s.id) == default_scope_id {
                        target = Some(&mut **s);
                        break;
                    }
                    if first.is_none() {
                        first = Some(&mut **s);
                    }
                }
                if let Some(scope) = target.or(first) {
                    scope.assign_new_traces(to_add, data.traces);
                }
            }
        }
        self.traces_dirty = false;

        // Shared math grids are evaluated once for all XYZ consumers. Automatic
        // scopes use the adaptive default; manual scopes request a fixed grid
        // density and the highest request wins.
        data.traces.math_grid_resolution = data
            .scope_data
            .iter()
            .filter(|scope| scope.scope_type == crate::data::scope::ScopeType::XYZScope)
            .filter(|scope| !scope.surface_resolution_auto)
            .map(|scope| scope.surface_resolution.clamp(2, 512))
            .max()
            .unwrap_or(crate::data::math_grid::AUTO_GRID_AXIS_SAMPLES);

        // Propagate data to every registered sub-panel.
        // We always call update_data so that panels like MathPanel can keep
        // their computed traces up-to-date even when the panel UI is closed.
        // Panels that want to skip work when invisible (e.g. FFT) can check
        // self.state().visible inside their own update_data.
        for p in &mut self.left_side_panels {
            p.update_data(data);
        }
        for p in &mut self.right_side_panels {
            p.update_data(data);
        }
        for p in &mut self.bottom_panels {
            p.update_data(data);
        }
        for p in &mut self.detached_panels {
            p.update_data(data);
        }
        for p in &mut self.empty_panels {
            p.update_data(data);
        }

        // After threshold processing, forward freshly generated events to controller listeners.
        self.publish_threshold_events();
    }
}
