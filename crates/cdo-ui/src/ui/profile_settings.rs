use eframe::egui;
use egui::{Align, Color32, FontId, Layout, RichText, Sense, Stroke, StrokeKind, pos2, vec2};

use cdo_core::geometry::{self};

use crate::preview_cache::PreviewEntry;

use super::util::*;
use super::widgets::*;
use super::*;

fn image_info_row(ui: &mut egui::Ui, text: &str, size: f32, color: Color32) {
    let font = FontId::proportional(size);
    let truncated = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, color)
        .size()
        .x
        > ui.available_width();
    let response = ui.add(
        egui::Label::new(RichText::new(text).size(size).color(color))
            .truncate()
            .show_tooltip_when_elided(false),
    );
    if truncated {
        with_wrapped_tooltip(response, &[text]);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn image_preview(
    ui: &mut egui::Ui,
    height: f32,
    has_image: bool,
    preview: Option<&PreviewEntry>,
    animated: Option<&egui::TextureHandle>,
    pending: bool,
    failed: bool,
    previews_enabled: bool,
) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), height.max(0.0)), Sense::hover());
    if let Some(texture) = animated {
        paint_texture_fit(ui.painter(), rect, texture);
        return;
    }
    if let Some(preview) = preview {
        paint_texture_fit(ui.painter(), rect, preview.texture());
        return;
    }

    // Empty/loading/error state: draw a frame so the preview area does not
    // look like an accidental hole in the group.
    let background = ui.visuals().extreme_bg_color;
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, background);
    painter.rect_stroke(rect, 4.0, border, StrokeKind::Inside);

    // The section background is already the frame. Keep the whole area free
    // for the image so non-square aspect ratios (e.g. 16:9) are not boxed in.
    let label = if failed {
        "Image error"
    } else if !previews_enabled && has_image {
        "Previews disabled"
    } else if pending {
        "Loading…"
    } else if has_image {
        "Preview"
    } else {
        "No image"
    };
    let label_color = if failed {
        ui.visuals().error_fg_color
    } else {
        GRAY
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.0),
        label_color,
    );
}

impl SettingsUi {
    pub(super) fn profile_settings_tab(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.selected_profile_index() else {
            self.selected_profile = None;
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Select a profile in the Profiles tab to edit it.").color(GRAY),
                );
            });
            return;
        };

        let mut profile = self.profiles[index].clone();
        let monitors = self.monitors.clone();
        let auto_switch_profiles = self.auto_switch_profiles;
        let mut selected_monitor = self.monitor_selection.min(monitors.len().saturating_sub(1));
        if profile.monitor >= monitors.len() && !monitors.is_empty() {
            profile.monitor = monitors.len() - 1;
        }
        if self.monitor_selection >= monitors.len() && !monitors.is_empty() {
            selected_monitor = profile.monitor;
        }

        let monitor_labels: Vec<String> = monitors
            .iter()
            .enumerate()
            .map(|(index, monitor)| format!("{}. {}", index + 1, monitor.label()))
            .collect();
        let monitor_size = monitors
            .get(profile.monitor)
            .map(|monitor| (monitor.width, monitor.height));
        let (half_width, half_height) = monitor_size
            .map(|(width, height)| (width / 2, height / 2))
            .unwrap_or((1280, 720));
        if let Some((width, height)) = monitor_size {
            profile.offset_x = geometry::clamp_offset(profile.offset_x, width);
            profile.offset_y = geometry::clamp_offset(profile.offset_y, height);
        }
        profile.scale = sanitize_scale(profile.scale);

        let previews_enabled = self.previews_enabled;
        let image_path = self.resolve_image_path(&profile);
        if previews_enabled {
            if self.animate_previews {
                self.previews.keep_animation(image_path.as_deref());
                if let Some(path) = &image_path {
                    // Lazy loading: only the preview of the profile open in
                    // Profile Settings is requested while this tab is visible.
                    // This variant also decodes downscaled GIF frames (for
                    // playback and for the duration / FPS shown in Image Info).
                    self.previews.request_animated(path.clone());
                }
            } else {
                // Animation disabled: release animation state and only decode
                // the static preview.
                self.previews.clear_animation_state();
                if let Some(path) = &image_path {
                    self.previews.request(path.clone());
                }
            }
        } else {
            self.previews.keep_animation(None);
        }
        let preview = if previews_enabled {
            image_path
                .as_ref()
                .and_then(|path| self.previews.entry(path))
        } else {
            None
        };
        let preview_error = if previews_enabled {
            image_path
                .as_ref()
                .and_then(|path| self.previews.error(path))
        } else {
            None
        };
        let preview_pending = previews_enabled
            && image_path
                .as_ref()
                .is_some_and(|path| self.previews.is_pending(path));
        // Animated GIF preview: only advanced while this tab is drawn; the
        // repaint request below schedules exactly the next frame boundary.
        let animated = if previews_enabled
            && self.animate_previews
            && let Some(path) = image_path.as_deref()
        {
            self.previews.animation_texture(path)
        } else {
            None
        };
        let animated_texture = animated.as_ref().map(|(texture, _)| texture.clone());
        let image_error = preview_error.as_deref();
        let info = preview.as_ref().map(PreviewEntry::info);
        let image_text = if profile.image.is_some() {
            image_display_name(profile.image.as_deref())
        } else {
            "No image selected".to_owned()
        };
        // Fixed three-line Image Info block: name, file details, and
        // animation info (or placeholders), so the card height never jumps
        // while previews load or change. Errors are shown in a modal dialog
        // so the narrow card does not truncate them.
        let meta_text = if let Some(info) = info {
            info.static_label()
        } else if preview_pending {
            "Loading…".to_owned()
        } else if profile.image.is_some() && !previews_enabled {
            "Previews disabled".to_owned()
        } else {
            "No file details".to_owned()
        };
        let data_text = if let Some(info) = info {
            if !self.animate_previews && matches!(info.format, "GIF" | "WebP") {
                "Animation preview off".to_owned()
            } else {
                info.animation_label()
                    .unwrap_or_else(|| "Not animated".to_owned())
            }
        } else if preview_pending {
            "Loading…".to_owned()
        } else if profile.image.is_some() && !previews_enabled {
            "No animation info".to_owned()
        } else {
            "No animation".to_owned()
        };
        let mut choose_image_clicked = false;
        let mut choose_process_clicked = false;
        let mut browse_exe_clicked = false;
        let original_process = profile.process.clone();
        let focus_name_field = std::mem::take(&mut self.focus_name_field);
        let mut name_field_focused = false;
        let bounds = ui.available_rect_before_wrap();
        let ctx = ui.ctx().clone();

        egui::ScrollArea::vertical()
            .id_salt("profile_settings_scroll")
            .auto_shrink([false, false])
            .scroll_bar_rect(inset_scroll_bar_rect(bounds))
            .show(ui, |ui| {
                scroll_sides(ui, |ui| {
                    ui.add_space(6.0);

                    section(ui, "Profile name", |ui| {
                        let width = ui.available_width().max(40.0);
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut profile.name)
                                .char_limit(MAX_PROFILE_NAME_CHARS)
                                .desired_width(width),
                        );
                        name_field_focused = response.has_focus();
                        if focus_name_field {
                            response.request_focus();
                        }
                    });

                    const BLOCK_HEIGHT: f32 = 222.0;
                    // Fixed Image Info body height (title plus three
                    // single-line rows) and the 6 px gap between the two
                    // right-column cards. Subtracting both plus the 14 px card
                    // chrome from BLOCK_HEIGHT keeps the Process binding card's
                    // bottom aligned with Image preview.
                    const IMAGE_INFO_CONTENT_HEIGHT: f32 = 67.0;
                    const COLUMN_CARD_GAP: f32 = 6.0;
                    const SECTION_CHROME: f32 = 14.0;
                    const PROCESS_BINDING_CONTENT_HEIGHT: f32 =
                        BLOCK_HEIGHT - IMAGE_INFO_CONTENT_HEIGHT - COLUMN_CARD_GAP - SECTION_CHROME;
                    let previous_item_spacing_y = ui.spacing().item_spacing.y;
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.columns(2, |columns| {
                        columns[0].spacing_mut().item_spacing.y = 0.0;
                        columns[1].spacing_mut().item_spacing.y = 0.0;
                        section_inline(&mut columns[0], "Image preview", BLOCK_HEIGHT, |ui| {
                            let button_height = 24.0;
                            let gap = 4.0;
                            let reserved = button_height + gap + ui.spacing().item_spacing.y;
                            let preview_height = (ui.available_height() - reserved).max(0.0);
                            image_preview(
                                ui,
                                preview_height,
                                profile.image.is_some(),
                                preview.as_ref(),
                                animated_texture.as_ref(),
                                preview_pending,
                                image_error.is_some(),
                                previews_enabled,
                            );

                            let remaining = (ui.available_height() - button_height).max(0.0);
                            ui.add_space(remaining);
                            choose_image_clicked = ui
                                .add_sized(
                                    [ui.available_width(), button_height],
                                    egui::Button::new("Choose image..."),
                                )
                                .clicked();
                        });

                        let name_color = if profile.image.is_some() {
                            columns[1].visuals().text_color()
                        } else {
                            GRAY
                        };
                        section_inline(
                            &mut columns[1],
                            "Image Info",
                            IMAGE_INFO_CONTENT_HEIGHT,
                            |ui| {
                                image_info_row(ui, &image_text, 12.0, name_color);
                                image_info_row(ui, &meta_text, 10.5, GRAY);
                                image_info_row(ui, &data_text, 10.5, GRAY);
                            },
                        );
                        columns[1].add_space(COLUMN_CARD_GAP);

                        section_inline(
                            &mut columns[1],
                            "Process binding",
                            PROCESS_BINDING_CONTENT_HEIGHT,
                            |ui| {
                                let bound = profile
                                    .process
                                    .clone()
                                    .unwrap_or_else(|| "Not bound".to_owned());
                                let bound_truncated = ui
                                    .painter()
                                    .layout_no_wrap(
                                        bound.clone(),
                                        FontId::proportional(11.5),
                                        ui.visuals().text_color(),
                                    )
                                    .size()
                                    .x
                                    > ui.available_width();
                                let bound_response = ui.add(
                                    egui::Label::new(RichText::new(&bound).size(11.5))
                                        .truncate()
                                        .show_tooltip_when_elided(false),
                                );
                                if bound_truncated {
                                    with_wrapped_tooltip(bound_response, &[&bound]);
                                }

                                let buttons_height = 3.0 * 22.0 + 2.0 * ui.spacing().item_spacing.y;
                                let remaining =
                                    (ui.available_height() - buttons_height - 4.0).max(0.0);
                                ui.add_space(remaining);
                                ui.add_enabled_ui(auto_switch_profiles, |ui| {
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 22.0],
                                            egui::Button::new("Choose running process..."),
                                        )
                                        .clicked()
                                    {
                                        choose_process_clicked = true;
                                    }
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 22.0],
                                            egui::Button::new("Browse .exe..."),
                                        )
                                        .clicked()
                                    {
                                        browse_exe_clicked = true;
                                    }
                                    let clear_clicked = ui
                                        .add_enabled_ui(profile.process.is_some(), |ui| {
                                            ui.add_sized(
                                                [ui.available_width(), 22.0],
                                                egui::Button::new("Clear binding"),
                                            )
                                            .clicked()
                                        })
                                        .inner;
                                    if clear_clicked {
                                        profile.process = None;
                                    }
                                });
                            },
                        );
                    });
                    ui.spacing_mut().item_spacing.y = previous_item_spacing_y;
                    ui.add_space(6.0);

                    section(ui, "Placement", |ui| {
                        ui.label(RichText::new("Monitor").size(11.0).color(GRAY));
                        if monitors.is_empty() {
                            ui.label(RichText::new("No monitors detected.").color(GRAY));
                        } else {
                            egui::Frame::NONE
                                .stroke(Stroke::new(
                                    1.0,
                                    ui.visuals().widgets.noninteractive.bg_stroke.color,
                                ))
                                .corner_radius(3)
                                .inner_margin(2)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for (monitor_index, label) in monitor_labels.iter().enumerate()
                                    {
                                        let (rect, response) = ui.allocate_exact_size(
                                            vec2(ui.available_width(), 24.0),
                                            Sense::click(),
                                        );
                                        let visuals = ui.visuals().clone();
                                        let selected = selected_monitor == monitor_index;
                                        let active = profile.monitor == monitor_index;

                                        let background = if selected {
                                            visuals.selection.bg_fill.linear_multiply(0.26)
                                        } else if response.hovered() {
                                            visuals.widgets.hovered.weak_bg_fill
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        if background != Color32::TRANSPARENT {
                                            ui.painter().rect_filled(rect, 2.0, background);
                                        }
                                        if selected {
                                            ui.painter().rect_stroke(
                                                rect.shrink(0.5),
                                                2.0,
                                                Stroke::new(1.0, visuals.selection.stroke.color),
                                                StrokeKind::Inside,
                                            );
                                        }

                                        let text_left = rect.left() + 8.0;
                                        let text_right = if active {
                                            rect.right() - 62.0
                                        } else {
                                            rect.right() - 10.0
                                        };
                                        let text_width = (text_right - text_left).max(0.0);
                                        let (label_text, label_truncated) = ellipsize(
                                            ui.painter(),
                                            label,
                                            FontId::proportional(11.5),
                                            visuals.text_color(),
                                            text_width,
                                        );
                                        ui.painter().text(
                                            pos2(text_left, rect.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            &label_text,
                                            FontId::proportional(11.5),
                                            visuals.text_color(),
                                        );

                                        if active {
                                            ui.painter().text(
                                                pos2(rect.right() - 14.0, rect.center().y),
                                                egui::Align2::RIGHT_CENTER,
                                                "overlay",
                                                FontId::proportional(10.5),
                                                GREEN,
                                            );
                                            ui.painter().circle_filled(
                                                pos2(rect.right() - 7.0, rect.center().y),
                                                3.0,
                                                GREEN,
                                            );
                                        }

                                        if response.clicked() || response.double_clicked() {
                                            response.request_focus();
                                            selected_monitor = monitor_index;
                                            if response.double_clicked() {
                                                profile.monitor = monitor_index;
                                                if let Some((width, height)) = monitors
                                                    .get(monitor_index)
                                                    .map(|monitor| (monitor.width, monitor.height))
                                                {
                                                    profile.offset_x = geometry::clamp_offset(
                                                        profile.offset_x,
                                                        width,
                                                    );
                                                    profile.offset_y = geometry::clamp_offset(
                                                        profile.offset_y,
                                                        height,
                                                    );
                                                }
                                            }
                                        }
                                        if label_truncated {
                                            with_wrapped_tooltip(response, &[label]);
                                        }
                                    }
                                });
                        }

                        ui.add_space(6.0);
                        axis_control(
                            ui,
                            "Offset X",
                            &mut profile.offset_x,
                            -half_width,
                            half_width,
                        );
                        ui.add_space(5.0);
                        axis_control(
                            ui,
                            "Offset Y",
                            &mut profile.offset_y,
                            -half_height,
                            half_height,
                        );
                    });

                    ui.add_space(0.0);

                    section(ui, "Scale", |ui| {
                        ui.spacing_mut().slider_width = ui.available_width();
                        ui.add(
                            egui::Slider::new(&mut profile.scale, 0.0..=2.0)
                                .show_value(false)
                                .step_by(0.01),
                        );
                        slider_endpoints(ui, "0.00", "1.00", "2.00");
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            stepper_f32(ui, &mut profile.scale, 0.0, 2.0, 0.01);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_sized([52.0, 22.0], egui::Button::new("Reset"))
                                    .clicked()
                                {
                                    profile.scale = 1.0;
                                }
                            });
                        });
                    });
                });
            });

        if !name_field_focused {
            profile.name = sanitize_profile_name(&profile.name, index);
        }
        self.monitor_selection = selected_monitor;
        let process_changed = original_process != profile.process;
        let profile_id = profile.id;
        self.profiles[index] = profile;
        if process_changed {
            self.process_refresh_requested = true;
        }
        if choose_process_clicked {
            self.pending_process_dialog = Some(profile_id);
        }
        if browse_exe_clicked {
            self.pending_exe_dialog = Some(profile_id);
        }
        if choose_image_clicked {
            self.pending_image_dialog = Some(profile_id);
        }
        if let Some((_, next_frame)) = animated
            && ctx.input(|input| input.viewport().focused != Some(false))
        {
            // Wake up exactly at the next animation frame boundary. While the
            // window is unfocused playback is paused and no repaints are
            // scheduled; focus gain resumes from the same frame.
            ctx.request_repaint_after(next_frame);
        }
    }
}
