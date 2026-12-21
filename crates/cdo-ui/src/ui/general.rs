use eframe::egui;
use egui::FontId;

use cdo_core::profile_switch::FallbackMode;

use super::widgets::*;
use super::*;

impl SettingsUi {
    pub(super) fn general_tab(&mut self, ui: &mut egui::Ui) {
        let mut refresh_process = false;
        let bounds = ui.available_rect_before_wrap();
        egui::ScrollArea::vertical()
            .id_salt("general_scroll")
            .auto_shrink([false, false])
            .scroll_bar_rect(inset_scroll_bar_rect(bounds))
            .show(ui, |ui| {
                scroll_sides(ui, |ui| {
                    ui.add_space(6.0);
                    section(ui, "Appearance", |ui| {
                        let label = if self.dark {
                            "Theme: Dark"
                        } else {
                            "Theme: Light"
                        };
                        if ui
                            .add_sized([ui.available_width(), 24.0], egui::Button::new(label))
                            .clicked()
                        {
                            self.dark = !self.dark;
                            self.apply_theme(ui.ctx());
                        }
                    });

                    ui.add_space(0.0);

                    section(ui, "Previews", |ui| {
                        ui.checkbox(&mut self.previews_enabled, "Show image previews");
                        if !self.previews_enabled {
                            // Release cached preview textures and animated GIF frames
                            // immediately instead of waiting for the next logic pass.
                            self.previews.clear();
                        }
                        ui.add_enabled_ui(self.previews_enabled, |ui| {
                            if ui
                                .checkbox(
                                    &mut self.animate_previews,
                                    "Animate GIF/WebP previews in Profile Settings",
                                )
                                .changed()
                                && !self.animate_previews
                            {
                                self.previews.clear_animation_state();
                            }
                        });
                    });

                    ui.add_space(0.0);

                    section(ui, "Profile switching", |ui| {
                        if ui
                            .checkbox(
                                &mut self.auto_switch_profiles,
                                "Switch profiles by focused process",
                            )
                            .changed()
                        {
                            refresh_process = true;
                        }

                        ui.add_enabled_ui(self.auto_switch_profiles, |ui| {
                            let label_font = FontId::proportional(13.0);
                            let label_color = ui.visuals().text_color();
                            let text_width = |text: &str| {
                                ui.painter()
                                    .layout_no_wrap(
                                        text.to_owned(),
                                        label_font.clone(),
                                        label_color,
                                    )
                                    .size()
                                    .x
                            };
                            // Both rows start with their labels at the left edge. The
                            // profile combo is wider by the difference in label widths
                            // so both combos end on the same vertical line.
                            let fallback_label_width = text_width("If no profile matches:").round();
                            let profile_label_width = text_width("Profile").round();
                            let profile_combo_width =
                                COMBO_WIDTH + (fallback_label_width - profile_label_width).max(0.0);

                            ui.horizontal(|ui| {
                                ui.label("If no profile matches:");
                                if let Some(mode) = thin_combo(
                                    ui,
                                    "fallback_mode",
                                    COMBO_WIDTH,
                                    self.fallback_mode,
                                    self.fallback_mode.label(),
                                    || {
                                        FallbackMode::ALL
                                            .into_iter()
                                            .map(|mode| (mode, mode.label().to_owned()))
                                            .collect()
                                    },
                                ) {
                                    self.fallback_mode = mode;
                                    refresh_process = true;
                                }
                            });

                            ui.add_enabled_ui(
                                self.fallback_mode == FallbackMode::ShowProfile
                                    && !self.profiles.is_empty(),
                                |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label("Profile");
                                        let selected_id = self
                                            .fallback_profile
                                            .filter(|id| self.profile_index(*id).is_some());
                                        let selected_text = selected_id
                                            .and_then(|id| self.profile_index(id))
                                            .map(|index| self.profiles[index].name.clone())
                                            .unwrap_or_else(|| "No profiles".to_owned());
                                        if let Some(choice) = thin_combo(
                                            ui,
                                            "fallback_profile",
                                            profile_combo_width,
                                            selected_id,
                                            &selected_text,
                                            || {
                                                self.profiles
                                                    .iter()
                                                    .map(|profile| {
                                                        (Some(profile.id), profile.name.clone())
                                                    })
                                                    .collect()
                                            },
                                        ) {
                                            self.fallback_profile = choice;
                                            refresh_process = true;
                                        }
                                    });
                                },
                            );
                        });
                    });
                });
            });
        if refresh_process {
            self.process_refresh_requested = true;
        }
    }
}
