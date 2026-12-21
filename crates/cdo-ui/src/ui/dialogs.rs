use eframe::egui;
use egui::{Align2, RichText, vec2};

use cdo_core::ids::ProfileId;

use super::*;

/// Action performed when a modal message dialog is confirmed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum DialogAction {
    #[default]
    None,
    /// Reopen the image chooser for the profile.
    RetryImage(ProfileId),
    /// Reopen the executable chooser for the profile.
    RetryExeBrowse(ProfileId),
    /// Reopen the running-process picker for the profile.
    RetryProcessPicker(ProfileId),
    /// Return to hotkey capture for the slot.
    RetryHotkeyCapture(HotkeySlot),
    /// Retry decoding a failed preview.
    RetryPreview(PathBuf),
}

#[derive(Clone, Debug)]
pub(super) struct MessageDialog {
    pub(super) message: String,
    pub(super) yes_no: bool,
    pub(super) yes_action: DialogAction,
    pub(super) no_action: DialogAction,
}

impl SettingsUi {
    pub(super) fn push_dialog(&mut self, dialog: MessageDialog) {
        if self.hotkey_capture.is_some() {
            self.cancel_hotkey_capture();
        }
        // Stack order: the newest dialog is at the front and becomes visible
        // immediately, while earlier dialogs stay queued underneath.
        self.dialogs.push_front(dialog);
    }

    /// Queue an informational dialog with a single OK button.
    pub fn show_info_dialog(&mut self, message: impl Into<String>) {
        self.push_dialog(MessageDialog {
            message: message.into(),
            yes_no: false,
            yes_action: DialogAction::None,
            no_action: DialogAction::None,
        });
    }

    pub(super) fn push_yes_no_dialog(
        &mut self,
        message: impl Into<String>,
        yes_action: DialogAction,
        no_action: DialogAction,
    ) {
        self.push_dialog(MessageDialog {
            message: message.into(),
            yes_no: true,
            yes_action,
            no_action,
        });
    }

    /// True while at least one message dialog is waiting to be dismissed.
    pub fn has_dialogs(&self) -> bool {
        !self.dialogs.is_empty()
    }

    fn apply_dialog_action(&mut self, action: DialogAction) {
        match action {
            DialogAction::None => {}
            DialogAction::RetryImage(profile_id) => {
                if self.profile_index(profile_id).is_some() {
                    self.pending_image_dialog = Some(profile_id);
                }
            }
            DialogAction::RetryExeBrowse(profile_id) => {
                if self.profile_index(profile_id).is_some() {
                    self.pending_exe_dialog = Some(profile_id);
                }
            }
            DialogAction::RetryProcessPicker(profile_id) => {
                if self.profile_index(profile_id).is_some() {
                    self.pending_process_dialog = Some(profile_id);
                }
            }
            DialogAction::RetryHotkeyCapture(slot) => {
                let enabled = match slot {
                    HotkeySlot::Global(index) => self
                        .global_hotkeys
                        .get(index)
                        .is_some_and(|hotkey| hotkey.enabled),
                    HotkeySlot::Profile(index) => self
                        .profile_hotkeys
                        .get(index)
                        .is_some_and(|hotkey| hotkey.enabled),
                };
                if enabled {
                    self.tab = Tab::Hotkeys;
                    self.hotkey_capture = Some(slot);
                    self.hotkey_capture_rect = None;
                }
            }
            DialogAction::RetryPreview(path) => {
                self.notified_preview_errors.remove(&path);
                self.previews.reload(path);
            }
        }
    }

    /// Report invalid/conflicting hotkeys and duplicate process bindings
    /// loaded from a hand-edited configuration, once at startup.
    pub(super) fn queue_startup_config_dialogs(&mut self) {
        let mut messages = Vec::new();
        let mut owners: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for profile in &self.profiles {
            let Some(process) = profile
                .process
                .as_deref()
                .and_then(cdo_core::profile_switch::normalize_process_name)
            else {
                continue;
            };
            if let Some(owner) = owners.get(&process) {
                messages.push(format!(
                    "{}: process {process} is already bound to {owner}; this binding is ignored.",
                    profile.name
                ));
            } else {
                owners.insert(process, profile.name.clone());
            }
        }
        messages.extend(self.hotkey_config_messages());
        if messages.is_empty() {
            return;
        }
        self.show_info_dialog(format!(
            "Some configuration entries could not be applied:\n{}",
            messages.join("\n")
        ));
    }

    pub(super) fn message_dialog_modal(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialogs.front() else {
            return;
        };
        let dialog = dialog.clone();
        const MODAL_CENTER_OFFSET_Y: f32 = 5.0;
        let modal_id = egui::Id::unique("message_dialog_modal");
        let modal_area = egui::Modal::default_area(modal_id)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, MODAL_CENTER_OFFSET_Y));
        let modal_frame =
            egui::Frame::popup(&ctx.style_of(ctx.theme())).inner_margin(egui::Margin {
                left: 6,
                right: 6,
                top: 5,
                bottom: 5,
            });

        let mut decision: Option<bool> = None;
        let response = egui::Modal::new(modal_id)
            .area(modal_area)
            .frame(modal_frame)
            .show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(RichText::new("Custom Desktop Overlay").size(13.0).strong());
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(&dialog.message).size(11.5)).wrap());
                ui.add_space(8.0);

                let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
                if enter {
                    decision = Some(dialog.yes_no);
                } else if escape {
                    decision = Some(false);
                }

                if dialog.yes_no {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let width = ((ui.available_width() - 4.0) / 2.0).max(1.0);
                        if ui
                            .add_sized([width, 24.0], egui::Button::new("Yes"))
                            .clicked()
                        {
                            decision = Some(true);
                        }
                        if ui
                            .add_sized([width, 24.0], egui::Button::new("No"))
                            .clicked()
                        {
                            decision = Some(false);
                        }
                    });
                } else if ui
                    .add_sized([ui.available_width(), 24.0], egui::Button::new("OK"))
                    .clicked()
                {
                    decision = Some(false);
                }
            });

        if decision.is_none() && !response.should_close() {
            return;
        }
        let Some(dialog) = self.dialogs.pop_front() else {
            return;
        };
        let action = if dialog.yes_no {
            if decision == Some(true) {
                dialog.yes_action
            } else {
                dialog.no_action
            }
        } else {
            DialogAction::None
        };
        self.apply_dialog_action(action);
        ctx.request_repaint();
    }
}
