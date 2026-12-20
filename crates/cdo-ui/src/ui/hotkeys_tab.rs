use std::collections::HashMap;

use eframe::egui;
use egui::{Align, FontId, Layout, Margin, Rect, RichText, Sense, Stroke, pos2, vec2};

use cdo_core::hotkeys;
use cdo_platform::{HotkeyBinding, HotkeyEvent};

use super::util::*;
use super::widgets::*;
use super::*;

#[derive(Default)]
pub(super) struct HotkeyRowResponse {
    pub(super) capture_clicked: bool,
    pub(super) reset_clicked: bool,
    pub(super) changed: bool,
    pub(super) enable_blocked: bool,
    pub(super) key_rect: Option<Rect>,
}

/// Result of looking at one frame of keyboard/pointer input while capturing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CaptureInput {
    None,
    Cancel,
    Invalid(&'static str),
    Captured(String),
}

pub(super) fn is_modifier_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::ShiftLeft
            | egui::Key::ShiftRight
            | egui::Key::ControlLeft
            | egui::Key::ControlRight
            | egui::Key::AltLeft
            | egui::Key::AltRight
            | egui::Key::SuperLeft
            | egui::Key::SuperRight
    )
}

pub(super) fn key_code_from_egui(key: egui::Key) -> Option<hotkeys::KeyCode> {
    use hotkeys::{Punctuation, SpecialKey};
    let special = match key {
        egui::Key::Tab => Some(SpecialKey::Tab),
        egui::Key::Enter => Some(SpecialKey::Enter),
        egui::Key::Backspace => Some(SpecialKey::Backspace),
        egui::Key::Escape => Some(SpecialKey::Escape),
        egui::Key::Space => Some(SpecialKey::Space),
        egui::Key::Delete => Some(SpecialKey::Delete),
        egui::Key::Insert => Some(SpecialKey::Insert),
        egui::Key::Home => Some(SpecialKey::Home),
        egui::Key::End => Some(SpecialKey::End),
        egui::Key::PageUp => Some(SpecialKey::PageUp),
        egui::Key::PageDown => Some(SpecialKey::PageDown),
        egui::Key::ArrowLeft => Some(SpecialKey::Left),
        egui::Key::ArrowUp => Some(SpecialKey::Up),
        egui::Key::ArrowRight => Some(SpecialKey::Right),
        egui::Key::ArrowDown => Some(SpecialKey::Down),
        egui::Key::CapsLock => Some(SpecialKey::CapsLock),
        egui::Key::PrintScreen => Some(SpecialKey::PrintScreen),
        egui::Key::Pause => Some(SpecialKey::Pause),
        egui::Key::ScrollLock => Some(SpecialKey::ScrollLock),
        egui::Key::NumLock => Some(SpecialKey::NumLock),
        egui::Key::Menu => Some(SpecialKey::Menu),
        _ => None,
    };
    if let Some(special) = special {
        return Some(hotkeys::KeyCode::Special(special));
    }
    let punctuation = match key {
        egui::Key::Backtick => Some(Punctuation::Backquote),
        egui::Key::Minus => Some(Punctuation::Minus),
        egui::Key::Equals => Some(Punctuation::Equals),
        egui::Key::OpenBracket => Some(Punctuation::OpenBracket),
        egui::Key::CloseBracket => Some(Punctuation::CloseBracket),
        egui::Key::Backslash => Some(Punctuation::Backslash),
        egui::Key::Semicolon => Some(Punctuation::Semicolon),
        egui::Key::Quote => Some(Punctuation::Quote),
        egui::Key::Comma => Some(Punctuation::Comma),
        egui::Key::Period => Some(Punctuation::Period),
        egui::Key::Slash => Some(Punctuation::Slash),
        _ => None,
    };
    if let Some(punctuation) = punctuation {
        return Some(hotkeys::KeyCode::Punctuation(punctuation));
    }
    let name = key.name();
    let bytes = name.as_bytes();
    match bytes {
        [letter] if letter.is_ascii_uppercase() => Some(hotkeys::KeyCode::Letter(*letter)),
        [digit] if digit.is_ascii_digit() => Some(hotkeys::KeyCode::Digit(*digit)),
        _ => {
            let number: u8 = name.strip_prefix('F')?.parse().ok()?;
            (1..=24)
                .contains(&number)
                .then_some(hotkeys::KeyCode::Function(number))
        }
    }
}

/// Convert one captured physical key press into a canonical shortcut string,
/// or explain why it cannot be used as a global hotkey.
pub(super) fn captured_shortcut(
    key: egui::Key,
    modifiers: egui::Modifiers,
) -> Result<String, &'static str> {
    let Some(key_code) = key_code_from_egui(key) else {
        return Err("Use A–Z, 0–9, F1–F24, Tab/arrows or punctuation");
    };
    let parsed = hotkeys::ParsedHotkey {
        ctrl: modifiers.ctrl,
        alt: modifiers.alt,
        shift: modifiers.shift,
        win: false,
        key: key_code,
    };
    if parsed.is_valid() {
        Ok(parsed.format())
    } else {
        Err("Add Ctrl, Alt or Shift")
    }
}

/// Inspect one frame of input while a shortcut is being captured.
///
/// All key and text events are swallowed so they neither reach widgets nor
/// trigger egui navigation. A click on the field being captured does not
/// cancel capture (the caller ignores a repeated click there; right-clicks are
/// handled before this). A click anywhere else or plain Esc cancels capture
/// (the click is left in the input so the clicked widget still works).
pub(super) fn take_capture_input(
    input: &mut egui::InputState,
    capture_rect: Option<Rect>,
) -> CaptureInput {
    let mut outcome = CaptureInput::None;
    let mut pointer_outside = false;
    input.events.retain(|event| match event {
        egui::Event::PointerButton { pos, pressed, .. } => {
            if *pressed && !capture_rect.is_some_and(|rect| rect.contains(*pos)) {
                pointer_outside = true;
            }
            true
        }
        egui::Event::Key {
            key,
            physical_key,
            pressed,
            repeat,
            modifiers,
        } => {
            if !*pressed || *repeat {
                return false;
            }
            if *key == egui::Key::Escape
                && !modifiers.ctrl
                && !modifiers.alt
                && !modifiers.shift
                && !modifiers.command
            {
                outcome = CaptureInput::Cancel;
                return false;
            }
            // Physical key position keeps shortcuts independent of keyboard
            // layout and Shift (Shift+1 is Key::Num1, not Exclamationmark;
            // the key left of 1 is Backtick/ё on any layout).
            let mapped = physical_key.unwrap_or(*key);
            if is_modifier_key(*key) || is_modifier_key(mapped) {
                return false;
            }
            outcome = match captured_shortcut(mapped, *modifiers) {
                Ok(shortcut) => CaptureInput::Captured(shortcut),
                Err(message) => CaptureInput::Invalid(message),
            };
            false
        }
        egui::Event::Text(_) => false,
        _ => true,
    });
    if pointer_outside {
        return CaptureInput::Cancel;
    }
    outcome
}

/// Inline error under a hotkey row: invalid/conflicting stored shortcut or
/// the OS registration error for this row's action.
pub(super) fn hotkey_row_error(
    row: &hotkeys::ResolvedHotkey,
    action_id: Option<i32>,
    labels: &[String],
    registration_errors: &HashMap<i32, String>,
) -> Option<String> {
    if row.invalid {
        return Some("Invalid shortcut".to_owned());
    }
    if let Some(owner) = row.conflict_with {
        let owner_label = labels
            .get(owner)
            .map(String::as_str)
            .unwrap_or("another shortcut");
        return Some(format!("Conflict with {owner_label}"));
    }
    if !row.also_used_by.is_empty() {
        let names: Vec<&str> = row
            .also_used_by
            .iter()
            .map(|&index| {
                labels
                    .get(index)
                    .map(String::as_str)
                    .unwrap_or("another shortcut")
            })
            .collect();
        return Some(format!("Also used by {}", names.join(", ")));
    }
    if let Some(error) = action_id.and_then(|id| registration_errors.get(&id)) {
        return Some(format!("Unavailable: {error}"));
    }
    None
}

/// Content height of a hotkey card header. The first card starts at the top
/// of the viewport, so its header puts the first row on the row grid 27 px
/// below; each following card's header is shorter by its border, bottom
/// padding and gap, keeping every section's rows on the same grid.
pub(super) fn hotkey_section_header_height(first: bool) -> f32 {
    const BORDER: f32 = 1.0;
    if first {
        HOTKEY_ROW_HEIGHT - BORDER
    } else {
        HOTKEY_ROW_HEIGHT - 2.0 * BORDER - HOTKEY_CARD_BOTTOM_PADDING - HOTKEY_CARD_GAP
    }
}

/// Header height for a card starting at `offset` from the list content top.
/// If the previous card grew (for example by an error line), the header gains
/// the few pixels needed to put this card's first row back on the row grid.
pub(super) fn snapped_hotkey_header_height(offset: f32) -> f32 {
    const BORDER: f32 = 1.0;
    let base = hotkey_section_header_height(false);
    let row_top = offset + BORDER + base;
    let remainder = row_top.rem_euclid(HOTKEY_ROW_HEIGHT);
    if remainder.abs() < 1.0e-3 {
        base
    } else {
        base + (HOTKEY_ROW_HEIGHT - remainder)
    }
}

/// Boxed hotkey group. Hotkey rows and error lines are laid out on the
/// [`HOTKEY_ROW_HEIGHT`] grid; the card has inner bottom padding below the
/// last row and a small gap before the next card.
pub(super) fn hotkey_section(
    ui: &mut egui::Ui,
    title: &str,
    header_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Rect {
    const BORDER: f32 = 1.0;
    let response = egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(Stroke::new(
            BORDER,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(4)
        .inner_margin(Margin {
            left: 7,
            right: 7,
            top: 0,
            bottom: HOTKEY_CARD_BOTTOM_PADDING as i8,
        })
        .outer_margin(Margin {
            left: 0,
            right: 0,
            top: 0,
            bottom: HOTKEY_CARD_GAP as i8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), header_height),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(RichText::new(title).size(12.0).color(GRAY).strong());
                },
            );
            add_contents(ui);
        });
    response.response.rect
}

pub(super) fn hotkey_message_row(ui: &mut egui::Ui, text: &str) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), HOTKEY_ROW_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(RichText::new(text).color(GRAY));
        },
    );
}

/// Inline hotkey error sits on a compact extra line right under its row;
/// too long text is ellipsized with the full message in a wrapped tooltip.
pub(super) fn hotkey_note_row(ui: &mut egui::Ui, note: &str) {
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), HOTKEY_ERROR_HEIGHT),
        Sense::hover(),
    );
    let font = FontId::proportional(HOTKEY_ERROR_FONT_SIZE);
    let color = ui.visuals().error_fg_color;
    let text_left = rect.left() + 24.0;
    let max_width = (rect.right() - text_left).max(0.0);
    let (text, truncated) = ellipsize(ui.painter(), note, font.clone(), color, max_width);
    ui.painter().text(
        pos2(text_left, rect.center().y),
        egui::Align2::LEFT_CENTER,
        &text,
        font,
        color,
    );
    if truncated {
        with_wrapped_tooltip(response, &[note]);
    }
}

pub(super) fn hotkey_row(
    ui: &mut egui::Ui,
    hotkey: &mut Hotkey,
    capturing: bool,
    note: Option<&str>,
    enable_conflict: Option<&str>,
) -> HotkeyRowResponse {
    let mut response = HotkeyRowResponse::default();
    let row_size = vec2(ui.available_width(), HOTKEY_ROW_HEIGHT);
    ui.allocate_ui_with_layout(row_size, Layout::left_to_right(Align::Center), |ui| {
        if ui.checkbox(&mut hotkey.enabled, "").changed() {
            if hotkey.enabled && enable_conflict.is_some() {
                // Enabling would register a second hotkey for a shortcut that
                // is already active; keep it off and show who owns it.
                hotkey.enabled = false;
                response.enable_blocked = true;
            } else {
                response.changed = true;
            }
        }
        let reserve = if capturing { 185.0 } else { 170.0 };
        let label_width = (ui.available_width() - reserve).max(40.0);
        let label_truncated = ui
            .painter()
            .layout_no_wrap(
                hotkey.label.clone(),
                FontId::proportional(13.0),
                ui.visuals().text_color(),
            )
            .size()
            .x
            > label_width;
        let label = ui
            .allocate_ui_with_layout(
                vec2(label_width, 18.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(&hotkey.label).size(13.0))
                            .truncate()
                            .show_tooltip_when_elided(false),
                    )
                },
            )
            .inner;
        if label_truncated {
            with_wrapped_tooltip(label, &[&hotkey.label]);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Reset").clicked() {
                response.reset_clicked = true;
            }
            let key_text = if capturing {
                "Press keys…".to_owned()
            } else if hotkey.key.is_empty() {
                "—".to_owned()
            } else {
                shorten_text(&hotkey.key, 14)
            };
            let key_truncated = !capturing && hotkey.key.chars().count() > 14;
            let key_response = ui.add_enabled(hotkey.enabled, egui::Button::new(&key_text));
            response.key_rect = Some(key_response.rect);
            if key_response.clicked() {
                response.capture_clicked = true;
            }
            if key_truncated {
                with_wrapped_tooltip(key_response, &[&hotkey.key, "Right-click to clear"]);
            } else if capturing {
                key_response.on_hover_text("Press a shortcut · Esc cancels · right-click clears");
            } else if hotkey.enabled {
                key_response.on_hover_text("Click to capture · right-click to clear");
            } else {
                key_response.on_hover_text("Enable to capture · right-click to clear");
            }
        });
    });
    if let Some(note) = note {
        hotkey_note_row(ui, note);
    }
    response
}

impl OverlayApp {
    pub(super) fn hotkey_mut(&mut self, slot: HotkeySlot) -> Option<&mut Hotkey> {
        match slot {
            HotkeySlot::Global(index) => self.global_hotkeys.get_mut(index),
            HotkeySlot::Profile(index) => self.profile_hotkeys.get_mut(index),
        }
    }

    pub(super) fn set_hotkey_key(&mut self, slot: HotkeySlot, key: String) {
        if let Some(hotkey) = self.hotkey_mut(slot) {
            hotkey.key = key;
        }
    }

    /// Label of the action owning `slot`, used in conflict messages.
    pub(super) fn hotkey_slot_label(&self, slot: HotkeySlot) -> String {
        match slot {
            HotkeySlot::Global(index) => self
                .global_hotkeys
                .get(index)
                .map(|hotkey| hotkey.label.clone())
                .unwrap_or_else(|| "another action".to_owned()),
            HotkeySlot::Profile(index) => self
                .profiles
                .get(index)
                .map(|profile| format!("Show {}", profile.name))
                .or_else(|| {
                    self.profile_hotkeys
                        .get(index)
                        .map(|hotkey| hotkey.label.clone())
                })
                .unwrap_or_else(|| "another action".to_owned()),
        }
    }

    /// Find the enabled row (other than `exclude`) that already has
    /// `canonical` assigned. Disabled rows are inactive and do not occupy
    /// their shortcut; enabling one that collides is refused separately.
    pub(super) fn hotkey_owner_of(&self, exclude: HotkeySlot, canonical: &str) -> Option<String> {
        let matches = |slot: HotkeySlot, hotkey: &Hotkey| -> Option<String> {
            if slot == exclude || !hotkey.enabled {
                return None;
            }
            let key = hotkeys::normalize(&hotkey.key)?;
            if key != canonical {
                return None;
            }
            Some(self.hotkey_slot_label(slot))
        };

        for (index, hotkey) in self.global_hotkeys.iter().enumerate() {
            if let Some(owner) = matches(HotkeySlot::Global(index), hotkey) {
                return Some(owner);
            }
        }
        for (index, hotkey) in self.profile_hotkeys.iter().enumerate() {
            if let Some(owner) = matches(HotkeySlot::Profile(index), hotkey) {
                return Some(owner);
            }
        }
        None
    }

    /// Owner of a disabled row's shortcut if that row cannot be enabled right
    /// now because an enabled row already registers the same combination.
    pub(super) fn enable_conflict_for(&self, slot: HotkeySlot, hotkey: &Hotkey) -> Option<String> {
        if hotkey.enabled {
            return None;
        }
        let canonical = hotkeys::normalize(&hotkey.key)?;
        self.hotkey_owner_of(slot, &canonical)
    }

    /// Resolve every hotkey row (global rows first, then profile rows) against
    /// the others: canonical shortcut, invalid flag and conflict owner.
    pub(super) fn resolved_hotkeys(&self) -> Vec<hotkeys::ResolvedHotkey> {
        let mut rows: Vec<(&str, bool)> = self
            .global_hotkeys
            .iter()
            .map(|hotkey| (hotkey.key.as_str(), hotkey.enabled))
            .collect();
        rows.extend(
            self.profile_hotkeys
                .iter()
                .map(|hotkey| (hotkey.key.as_str(), hotkey.enabled)),
        );
        hotkeys::resolve(&rows)
    }

    /// Bindings that should currently be registered with the OS: enabled,
    /// valid and conflict-free rows, mapped to their action IDs.
    pub(super) fn desired_hotkey_bindings(&self) -> Vec<HotkeyBinding> {
        let resolved = self.resolved_hotkeys();
        let global_count = self.global_hotkeys.len();
        let mut bindings = Vec::new();
        for (index, row) in resolved.iter().enumerate() {
            let Some(key) = row.canonical.as_ref() else {
                continue;
            };
            let action_id = if index < global_count {
                match self
                    .global_hotkeys
                    .get(index)
                    .and_then(|hotkey| global_hotkey_action_id(&hotkey.id))
                {
                    Some(id) => id,
                    None => continue,
                }
            } else {
                let profile_index = index - global_count;
                let Ok(offset) = i32::try_from(profile_index) else {
                    continue;
                };
                match PROFILE_HOTKEY_ACTION_BASE.checked_add(offset) {
                    Some(id) => id,
                    None => continue,
                }
            };
            bindings.push(HotkeyBinding {
                id: action_id,
                key: key.clone(),
                enabled: true,
            });
        }
        bindings
    }

    /// Keep OS registrations in sync with the UI. While a shortcut is being
    /// captured all global hotkeys are unregistered so the combination being
    /// recorded cannot trigger an action (for example Alt+S hiding the window).
    pub(super) fn sync_hotkeys(&mut self) {
        let bindings = if self.hotkey_capture.is_some() {
            Vec::new()
        } else {
            self.desired_hotkey_bindings()
        };
        if bindings == self.hotkey_bindings_applied {
            return;
        }
        let Some(service) = self.hotkey_service.as_ref() else {
            return;
        };
        service.set_bindings(bindings.clone());
        self.hotkey_bindings_applied = bindings;
        self.hotkey_registration_errors.clear();
    }

    pub(super) fn process_hotkey_events(&mut self, ctx: &egui::Context) {
        let Some(service) = self.hotkey_service.as_ref() else {
            return;
        };
        let events = service.drain();
        if events.is_empty() {
            return;
        }
        let capturing = self.hotkey_capture.is_some();
        for event in events {
            match event {
                HotkeyEvent::Report(errors) => {
                    self.hotkey_registration_errors = errors
                        .into_iter()
                        .map(|error| (error.id, error.message))
                        .collect();
                }
                HotkeyEvent::Pressed(id) => {
                    // While capturing, a press can only be a stale event from
                    // before the bindings were suspended.
                    if !capturing {
                        self.apply_hotkey_action(id, ctx);
                    }
                }
                HotkeyEvent::TaskbarClick => {
                    // Clicking our taskbar button while the settings window is
                    // active hides the window (same as the toggle hotkey).
                    if self.settings_visible {
                        self.hide_settings_window(ctx);
                    }
                }
            }
        }
    }

    pub(super) fn apply_hotkey_action(&mut self, action_id: i32, ctx: &egui::Context) {
        match action_id {
            HOTKEY_ACTION_TOGGLE_OVERLAY => {
                self.hide_overlay = !self.hide_overlay;
            }
            HOTKEY_ACTION_TOGGLE_SETTINGS => self.toggle_settings_window(ctx),
            HOTKEY_ACTION_NEXT_PROFILE => {
                if let Some(index) = next_profile_index(self.active_profile, self.profiles.len()) {
                    self.set_active_profile(index);
                }
            }
            HOTKEY_ACTION_QUIT => self.quit_app(ctx),
            other if other >= PROFILE_HOTKEY_ACTION_BASE => {
                let index = (other - PROFILE_HOTKEY_ACTION_BASE) as usize;
                if index < self.profiles.len() {
                    // "Show <profile>": activate it and reveal the overlay.
                    self.set_active_profile(index);
                    self.hide_overlay = false;
                }
            }
            _ => {}
        }
    }

    /// Right-click on a key field clears its shortcut (even while disabled or
    /// capturing) and ends capture. Uses the rects recorded by the last
    /// Hotkeys-tab frame, so it also works for non-clickable disabled fields.
    pub(super) fn process_hotkey_field_right_clicks(&mut self, ctx: &egui::Context) {
        if !self.settings_visible || self.hotkey_field_rects.is_empty() {
            return;
        }
        let target = ctx.input(|input| {
            input.events.iter().find_map(|event| {
                if let egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    ..
                } = event
                    && *button == egui::PointerButton::Secondary
                {
                    self.hotkey_field_rects
                        .iter()
                        .find(|(_, rect)| rect.contains(*pos))
                        .map(|(slot, _)| *slot)
                } else {
                    None
                }
            })
        });
        if let Some(slot) = target {
            self.cancel_hotkey_capture();
            self.set_hotkey_key(slot, String::new());
            if self.hotkey_reset_error == Some(slot) {
                self.hotkey_reset_error = None;
            }
        }
    }

    pub(super) fn process_hotkey_capture(&mut self, ctx: &egui::Context) {
        let Some(slot) = self.hotkey_capture else {
            return;
        };
        if !self.settings_visible {
            self.cancel_hotkey_capture();
            return;
        }
        let focused = ctx.input(|input| input.viewport().focused != Some(false));
        if !focused {
            self.cancel_hotkey_capture();
            return;
        }
        let capture_rect = self.hotkey_capture_rect;
        let outcome = ctx.input_mut(|input| take_capture_input(input, capture_rect));
        match outcome {
            CaptureInput::None => {}
            CaptureInput::Cancel => self.cancel_hotkey_capture(),
            CaptureInput::Invalid(message) => {
                self.hotkey_capture_error = Some(message.to_owned());
            }
            CaptureInput::Captured(shortcut) => {
                if let Some(owner) = self.hotkey_owner_of(slot, &shortcut) {
                    // Occupied: reject without assigning and stay in capture
                    // mode so the user can immediately pick another shortcut.
                    self.hotkey_capture_error = Some(format!("Already used by {owner}"));
                } else {
                    self.set_hotkey_key(slot, shortcut);
                    self.hotkey_reset_error = None;
                    self.hotkey_capture = None;
                    self.hotkey_capture_error = None;
                    self.hotkey_capture_rect = None;
                }
            }
        }
    }

    pub(super) fn cancel_hotkey_capture(&mut self) {
        self.hotkey_capture = None;
        self.hotkey_capture_error = None;
        self.hotkey_capture_rect = None;
    }

    pub(super) fn hotkeys_tab(&mut self, ui: &mut egui::Ui) {
        let profile_names: Vec<String> = self
            .profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect();
        let resolved = self.resolved_hotkeys();
        let global_count = self.global_hotkeys.len();
        let row_labels: Vec<String> = self
            .global_hotkeys
            .iter()
            .map(|hotkey| hotkey.label.clone())
            .chain(profile_names.iter().map(|name| format!("Show {name}")))
            .collect();
        let capture = self.hotkey_capture;
        let capture_error = self.hotkey_capture_error.clone();
        let registration_errors = self.hotkey_registration_errors.clone();

        // A refused Reset warning stays while the default shortcut is still
        // owned by another row and disappears automatically once it is free.
        let reset_error_slot = self.hotkey_reset_error;
        let reset_error_note = reset_error_slot.and_then(|slot| {
            let default_key = match slot {
                HotkeySlot::Global(index) => self.global_hotkeys.get(index)?.default_key.as_str(),
                HotkeySlot::Profile(_) => return None,
            };
            let canonical = hotkeys::normalize(default_key)?;
            let owner = self.hotkey_owner_of(slot, &canonical)?;
            Some(format!("Already used by {owner}"))
        });
        let reset_error_slot = if reset_error_note.is_some() {
            reset_error_slot
        } else {
            self.hotkey_reset_error = None;
            None
        };

        // A refused checkbox enable warning, kept while the row stays disabled
        // and its shortcut is still registered by another enabled row.
        let enable_error_slot = self.hotkey_enable_error;
        let enable_error_note = enable_error_slot.and_then(|slot| {
            let hotkey = match slot {
                HotkeySlot::Global(index) => self.global_hotkeys.get(index),
                HotkeySlot::Profile(index) => self.profile_hotkeys.get(index),
            }?;
            if hotkey.enabled {
                return None;
            }
            let canonical = hotkeys::normalize(&hotkey.key)?;
            let owner = self.hotkey_owner_of(slot, &canonical)?;
            Some(format!("Already used by {owner}"))
        });
        let enable_error_slot = if enable_error_note.is_some() {
            enable_error_slot
        } else {
            self.hotkey_enable_error = None;
            None
        };
        let mut enable_conflicts: Vec<Option<String>> =
            Vec::with_capacity(self.global_hotkeys.len() + self.profile_hotkeys.len());
        for (index, hotkey) in self.global_hotkeys.iter().enumerate() {
            enable_conflicts.push(self.enable_conflict_for(HotkeySlot::Global(index), hotkey));
        }
        for (index, hotkey) in self.profile_hotkeys.iter().enumerate() {
            enable_conflicts.push(self.enable_conflict_for(HotkeySlot::Profile(index), hotkey));
        }

        let mut capture_request: Option<(HotkeySlot, Option<Rect>)> = None;
        let mut reset_request: Option<HotkeySlot> = None;
        let mut enable_blocked: Option<HotkeySlot> = None;
        let mut capture_rect: Option<Rect> = None;
        let mut field_rects: Vec<(HotkeySlot, Rect)> = Vec::new();
        let mut changed = false;

        let bounds = ui.available_rect_before_wrap();
        let viewport_height = (bounds.height() - 2.0 * HOTKEY_LIST_PADDING).max(HOTKEY_ROW_HEIGHT);
        let wheel_multiplier = HOTKEY_WHEEL_ROWS * HOTKEY_ROW_HEIGHT / 40.0;

        ui.add_space(HOTKEY_LIST_PADDING);
        egui::ScrollArea::vertical()
            .id_salt("hotkeys_scroll")
            .max_height(viewport_height)
            .animated(false)
            .wheel_scroll_multiplier(vec2(1.0, wheel_multiplier))
            .scroll_bar_rect(inset_scroll_bar_rect(bounds))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                scroll_sides(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let content_top = ui.cursor().top();
                    hotkey_section(ui, "Global", hotkey_section_header_height(true), |ui| {
                        for (index, hotkey) in self.global_hotkeys.iter_mut().enumerate() {
                            let slot = HotkeySlot::Global(index);
                            let capturing = capture == Some(slot);
                            let action_id = global_hotkey_action_id(&hotkey.id);
                            let note = if capturing {
                                capture_error.clone()
                            } else if reset_error_slot == Some(slot) {
                                reset_error_note.clone()
                            } else if enable_error_slot == Some(slot) {
                                enable_error_note.clone()
                            } else {
                                resolved.get(index).and_then(|row| {
                                    hotkey_row_error(
                                        row,
                                        action_id,
                                        &row_labels,
                                        &registration_errors,
                                    )
                                })
                            };
                            let enable_conflict =
                                enable_conflicts.get(index).and_then(|c| c.as_deref());
                            let row =
                                hotkey_row(ui, hotkey, capturing, note.as_deref(), enable_conflict);
                            if let Some(rect) = row.key_rect {
                                field_rects.push((slot, rect));
                            }
                            if capturing {
                                capture_rect = row.key_rect;
                            }
                            if row.capture_clicked && !capturing {
                                capture_request = Some((slot, row.key_rect));
                            }
                            if row.reset_clicked {
                                reset_request = Some(slot);
                            }
                            if row.enable_blocked {
                                enable_blocked = Some(slot);
                            }
                            changed |= row.changed;
                        }
                    });

                    let profiles_header =
                        snapped_hotkey_header_height(ui.cursor().top() - content_top);
                    hotkey_section(ui, "Profiles", profiles_header, |ui| {
                        if profile_names.is_empty() {
                            hotkey_message_row(ui, "No profiles yet.");
                        } else {
                            for (index, name) in profile_names.iter().enumerate() {
                                let Some(hotkey) = self.profile_hotkeys.get_mut(index) else {
                                    continue;
                                };
                                hotkey.label = format!("Show {name}");
                                let slot = HotkeySlot::Profile(index);
                                let capturing = capture == Some(slot);
                                let action_id = i32::try_from(index).ok().and_then(|offset| {
                                    PROFILE_HOTKEY_ACTION_BASE.checked_add(offset)
                                });
                                let note = if capturing {
                                    capture_error.clone()
                                } else if enable_error_slot == Some(slot) {
                                    enable_error_note.clone()
                                } else {
                                    resolved.get(global_count + index).and_then(|row| {
                                        hotkey_row_error(
                                            row,
                                            action_id,
                                            &row_labels,
                                            &registration_errors,
                                        )
                                    })
                                };
                                let enable_conflict = enable_conflicts
                                    .get(global_count + index)
                                    .and_then(|c| c.as_deref());
                                let row = hotkey_row(
                                    ui,
                                    hotkey,
                                    capturing,
                                    note.as_deref(),
                                    enable_conflict,
                                );
                                if let Some(rect) = row.key_rect {
                                    field_rects.push((slot, rect));
                                }
                                if capturing {
                                    capture_rect = row.key_rect;
                                }
                                if row.capture_clicked && !capturing {
                                    capture_request = Some((slot, row.key_rect));
                                }
                                if row.reset_clicked {
                                    reset_request = Some(slot);
                                }
                                if row.enable_blocked {
                                    enable_blocked = Some(slot);
                                }
                                changed |= row.changed;
                            }
                        }
                    });
                });
            });

        self.hotkey_field_rects = field_rects;
        let mut repaint = false;

        if let Some(slot) = enable_blocked {
            self.hotkey_enable_error = Some(slot);
            repaint = true;
        }

        if let Some(slot) = reset_request {
            let current_key = match slot {
                HotkeySlot::Global(index) => self
                    .global_hotkeys
                    .get(index)
                    .map(|hotkey| hotkey.key.clone())
                    .unwrap_or_default(),
                HotkeySlot::Profile(index) => self
                    .profile_hotkeys
                    .get(index)
                    .map(|hotkey| hotkey.key.clone())
                    .unwrap_or_default(),
            };
            let default_key = match slot {
                HotkeySlot::Global(index) => self
                    .global_hotkeys
                    .get(index)
                    .map(|hotkey| hotkey.default_key.clone())
                    .unwrap_or_default(),
                HotkeySlot::Profile(_) => String::new(),
            };
            if current_key == default_key {
                self.hotkey_reset_error = None;
            } else if hotkeys::normalize(&default_key)
                .as_deref()
                .and_then(|canonical| self.hotkey_owner_of(slot, canonical))
                .is_some()
            {
                // Restoring the default must not steal an occupied shortcut.
                if self.hotkey_capture == Some(slot) {
                    self.cancel_hotkey_capture();
                }
                self.hotkey_reset_error = Some(slot);
                repaint = true;
            } else {
                if self.hotkey_capture == Some(slot) {
                    self.cancel_hotkey_capture();
                }
                self.set_hotkey_key(slot, default_key);
                self.hotkey_reset_error = None;
                changed = true;
                repaint = true;
            }
        }

        if let Some((slot, key_rect)) = capture_request {
            if self.hotkey_capture != Some(slot) {
                self.hotkey_capture = Some(slot);
                self.hotkey_capture_error = None;
                self.hotkey_capture_rect = key_rect;
                self.hotkey_reset_error = None;
                changed = true;
                repaint = true;
            }
        } else if self.hotkey_capture.is_some() {
            if capture_rect.is_some() {
                self.hotkey_capture_rect = capture_rect;
            }
        } else {
            self.hotkey_capture_rect = None;
        }

        if changed {
            // React in the same frame: a changed row must be re-registered (or
            // suspended immediately when capture starts) without waiting for
            // another event to trigger `logic()`.
            self.sync_hotkeys();
        }
        if repaint {
            // The row was drawn before the click/key change was handled;
            // repaint so the new key, "Press keys…" state or error appears now.
            ui.ctx().request_repaint();
        }
    }
}
