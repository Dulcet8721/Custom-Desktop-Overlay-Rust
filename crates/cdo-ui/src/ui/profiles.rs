use eframe::egui;
use egui::{Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::preview_cache::PreviewEntry;

use super::util::*;
use super::widgets::*;
use super::*;

/// Everything needed to paint one profile row or its floating drag copy.
pub(super) struct RowData {
    pub(super) id: ProfileId,
    pub(super) name: String,
    pub(super) subtitle: String,
    pub(super) preview: Option<PreviewEntry>,
    pub(super) preview_pending: bool,
    pub(super) preview_error: bool,
    pub(super) has_image: bool,
    pub(super) previews_enabled: bool,
    pub(super) selected: bool,
    pub(super) active: bool,
}

#[derive(Clone, Copy)]
pub(super) struct RowLook {
    pub(super) selected: bool,
    pub(super) hovered: bool,
    pub(super) lifted: bool,
}

/// Paints a profile row card. Shared by the list rows and the floating copy
/// that follows the pointer during drag-and-drop. Returns whether the name and
/// the subtitle were truncated.
pub(super) fn paint_profile_row(
    painter: &egui::Painter,
    rect: Rect,
    visuals: &egui::Visuals,
    data: &RowData,
    look: RowLook,
) -> (bool, bool) {
    let background = if look.lifted {
        // Same base as the list background, so the opaque floating copy looks
        // exactly like a selected row lifted above the list.
        visuals.panel_fill
    } else if look.selected {
        visuals.selection.bg_fill.linear_multiply(0.24)
    } else if look.hovered {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    if look.lifted {
        let shadow = egui::epaint::Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: Color32::from_black_alpha(70),
        };
        painter.add(shadow.as_shape(rect, 3.5));
    }
    if background != Color32::TRANSPARENT {
        painter.rect_filled(rect, 3.0, background);
    }
    if look.lifted {
        // The floating card reads as the selected row: opaque base plus the
        // selection tint and the selection stroke. It keeps the full row size
        // so there is no shrink jump when the drag starts.
        painter.rect_filled(rect, 3.0, visuals.selection.bg_fill.linear_multiply(0.24));
    }

    if data.active {
        painter.rect_filled(
            Rect::from_min_size(
                pos2(rect.left() + 2.0, rect.top() + 6.0),
                vec2(3.0, rect.height() - 12.0),
            ),
            1.5,
            GREEN,
        );
    }

    let thumb = Rect::from_min_size(
        pos2(rect.left() + 10.0, rect.center().y - 18.0),
        vec2(40.0, 36.0),
    );
    if let Some(preview) = &data.preview {
        paint_texture_fit(painter, thumb, preview.texture());
    } else {
        painter.rect_filled(thumb, 4.0, visuals.extreme_bg_color);
        painter.rect_stroke(
            thumb,
            4.0,
            Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
            StrokeKind::Inside,
        );
        if data.preview_error {
            paint_thumb_status(painter, thumb, ["Image", "error"], visuals.error_fg_color);
        } else if data.preview_pending {
            painter.text(
                thumb.center(),
                egui::Align2::CENTER_CENTER,
                "…",
                FontId::proportional(11.0),
                GRAY,
            );
        } else if data.has_image && !data.previews_enabled {
            paint_thumb_status(painter, thumb, ["Preview", "off"], GRAY);
        } else if data.has_image {
            painter.text(
                thumb.center(),
                egui::Align2::CENTER_CENTER,
                "IMG",
                FontId::proportional(9.0),
                GRAY,
            );
        } else {
            paint_thumb_status(painter, thumb, ["No", "image"], GRAY);
        }
    }

    let text_left = rect.left() + 60.0;
    let text_right = if data.active {
        rect.right() - 62.0
    } else {
        rect.right() - 10.0
    };
    let text_width = (text_right - text_left).max(0.0);
    let name_font = FontId::proportional(14.0);
    let subtitle_font = FontId::proportional(11.5);
    let (name_text, name_truncated) = ellipsize(
        painter,
        &data.name,
        name_font.clone(),
        visuals.text_color(),
        text_width,
    );
    let (subtitle_text, subtitle_truncated) = ellipsize(
        painter,
        &data.subtitle,
        subtitle_font.clone(),
        GRAY,
        text_width,
    );

    painter.text(
        pos2(text_left, rect.top() + 4.0),
        egui::Align2::LEFT_TOP,
        &name_text,
        name_font,
        visuals.text_color(),
    );
    painter.text(
        pos2(text_left, rect.top() + 22.0),
        egui::Align2::LEFT_TOP,
        &subtitle_text,
        subtitle_font,
        GRAY,
    );

    if data.active {
        painter.text(
            pos2(rect.right() - 14.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            "overlay",
            FontId::proportional(10.5),
            GREEN,
        );
        painter.circle_filled(pos2(rect.right() - 7.0, rect.center().y), 3.0, GREEN);
    }

    // The floating copy keeps the exact selected-row frame, only lifted by
    // the shadow, so grabbing a row does not change its size or border.
    if look.lifted || look.selected {
        painter.rect_stroke(
            rect.shrink(0.5),
            3.0,
            Stroke::new(1.6, visuals.selection.stroke.color),
            StrokeKind::Inside,
        );
    }

    (name_truncated, subtitle_truncated)
}

/// Two-line caption for the 40×36 thumbnail placeholder ("No" / "image",
/// "Image" / "error"), large enough to stay readable at that size.
pub(super) fn paint_thumb_status(
    painter: &egui::Painter,
    thumb: Rect,
    lines: [&str; 2],
    color: Color32,
) {
    const FONT_SIZE: f32 = 9.0;
    const LINE_OFFSET: f32 = 5.5;
    let font = FontId::proportional(FONT_SIZE);
    let center = thumb.center();
    painter.text(
        pos2(center.x, center.y - LINE_OFFSET),
        egui::Align2::CENTER_CENTER,
        lines[0],
        font.clone(),
        color,
    );
    painter.text(
        pos2(center.x, center.y + LINE_OFFSET),
        egui::Align2::CENTER_CENTER,
        lines[1],
        font,
        color,
    );
}

/// Empty drop frame shown in the gap slot while a profile is dragged.
/// A thin gray outline marks the slot the profile will take on release.
pub(super) fn paint_profile_placeholder(
    painter: &egui::Painter,
    rect: Rect,
    visuals: &egui::Visuals,
) {
    painter.rect_filled(rect, 3.0, visuals.faint_bg_color);
    painter.rect_stroke(
        rect.shrink(0.5),
        3.5,
        Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
        StrokeKind::Inside,
    );
}

impl SettingsUi {
    pub(super) fn profiles_tab(&mut self, ui: &mut egui::Ui) {
        let add_height = 28.0;
        let row_spacing = ui.spacing().item_spacing.y;
        let row_step = ROW_HEIGHT + row_spacing;
        let list_height = 5.0 * ROW_HEIGHT + 4.0 * row_spacing;
        // One wheel notch moves 40 px. A profile occupies 46 px plus the 4 px
        // inter-row gap, so scale the wheel delta to move exactly one row.
        let wheel_multiplier = row_step / 40.0;
        let mut action = None;
        // Adding or duplicating a profile appends it at the end of the list.
        // The jump to the bottom is requested through `scroll_to_cursor`
        // inside the scroll area on the frame the new row is laid out; the
        // area itself is not animated, so there is no easing/trailing drift.
        let scroll_to_end = std::mem::take(&mut self.profiles_scroll_to_end);
        let scroll_override = self.profiles_scroll_override.take();

        scroll_sides(ui, |ui| {
            ui.add_space(6.0);
            section(ui, "Profiles", |ui| {
                egui::Frame::NONE
                    .stroke(Stroke::new(
                        1.0,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ))
                    .corner_radius(3)
                    .inner_margin(2)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if self.profiles.is_empty() {
                            ui.allocate_ui(vec2(ui.available_width(), list_height), |ui| {
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new("No profiles yet. Add one below.")
                                            .color(GRAY),
                                    );
                                });
                            });
                        } else {
                            let mut scroll_area = egui::ScrollArea::vertical()
                                .max_height(list_height)
                                .animated(false)
                                .wheel_scroll_multiplier(vec2(1.0, wheel_multiplier))
                                .auto_shrink([false, false]);
                            if let Some(offset) = scroll_override {
                                scroll_area = scroll_area.vertical_scroll_offset(offset);
                            }
                            let scroll_output = scroll_area.show(ui, |ui| {
                                // Content coordinates of the list are known before
                                // any row is laid out: the first slot starts at the
                                // cursor and the visible part is the clip rect.
                                let content_top = ui.cursor().top();
                                let viewport = ui.clip_rect();
                                let pointer = ui.ctx().pointer_latest_pos();
                                let releasing = ui.input(|input| input.pointer.primary_released());
                                let dragged =
                                    egui::DragAndDrop::payload::<DraggedProfile>(ui.ctx())
                                        .and_then(|payload| {
                                            self.profiles
                                                .iter()
                                                .position(|profile| profile.id == payload.0)
                                        });

                                // While a profile is dragged, the list shows a live
                                // preview: the gap slot (empty frame) follows the
                                // pointer's grid slot and the neighbours shift around
                                // it. Releasing outside the list cancels the drag.
                                let preview = dragged.and_then(|from| {
                                    let pointer = pointer?;
                                    let gap = drop_gap(
                                        pointer.y,
                                        content_top,
                                        self.profiles.len(),
                                        row_step,
                                    )?;
                                    if releasing
                                        && !viewport.expand(DROP_VIEWPORT_MARGIN).contains(pointer)
                                    {
                                        None
                                    } else {
                                        Some(DragPreview {
                                            from,
                                            gap,
                                            releasing,
                                        })
                                    }
                                });

                                if let Some(preview) = preview {
                                    if preview.releasing {
                                        if preview.gap != preview.from {
                                            action = Some(ProfileAction::Move {
                                                from: preview.from,
                                                insert_at: preview.gap,
                                            });
                                        }
                                    } else {
                                        // Windows maps Grabbing to the 4-arrow "move"
                                        // cursor; keep the hand used before the drag.
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                }

                                scroll_sides(ui, |ui| {
                                    self.profile_rows(ui, &mut action, preview);
                                    if scroll_to_end {
                                        // Places the bottom of the freshly laid out
                                        // content at the bottom of the viewport in
                                        // this same pass, with no animation.
                                        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                                    }
                                });

                                // Consume the payload ourselves on release so a drop
                                // outside the list is discarded right away.
                                if releasing && dragged.is_some() {
                                    let _ =
                                        egui::DragAndDrop::take_payload::<DraggedProfile>(ui.ctx());
                                }
                            });

                            // Auto-scroll while a profile is dragged near the
                            // top or bottom edge of the visible list.
                            if egui::DragAndDrop::has_payload_of_type::<DraggedProfile>(ui.ctx())
                                && let Some(pointer) = ui.ctx().pointer_latest_pos()
                            {
                                let rect = scroll_output.inner_rect;
                                let edge = 26.0;
                                let direction = if pointer.y >= rect.top() - 10.0
                                    && pointer.y < rect.top() + edge
                                {
                                    -1.0
                                } else if pointer.y > rect.bottom() - edge
                                    && pointer.y <= rect.bottom() + 10.0
                                {
                                    1.0
                                } else {
                                    0.0
                                };
                                if direction != 0.0
                                    && pointer.x >= rect.left()
                                    && pointer.x <= rect.right()
                                {
                                    let current = scroll_output.state.clamped_offset().y;
                                    let max_scroll =
                                        (scroll_output.content_size.y - rect.height()).max(0.0);
                                    let dt = ui.input(|input| input.stable_dt).min(0.05);
                                    let next =
                                        (current + direction * 140.0 * dt).clamp(0.0, max_scroll);
                                    if (next - current).abs() > 0.01 {
                                        self.profiles_scroll_override = Some(next);
                                        ui.ctx().request_repaint();
                                    }
                                }
                            }
                        }
                    });

                ui.add_space(2.0);
                if ui
                    .add_sized(
                        [ui.available_width(), add_height],
                        egui::Button::new("+ Add Profile"),
                    )
                    .clicked()
                {
                    self.add_profile();
                }
            });
        });

        if let Some(action) = action {
            self.apply_profile_action(action);
        }
    }

    pub(super) fn row_data(&self, index: usize, load_preview: bool) -> RowData {
        let profile = &self.profiles[index];
        let previews_enabled = self.previews_enabled;
        let image_path = self.resolve_image_path(profile);
        let preview = if previews_enabled && load_preview {
            image_path
                .as_ref()
                .and_then(|path| self.previews.entry(path))
        } else {
            None
        };
        let preview_error = previews_enabled
            && image_path
                .as_ref()
                .is_some_and(|path| self.previews.error(path).is_some());
        let preview_pending = previews_enabled
            && image_path
                .as_ref()
                .is_some_and(|path| self.previews.is_pending(path));
        let has_image = profile.image.is_some();
        let image_name = image_display_name(profile.image.as_deref());
        let subtitle = if preview_error {
            format!("{image_name} — image error")
        } else {
            image_name
        };

        RowData {
            id: profile.id,
            name: profile.name.clone(),
            subtitle,
            preview,
            preview_pending,
            preview_error,
            has_image,
            previews_enabled,
            selected: self.selected_profile == Some(profile.id),
            active: self.active_profile == Some(profile.id),
        }
    }

    /// Draw the list in preview order: while dragging, the gap slot shows the
    /// empty drop frame and the dragged profile is painted as an unclipped
    /// floating card that follows the pointer. On the release frame the dragged
    /// profile is drawn in its landing slot and the move is applied afterwards.
    pub(super) fn profile_rows(
        &mut self,
        ui: &mut egui::Ui,
        action: &mut Option<ProfileAction>,
        preview: Option<DragPreview>,
    ) {
        let slots: Vec<Option<usize>> = match preview {
            Some(preview) => preview_slots(self.profiles.len(), preview.from, preview.gap),
            None => (0..self.profiles.len()).map(Some).collect(),
        };
        let mut ghost: Option<(usize, Vec2)> = None;
        let viewport = ui.clip_rect();

        // Previews are requested lazily: only rows intersecting the visible
        // list viewport (and the floating drag copy) trigger decoding/touching.
        for source in slots {
            match source {
                Some(index) => {
                    let row_top = ui.cursor().top();
                    let visible =
                        row_top + ROW_HEIGHT > viewport.top() && row_top < viewport.bottom();
                    if visible {
                        self.request_preview(index);
                    }
                    let wants_focus = self.focus_profile_row == Some(self.profiles[index].id);
                    if visible && wants_focus {
                        self.focus_profile_row = None;
                    }
                    self.profile_row(
                        ui,
                        index,
                        action,
                        visible && wants_focus,
                        visible,
                        wants_focus,
                    );
                }
                None => {
                    let Some(preview) = preview else {
                        continue;
                    };
                    if preview.releasing {
                        // Release frame: the row is shown in its landing slot.
                        let row_top = ui.cursor().top();
                        let visible =
                            row_top + ROW_HEIGHT > viewport.top() && row_top < viewport.bottom();
                        if visible {
                            self.request_preview(preview.from);
                        }
                        let wants_focus =
                            self.focus_profile_row == Some(self.profiles[preview.from].id);
                        if visible && wants_focus {
                            self.focus_profile_row = None;
                        }
                        self.profile_row(
                            ui,
                            preview.from,
                            action,
                            visible && wants_focus,
                            visible,
                            wants_focus,
                        );
                    } else {
                        let (rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), ROW_HEIGHT),
                            Sense::hover(),
                        );
                        paint_profile_placeholder(ui.painter(), rect, ui.visuals());
                        ghost = Some((preview.from, rect.size()));
                    }
                }
            }
        }

        // The floating copy lives on its own top-most layer whose clip rect is
        // the whole window, so it is never cut off by the list viewport while
        // auto-scrolling near its edge.
        if let Some((index, size)) = ghost
            && let Some(pointer) = ui.ctx().pointer_latest_pos()
        {
            let anchor = ui
                .ctx()
                .data(|data| data.get_temp::<DragAnchor>(drag_anchor_id()))
                .filter(|anchor| anchor.profile_id == self.profiles[index].id)
                .map(|anchor| anchor.offset)
                .unwrap_or(Vec2::ZERO);
            let rect = Rect::from_center_size(pointer - anchor, size);
            let layer =
                egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("profile_drag_ghost"));
            let painter = ui.ctx().layer_painter(layer);
            let visuals = ui.visuals().clone();
            self.request_preview(index);
            let data = self.row_data(index, true);
            let look = RowLook {
                selected: false,
                hovered: false,
                lifted: true,
            };
            paint_profile_row(&painter, rect, &visuals, &data, look);
        }
    }

    pub(super) fn profile_row(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        action: &mut Option<ProfileAction>,
        request_focus: bool,
        visible: bool,
        scroll_to_focus: bool,
    ) {
        let data = self.row_data(index, visible);
        let profile_id = data.id;

        // Rows are keyed by stable profile ID, not by position, so drag state,
        // tooltips and the context menu follow the same profile after a move.
        ui.push_id(("profile_row", profile_id), |ui| {
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), ROW_HEIGHT),
                Sense::click_and_drag(),
            );
            if scroll_to_focus {
                ui.scroll_to_rect(rect, None);
            }
            let visuals = ui.visuals().clone();
            let look = RowLook {
                selected: data.selected,
                hovered: response.hovered(),
                lifted: false,
            };
            let (name_truncated, subtitle_truncated) =
                paint_profile_row(ui.painter(), rect, &visuals, &data, look);

            // Remember where inside the row the user grabbed it, so the
            // floating copy keeps that point under the cursor.
            if response.drag_started_by(egui::PointerButton::Primary)
                && let Some(pointer) = response
                    .interact_pointer_pos()
                    .or_else(|| ui.ctx().pointer_latest_pos())
            {
                let anchor = DragAnchor {
                    profile_id,
                    offset: pointer - rect.center(),
                };
                ui.ctx()
                    .data_mut(|data| data.insert_temp(drag_anchor_id(), anchor));
            }

            if response.drag_started_by(egui::PointerButton::Primary) {
                response.dnd_set_drag_payload(DraggedProfile(profile_id));
            }
            let response = response.on_hover_and_drag_cursor(egui::CursorIcon::PointingHand);
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }

            if request_focus
                || response.secondary_clicked()
                || response.double_clicked()
                || response.clicked()
            {
                response.request_focus();
            }
            if response.secondary_clicked() {
                *action = Some(ProfileAction::Select(index));
            }
            if response.double_clicked() {
                *action = Some(ProfileAction::Activate(index));
            } else if response.clicked() {
                *action = Some(ProfileAction::Select(index));
            }
            // Delete removes the focused profile row just like the context
            // menu item, but only while the row itself owns keyboard focus
            // and no popup/drag/text input is using the key.
            if response.has_focus()
                && data.selected
                && ui.input(|input| {
                    input.events.iter().any(|event| {
                        matches!(
                            event,
                            egui::Event::Key {
                                key: egui::Key::Delete,
                                pressed: true,
                                repeat: false,
                                modifiers,
                                ..
                            } if *modifiers == egui::Modifiers::NONE
                        )
                    })
                })
                && !egui::Popup::is_any_open(ui.ctx())
                && !egui::DragAndDrop::has_any_payload(ui.ctx())
            {
                *action = Some(ProfileAction::Remove(index));
            }

            if (name_truncated || subtitle_truncated) && profile_tooltips_ready(ui, &response) {
                if name_truncated {
                    show_row_tooltip(ui, &response, rect, &data.name, true);
                }
                if subtitle_truncated {
                    show_row_tooltip(ui, &response, rect, &data.subtitle, false);
                }
            }

            let has_image = data.has_image;
            response.context_menu(|ui| {
                if ui.button("Open settings").clicked() {
                    *action = Some(ProfileAction::OpenSettings(index));
                    ui.close();
                }
                if ui.button("Show in overlay").clicked() {
                    *action = Some(ProfileAction::Activate(index));
                    ui.close();
                }
                ui.separator();
                if ui.button("Rename").clicked() {
                    *action = Some(ProfileAction::Rename(index));
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    *action = Some(ProfileAction::Duplicate(index));
                    ui.close();
                }
                if ui
                    .add_enabled(has_image, egui::Button::new("Open image location"))
                    .clicked()
                {
                    *action = Some(ProfileAction::OpenImageLocation(index));
                    ui.close();
                }
                ui.separator();
                if ui.button("Remove").clicked() {
                    *action = Some(ProfileAction::Remove(index));
                    ui.close();
                }
            });
        });
    }

    pub(super) fn apply_profile_action(&mut self, action: ProfileAction) {
        match action {
            ProfileAction::Select(index) => {
                self.select_profile(index);
            }
            ProfileAction::OpenSettings(index) => {
                self.select_profile(index);
                self.tab = Tab::ProfileSettings;
            }
            ProfileAction::Activate(index) => {
                self.set_active_profile(index);
                // Explicit activation shows the profile even if automatic
                // fallback had hidden the overlay.
                self.hide_overlay = false;
            }
            ProfileAction::Rename(index) => {
                self.select_profile(index);
                self.tab = Tab::ProfileSettings;
                self.focus_name_field = true;
            }
            ProfileAction::Duplicate(index) => self.duplicate_profile(index),
            ProfileAction::OpenImageLocation(index) => {
                self.select_profile(index);
                if let Some(profile) = self.profiles.get(index)
                    && let Some(path) = self.resolve_image_path(profile)
                {
                    self.pending_reveal_path = Some(path);
                }
            }
            ProfileAction::Remove(index) => self.remove_profile(index),
            ProfileAction::Move { from, insert_at } => self.move_profile(from, insert_at),
        }
        // Removal, move or duplicate can change which profile wins a process
        // match or the fallback selection.
        self.process_binding_error = None;
        self.process_refresh_requested = true;
    }

    /// Reorder a profile together with its per-profile hotkey. Active,
    /// selected and fallback profiles are stored by stable ID, so they stay
    /// pointing at the same logical profile without any index remapping.
    pub(super) fn move_profile(&mut self, from: usize, insert_at: usize) {
        #[cfg(debug_assertions)]
        tracing::debug!(from, insert_at, "profile move");
        if from >= self.profiles.len() || insert_at >= self.profiles.len() || from == insert_at {
            return;
        }

        let profile = self.profiles.remove(from);
        let hotkey = self.profile_hotkeys.remove(from);
        let insert_at = insert_at.min(self.profiles.len());
        self.profiles.insert(insert_at, profile);
        self.profile_hotkeys.insert(insert_at, hotkey);
        for slot in [
            &mut self.hotkey_capture,
            &mut self.hotkey_reset_error,
            &mut self.hotkey_enable_error,
        ] {
            if let Some(current) = *slot {
                *slot = Some(remap_slot_after_move(current, from, insert_at));
            }
        }

        if let Some(selected) = self.selected_profile_index() {
            self.monitor_selection = self.profiles[selected].monitor;
        }
    }

    /// Keep the monitor highlight in sync when another profile is opened.
    pub(super) fn select_profile(&mut self, index: usize) {
        let Some(profile) = self.profiles.get(index) else {
            return;
        };
        let id = profile.id;
        if self.selected_profile != Some(id) {
            self.monitor_selection = profile.monitor;
        }
        self.selected_profile = Some(id);
        // Keep keyboard focus on the selected row when selection changes
        // programmatically (hotkeys, process switching, tray).
        self.focus_profile_row = Some(id);
    }

    /// Make a profile active and keep the list focused on it. Hotkey and
    /// process-based switching should go through this method as well, so the
    /// currently shown profile is always selected for editing.
    pub(super) fn set_active_profile(&mut self, index: usize) {
        let Some(profile) = self.profiles.get(index) else {
            return;
        };
        self.active_profile = Some(profile.id);
        self.select_profile(index);
    }

    pub(super) fn add_profile(&mut self) {
        let index = self.profiles.len();
        let name = format!("Profile {}", index + 1);
        let id = self.allocate_profile_id();
        self.next_profile_id = id.next();
        self.profiles.push(Profile {
            id,
            name: name.clone(),
            image: None,
            process: None,
            monitor: 0,
            offset_x: 0,
            offset_y: 0,
            scale: 1.0,
            reload_token: 0,
        });
        self.profile_hotkeys.push(Hotkey {
            id: String::new(),
            label: format!("Show {name}"),
            key: String::new(),
            default_key: String::new(),
            enabled: false,
        });
        if self.fallback_profile.is_none() {
            self.fallback_profile = Some(id);
        }
        // Only select the new profile for editing; activation stays explicit
        // (double-click/context menu, profile hotkey or process switch).
        self.select_profile(index);
        self.focus_profile_row = Some(id);
        self.profiles_scroll_to_end = true;
        // Adding a profile can change the fallback target/priority.
        self.process_refresh_requested = true;
    }

    pub(super) fn duplicate_profile(&mut self, index: usize) {
        if index >= self.profiles.len() {
            return;
        }
        let mut profile = self.profiles[index].clone();
        let id = self.allocate_profile_id();
        profile.id = id;
        self.next_profile_id = id.next();
        let new_index = self.profiles.len();
        profile.name = sanitize_profile_name(&format!("{} copy", profile.name), new_index);
        profile.process = None;
        let name = profile.name.clone();
        self.profiles.push(profile);
        self.profile_hotkeys.push(Hotkey {
            id: String::new(),
            label: format!("Show {name}"),
            key: String::new(),
            default_key: String::new(),
            enabled: false,
        });
        self.select_profile(new_index);
        self.focus_profile_row = Some(id);
        self.profiles_scroll_to_end = true;
    }

    pub(super) fn remove_profile(&mut self, index: usize) {
        let Some(removed) = self.profiles.get(index).map(|profile| profile.id) else {
            return;
        };
        self.profiles.remove(index);
        self.profile_hotkeys.remove(index);
        self.hotkey_capture = self
            .hotkey_capture
            .and_then(|slot| remap_slot_after_remove(slot, index));
        if self.hotkey_capture.is_none() {
            self.hotkey_capture_error = None;
            self.hotkey_capture_rect = None;
        }
        self.hotkey_reset_error = self
            .hotkey_reset_error
            .and_then(|slot| remap_slot_after_remove(slot, index));
        self.hotkey_enable_error = self
            .hotkey_enable_error
            .and_then(|slot| remap_slot_after_remove(slot, index));

        if self.active_profile == Some(removed) {
            self.active_profile = None;
        }
        if self.selected_profile == Some(removed) {
            self.selected_profile = self
                .profiles
                .get(index.min(self.profiles.len().saturating_sub(1)))
                .map(|profile| profile.id);
        }
        // Keep keyboard focus on the selected successor after a deletion so
        // pressing Delete again removes the next profile.
        self.focus_profile_row = self.selected_profile;
        if self.fallback_profile == Some(removed) {
            self.fallback_profile = self.profiles.first().map(|profile| profile.id);
        }
        if let Some(selected) = self.selected_profile_index() {
            self.monitor_selection = self.profiles[selected].monitor;
        }
        self.prune_previews();
    }
}

impl SettingsUi {
    fn allocate_profile_id(&self) -> ProfileId {
        let start = if self.next_profile_id.get() >= ProfileId::MAX_VALUE {
            ProfileId::new(1)
        } else {
            self.next_profile_id
        };
        next_free_profile_id(start, |candidate| {
            self.profiles.iter().any(|profile| profile.id == candidate)
        })
    }
}

pub(super) fn remap_slot_after_move(slot: HotkeySlot, from: usize, insert_at: usize) -> HotkeySlot {
    match slot {
        HotkeySlot::Profile(index) if index == from => HotkeySlot::Profile(insert_at),
        HotkeySlot::Profile(index) if from < index && index <= insert_at => {
            HotkeySlot::Profile(index - 1)
        }
        HotkeySlot::Profile(index) if insert_at <= index && index < from => {
            HotkeySlot::Profile(index + 1)
        }
        other => other,
    }
}

pub(super) fn remap_slot_after_remove(slot: HotkeySlot, removed: usize) -> Option<HotkeySlot> {
    match slot {
        HotkeySlot::Profile(index) if index == removed => None,
        HotkeySlot::Profile(index) if index > removed => Some(HotkeySlot::Profile(index - 1)),
        other => Some(other),
    }
}
