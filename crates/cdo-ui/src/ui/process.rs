use std::collections::HashMap;

use eframe::egui;
use egui::{FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};

use cdo_core::profile_switch::{self, SwitchProfile};
use cdo_platform::ProcessChoice;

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

impl SettingsUi {
    /// Show or update the process picker modal for `profile_id`.
    pub fn install_process_choices(
        &mut self,
        profile_id: ProfileId,
        choices: Vec<ProcessChoice>,
        ctx: &egui::Context,
    ) {
        match self.process_picker.as_mut() {
            Some(picker) if picker.profile_id == profile_id => {
                if picker.choices != choices {
                    let textures = icon_textures_for(ctx, &choices);
                    picker.choices = choices;
                    picker.icon_textures = textures;
                }
            }
            _ => {
                let textures = icon_textures_for(ctx, &choices);
                self.process_picker = Some(ProfilePicker {
                    profile_id,
                    choices,
                    icon_textures: textures,
                });
            }
        }
    }

    /// Close the process picker modal.
    pub fn close_process_picker(&mut self) {
        self.process_picker = None;
    }

    pub(super) fn process_owner_except(
        &self,
        process: &str,
        profile_id: ProfileId,
    ) -> Option<String> {
        let normalized = profile_switch::normalize_process_name(process)?;
        let owner = self.profiles.iter().find(|profile| {
            profile
                .process
                .as_deref()
                .and_then(profile_switch::normalize_process_name)
                .as_deref()
                == Some(normalized.as_str())
        })?;
        (owner.id != profile_id).then(|| owner.name.clone())
    }

    /// Set or clear a profile's process binding, rejecting duplicates.
    /// A duplicate chosen in the process picker can be retried there.
    pub fn set_profile_process_by_id(&mut self, profile_id: ProfileId, process: Option<String>) {
        self.set_profile_process_with_retry(
            profile_id,
            process,
            DialogAction::RetryProcessPicker(profile_id),
        );
    }

    /// Set a process binding from the `Browse .exe...` dialog; a duplicate
    /// offers reopening the executable chooser.
    pub fn set_profile_process_by_id_from_exe(
        &mut self,
        profile_id: ProfileId,
        process: Option<String>,
    ) {
        self.set_profile_process_with_retry(
            profile_id,
            process,
            DialogAction::RetryExeBrowse(profile_id),
        );
    }

    fn set_profile_process_with_retry(
        &mut self,
        profile_id: ProfileId,
        process: Option<String>,
        retry_action: DialogAction,
    ) {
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
            self.push_yes_no_dialog(
                format!(
                    "Process \"{process}\" is already bound to {owner}.\n\nTry binding another process?\nYes — try again. No — keep the previous binding."
                ),
                retry_action,
                DialogAction::None,
            );
            return;
        }
        if self.profiles[index].process == process {
            return;
        }
        self.profiles[index].process = process;
        self.process_refresh_requested = true;
    }

    /// Apply a foreground executable change using the profile-switching rules.
    pub fn apply_foreground_process(&mut self, exe: &str) {
        self.apply_foreground_process_opt(Some(exe));
    }

    /// Resolve the foreground process once before the first overlay frame.
    /// `None` (no foreground window yet, for example when Windows launches the
    /// app from the Startup folder before the shell is ready) is treated as a
    /// non-matching process so fallback hides/switches process-bound profiles
    /// instead of briefly showing them until the first focus change.
    pub fn apply_startup_foreground_process(&mut self, exe: Option<&str>) {
        self.apply_foreground_process_opt(exe);
    }

    fn apply_foreground_process_opt(&mut self, exe: Option<&str>) {
        let profiles: Vec<SwitchProfile> = self
            .profiles
            .iter()
            .map(|profile| SwitchProfile {
                id: profile.id,
                process: profile.process.clone(),
            })
            .collect();
        let action = profile_switch::resolve_switch(
            self.auto_switch_profiles,
            exe,
            self.active_profile,
            &profiles,
            self.fallback_mode,
            self.fallback_profile,
        );
        if let Some(profile_id) = apply_switch_action(
            action,
            &self.profiles,
            &mut self.active_profile,
            &mut self.hide_overlay,
        ) && let Some(index) = self.profile_index(profile_id)
        {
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
        // Center the modal between the tab and footer separators instead of
        // the full 400x400 window; the anchor offset compensates for the
        // asymmetric popup margin and gives equal 3 px gaps above and below.
        const MODAL_CENTER_OFFSET_Y: f32 = 5.0;
        let modal_id = egui::Id::unique("process_picker_modal");
        let modal_area = egui::Modal::default_area(modal_id).anchor(
            egui::Align2::CENTER_CENTER,
            vec2(0.0, MODAL_CENTER_OFFSET_Y),
        );
        // One pixel less than the default 6 px vertical popup margin: with
        // the 1 px frame stroke this leaves 6 px outer padding top and bottom
        // (matching the 6 px section padding used elsewhere).
        let modal_frame =
            egui::Frame::popup(&ctx.style_of(ctx.theme())).inner_margin(egui::Margin {
                left: 6,
                right: 6,
                top: 5,
                bottom: 5,
            });
        let response = egui::Modal::new(modal_id)
            .area(modal_area)
            .frame(modal_frame)
            .show(ctx, |ui| {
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
                // Same subtle 1 px frame as the profile list in Profiles.
                egui::Frame::NONE
                    .stroke(Stroke::new(
                        1.0,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ))
                    .corner_radius(3)
                    .inner_margin(2)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if picker.choices.is_empty() {
                            ui.allocate_ui(vec2(ui.available_width(), list_height), |ui| {
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new("No running window processes found.")
                                            .color(GRAY),
                                    );
                                });
                            });
                        } else {
                            egui::ScrollArea::vertical()
                                .max_height(list_height)
                                .animated(false)
                                .wheel_scroll_multiplier(vec2(1.0, wheel_multiplier))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    scroll_sides(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y =
                                            PROCESS_PICKER_ROW_SPACING;
                                        for (index, choice) in picker.choices.iter().enumerate() {
                                            let texture = picker.icon_textures.get(&choice.exe);
                                            let owner = used_by[index].as_deref();
                                            let clicked = ui
                                                .push_id(
                                                    ("process_picker_row", choice.exe.as_str()),
                                                    |ui| {
                                                        process_picker_row(
                                                            ui, choice, texture, owner,
                                                        )
                                                    },
                                                )
                                                .inner;
                                            if clicked {
                                                chosen = Some(choice.exe.clone());
                                            }
                                        }
                                    });
                                });
                        }
                    });
                ui.add_space(2.0);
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
