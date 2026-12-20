use std::collections::HashMap;

use eframe::egui;
use egui::{FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};

use cdo_core::profile_switch::{self, SwitchProfile};
use cdo_platform::{ProcessChoice, ProcessEvent};

use super::util::*;
use super::widgets::*;
use super::*;

/// Builds egui textures for executable icons shown in the process picker.
pub(super) fn icon_textures_for(
    ctx: &egui::Context,
    choices: &[ProcessChoice],
) -> HashMap<String, egui::TextureHandle> {
    let mut textures = HashMap::new();
    for choice in choices {
        let Some(icon) = choice.icon.as_ref() else {
            continue;
        };
        let expected = (icon.width as usize)
            .saturating_mul(icon.height as usize)
            .saturating_mul(4);
        if icon.width == 0 || icon.height == 0 || icon.pixels.len() != expected {
            continue;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.pixels,
        );
        let texture = ctx.load_texture(
            format!("process-icon:{}", choice.exe),
            image,
            egui::TextureOptions::LINEAR,
        );
        textures.insert(choice.exe.clone(), texture);
    }
    textures
}

/// One row of the running-process picker: icon, window title above, exe name
/// below. Rows whose process is already bound to another profile are shown
/// disabled with the owner name instead of being selectable.
pub(super) fn process_picker_row(
    ui: &mut egui::Ui,
    choice: &ProcessChoice,
    icon: Option<&egui::TextureHandle>,
    used_by: Option<&str>,
) -> bool {
    let enabled = used_by.is_none();
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), ROW_HEIGHT),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    let visuals = ui.visuals().clone();
    let painter = ui.painter();
    if enabled && response.hovered() {
        painter.rect_filled(rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
    }

    let icon_rect = Rect::from_min_size(
        pos2(rect.left() + 8.0, rect.center().y - 14.0),
        vec2(28.0, 28.0),
    );
    if let Some(texture) = icon {
        paint_texture_fit(painter, icon_rect, texture);
    } else {
        painter.rect_filled(icon_rect, 4.0, visuals.extreme_bg_color);
        painter.rect_stroke(
            icon_rect,
            4.0,
            Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
            StrokeKind::Inside,
        );
        let letter = choice
            .exe
            .chars()
            .next()
            .map(|ch| ch.to_ascii_uppercase())
            .unwrap_or('?');
        painter.text(
            icon_rect.center(),
            egui::Align2::CENTER_CENTER,
            letter.to_string(),
            FontId::proportional(13.0),
            GRAY,
        );
    }

    let text_left = rect.left() + 46.0;
    let text_right = rect.right() - 8.0;
    let max_width = (text_right - text_left).max(1.0);
    let title_color = if enabled { visuals.text_color() } else { GRAY };
    let title_font = FontId::proportional(12.5);
    let (title, title_truncated) = ellipsize(
        painter,
        &choice.title,
        title_font.clone(),
        title_color,
        max_width,
    );
    painter.text(
        pos2(text_left, rect.top() + 7.0),
        egui::Align2::LEFT_TOP,
        title,
        title_font,
        title_color,
    );
    let subtitle_full = match used_by {
        Some(owner) => format!("{} · used by {}", choice.exe, owner),
        None => choice.exe.clone(),
    };
    let subtitle_font = FontId::proportional(10.5);
    let subtitle_color = if used_by.is_some() {
        visuals.error_fg_color
    } else {
        GRAY
    };
    let (subtitle, subtitle_truncated) = ellipsize(
        painter,
        &subtitle_full,
        subtitle_font.clone(),
        subtitle_color,
        max_width,
    );
    painter.text(
        pos2(text_left, rect.top() + 25.0),
        egui::Align2::LEFT_TOP,
        subtitle,
        subtitle_font,
        subtitle_color,
    );

    if (title_truncated || subtitle_truncated) && profile_tooltips_ready(ui, &response) {
        if title_truncated {
            show_row_tooltip(ui, &response, rect, &choice.title, true);
        }
        if subtitle_truncated {
            show_row_tooltip(ui, &response, rect, &subtitle_full, false);
        }
    }
    enabled && response.clicked()
}

impl OverlayApp {
    pub(super) fn start_choose_process_for(&mut self, index: usize, ctx: &egui::Context) {
        let Some(profile) = self.profiles.get(index) else {
            return;
        };
        if self.process_dialog.is_some() {
            return;
        }
        let profile_id = profile.id;
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = std::sync::Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-process-list".to_owned())
            .spawn(move || {
                let choices = platform.list_window_processes();
                let _ = tx.send(choices);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            eprintln!("process list: could not start the worker thread: {error}");
            return;
        }
        self.process_dialog = Some((profile_id, rx));
        self.process_reload_pending = false;
    }

    pub(super) fn start_process_list_refresh(&mut self, ctx: &egui::Context) {
        let Some(picker) = self.process_picker.as_ref() else {
            return;
        };
        if self.process_dialog.is_some() {
            return;
        }
        let profile_id = picker.profile_id;
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = std::sync::Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-process-list".to_owned())
            .spawn(move || {
                let choices = platform.list_window_processes();
                let _ = tx.send(choices);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            eprintln!("process list: could not start the worker thread: {error}");
            return;
        }
        self.process_dialog = Some((profile_id, rx));
        self.process_reload_pending = false;
    }

    pub(super) fn install_process_choices(
        &mut self,
        profile_id: u64,
        choices: Vec<ProcessChoice>,
        ctx: &egui::Context,
    ) {
        let textures = icon_textures_for(ctx, &choices);
        match self.process_picker.as_mut() {
            Some(picker) if picker.profile_id == profile_id => {
                if picker.choices != choices {
                    picker.choices = choices;
                    picker.icon_textures = textures;
                }
            }
            _ => {
                self.process_picker = Some(ProfilePicker {
                    profile_id,
                    choices,
                    icon_textures: textures,
                });
            }
        }
        if self.process_picker_watcher.is_none() {
            let wake_ctx = ctx.clone();
            self.process_picker_watcher = self
                .platform
                .start_window_watcher(Box::new(move || wake_ctx.request_repaint()));
        }
    }

    pub(super) fn poll_process_dialog(&mut self, ctx: &egui::Context) {
        let Some((profile_id, rx)) = self.process_dialog.as_ref() else {
            return;
        };
        let profile_id = *profile_id;
        match rx.try_recv() {
            Ok(choices) => {
                self.process_dialog = None;
                // The profile may have been removed while the list was built.
                if self.profiles.iter().any(|profile| profile.id == profile_id) {
                    self.install_process_choices(profile_id, choices, ctx);
                    if self.process_reload_pending && self.process_dialog.is_none() {
                        self.start_process_list_refresh(ctx);
                    }
                } else {
                    self.close_process_picker();
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.process_dialog = None;
            }
        }
    }

    pub(super) fn poll_process_picker_window_events(&mut self, ctx: &egui::Context) {
        let changed = self
            .process_picker_watcher
            .as_ref()
            .is_some_and(|watcher| watcher.changed());
        if !changed || self.process_picker.is_none() {
            return;
        }
        if self.process_dialog.is_some() {
            self.process_reload_pending = true;
        } else {
            self.start_process_list_refresh(ctx);
        }
    }

    pub(super) fn close_process_picker(&mut self) {
        self.process_picker = None;
        self.process_picker_watcher = None;
        self.process_dialog = None;
        self.process_reload_pending = false;
    }

    pub(super) fn process_owner_except(&self, process: &str, profile_id: u64) -> Option<String> {
        let normalized = profile_switch::normalize_process_name(process)?;
        self.profiles
            .iter()
            .find(|profile| {
                profile.id != profile_id
                    && profile
                        .process
                        .as_deref()
                        .and_then(profile_switch::normalize_process_name)
                        .as_deref()
                        == Some(normalized.as_str())
            })
            .map(|profile| profile.name.clone())
    }

    pub(super) fn set_profile_process_by_id(&mut self, profile_id: u64, process: Option<String>) {
        let Some(index) = self
            .profiles
            .iter()
            .position(|profile| profile.id == profile_id)
        else {
            return;
        };
        if let Some(process) = process.as_deref()
            && let Some(owner) = self.process_owner_except(process, profile_id)
        {
            self.process_binding_error = Some((profile_id, format!("Already bound to {owner}")));
            return;
        }
        if self
            .process_binding_error
            .as_ref()
            .is_some_and(|(id, _)| *id == profile_id)
        {
            self.process_binding_error = None;
        }
        if self.profiles[index].process == process {
            return;
        }
        self.profiles[index].process = process;
        self.refresh_process_state();
    }

    /// Re-evaluate the current foreground process after an edit that affects
    /// switching. This posts one message to the hook thread; there is no
    /// periodic polling.
    pub(super) fn refresh_process_state(&self) {
        if let Some(watcher) = self.process_watcher.as_ref() {
            watcher.refresh();
        }
    }

    pub(super) fn process_process_events(&mut self, _ctx: &egui::Context) {
        let Some(watcher) = self.process_watcher.as_ref() else {
            return;
        };
        let events = watcher.drain();
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                ProcessEvent::Foreground { exe } => self.apply_foreground_process(&exe),
            }
        }
    }

    pub(super) fn apply_foreground_process(&mut self, exe: &str) {
        let profiles: Vec<SwitchProfile> = self
            .profiles
            .iter()
            .map(|profile| SwitchProfile {
                id: profile.id,
                process: profile.process.clone(),
            })
            .collect();
        let active_profile_id = self
            .active_profile
            .and_then(|index| self.profiles.get(index))
            .map(|profile| profile.id);
        let fallback_profile_id = self
            .fallback_profile
            .and_then(|index| self.profiles.get(index))
            .map(|profile| profile.id);
        let action = profile_switch::resolve_switch(
            self.auto_switch_profiles,
            Some(exe),
            active_profile_id,
            &profiles,
            self.fallback_mode,
            fallback_profile_id,
        );
        if let Some(index) = apply_switch_action(
            action,
            &self.profiles,
            &mut self.active_profile,
            &mut self.hide_overlay,
        ) {
            self.select_profile(index);
        }
    }

    pub(super) fn process_picker_modal(&mut self, ctx: &egui::Context) {
        let Some(picker) = self.process_picker.as_ref() else {
            return;
        };
        let profile_id = picker.profile_id;
        let Some(profile_name) = self
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .map(|profile| profile.name.clone())
        else {
            self.close_process_picker();
            return;
        };
        let used_by: Vec<Option<String>> = picker
            .choices
            .iter()
            .map(|choice| self.process_owner_except(&choice.exe, profile_id))
            .collect();

        let mut chosen: Option<String> = None;
        let mut close_clicked = false;
        let list_height = PROCESS_PICKER_VISIBLE_ROWS as f32 * ROW_HEIGHT
            + (PROCESS_PICKER_VISIBLE_ROWS - 1) as f32 * PROCESS_PICKER_ROW_SPACING;
        let wheel_multiplier = (ROW_HEIGHT + PROCESS_PICKER_ROW_SPACING) / 40.0;
        let response = egui::Modal::new(egui::Id::unique("process_picker_modal")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(RichText::new("Choose running process").size(13.0).strong());
            ui.label(
                RichText::new(format!(
                    "Bind to profile: {}",
                    shorten_text(&profile_name, 44)
                ))
                .size(11.0)
                .color(GRAY),
            );
            ui.add_space(4.0);
            if picker.choices.is_empty() {
                ui.label(RichText::new("No running window processes found.").color(GRAY));
            } else {
                egui::ScrollArea::vertical()
                    .max_height(list_height)
                    .animated(false)
                    .wheel_scroll_multiplier(vec2(1.0, wheel_multiplier))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        scroll_sides(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = PROCESS_PICKER_ROW_SPACING;
                            for (index, choice) in picker.choices.iter().enumerate() {
                                let texture = picker.icon_textures.get(&choice.exe);
                                let owner = used_by[index].as_deref();
                                let clicked = ui
                                    .push_id(("process_picker_row", choice.exe.as_str()), |ui| {
                                        process_picker_row(ui, choice, texture, owner)
                                    })
                                    .inner;
                                if clicked {
                                    chosen = Some(choice.exe.clone());
                                }
                            }
                        });
                    });
            }
            ui.add_space(4.0);
            if ui
                .add_sized([ui.available_width(), 24.0], egui::Button::new("Cancel"))
                .clicked()
            {
                close_clicked = true;
            }
        });

        if let Some(exe) = chosen {
            self.close_process_picker();
            self.set_profile_process_by_id(profile_id, Some(exe));
        } else if close_clicked || response.should_close() {
            self.close_process_picker();
        }
    }
}
