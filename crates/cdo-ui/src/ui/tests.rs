//! Unit tests for the settings application shell and pure helpers.

use eframe::egui::pos2;

use super::hotkeys_tab::*;
use super::util::*;
use super::widgets::*;
use super::*;

#[test]
fn profile_id_allocation_wraps_after_max_and_skips_used() {
    use std::collections::HashSet;

    let used = HashSet::from([ProfileId::new(ProfileId::MAX_VALUE), ProfileId::new(1)]);
    assert_eq!(
        next_free_profile_id(ProfileId::new(ProfileId::MAX_VALUE), |id| used
            .contains(&id)),
        ProfileId::new(2)
    );
    assert_eq!(
        next_free_profile_id(ProfileId::new(3), |id| used.contains(&id)),
        ProfileId::new(3)
    );
}

#[test]
fn hotkey_slots_follow_profile_move_and_remove() {
    use super::profiles::{remap_slot_after_move, remap_slot_after_remove};

    assert_eq!(
        remap_slot_after_move(HotkeySlot::Profile(0), 0, 2),
        HotkeySlot::Profile(2)
    );
    assert_eq!(
        remap_slot_after_move(HotkeySlot::Profile(1), 0, 2),
        HotkeySlot::Profile(0)
    );
    assert_eq!(
        remap_slot_after_move(HotkeySlot::Profile(2), 0, 2),
        HotkeySlot::Profile(1)
    );
    assert_eq!(
        remap_slot_after_move(HotkeySlot::Profile(0), 2, 0),
        HotkeySlot::Profile(1)
    );
    assert_eq!(
        remap_slot_after_move(HotkeySlot::Global(1), 0, 2),
        HotkeySlot::Global(1)
    );
    assert_eq!(remap_slot_after_remove(HotkeySlot::Profile(1), 1), None);
    assert_eq!(
        remap_slot_after_remove(HotkeySlot::Profile(2), 1),
        Some(HotkeySlot::Profile(1))
    );
    assert_eq!(
        remap_slot_after_remove(HotkeySlot::Global(0), 1),
        Some(HotkeySlot::Global(0))
    );
}

#[test]
fn duplicate_max_profile_ids_are_repaired_on_load() {
    let mut config = AppConfig::first_run();
    for name in ["First", "Second"] {
        config.profiles.profiles.push(ProfileConfig {
            id: ProfileId::new(ProfileId::MAX_VALUE),
            name: name.to_owned(),
            ..ProfileConfig::default()
        });
    }
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx);
    let app = SettingsUi::new(&cc, config, None, Vec::new());
    assert_eq!(app.profiles.len(), 2);
    assert_ne!(app.profiles[0].id, app.profiles[1].id);
    assert!(
        app.profiles
            .iter()
            .all(|profile| profile_id_valid(profile.id))
    );
}

#[test]
fn profile_names_are_trimmed_and_bounded() {
    assert_eq!(sanitize_profile_name("  Work  ", 0), "Work");
    assert_eq!(sanitize_profile_name("   ", 2), "Profile 3");
    assert_eq!(
        sanitize_profile_name("  He said \"hi\" and 'bye' \\  ", 0),
        "He said \"hi\" and 'bye' \\"
    );

    let long = "x".repeat(MAX_PROFILE_NAME_CHARS + 20);
    let sanitized = sanitize_profile_name(&long, 0);
    assert_eq!(sanitized.chars().count(), MAX_PROFILE_NAME_CHARS);
}

#[test]
fn shortening_only_adds_ellipsis_when_needed() {
    assert_eq!(shorten_text("short", 10), "short");
    assert_eq!(shorten_text("abcdef", 4), "abcd…");
}

#[test]
fn drop_gap_follows_pointer_slot() {
    let step = ROW_HEIGHT + 4.0; // 50 px
    let top = 100.0;
    // Pointer inside the first/second/third slot.
    assert_eq!(drop_gap(top + 1.0, top, 3, step), Some(0));
    assert_eq!(drop_gap(top + ROW_HEIGHT, top, 3, step), Some(0));
    assert_eq!(drop_gap(top + step + 5.0, top, 3, step), Some(1));
    assert_eq!(drop_gap(top + 2.0 * step + 20.0, top, 3, step), Some(2));
    // Clamped when the pointer leaves the list vertically.
    assert_eq!(drop_gap(top - 200.0, top, 3, step), Some(0));
    assert_eq!(drop_gap(top + 900.0, top, 3, step), Some(2));
    // Empty list and degenerate input.
    assert_eq!(drop_gap(top, top, 0, step), None);
    assert_eq!(drop_gap(f32::NAN, top, 3, step), Some(0));
    assert_eq!(drop_gap(top + 10.0, top, 3, 0.0), Some(0));
}

#[test]
fn hotkey_rows_stay_on_whole_row_grid_and_scroll_by_one_row() {
    const BORDER: f32 = 1.0;
    let first_header = hotkey_section_header_height(true);
    let next_header = hotkey_section_header_height(false);
    // First card's first row sits one full row below its top.
    let first_row_top = BORDER + first_header;
    assert!((first_row_top - HOTKEY_ROW_HEIGHT).abs() < 1.0e-6);
    // A following card advances by a whole number of rows (4 rows used
    // here), so its first row keeps the same grid phase as the first.
    const ROWS: f32 = 4.0;
    let first_advance = BORDER
        + first_header
        + ROWS * HOTKEY_ROW_HEIGHT
        + HOTKEY_CARD_BOTTOM_PADDING
        + BORDER
        + HOTKEY_CARD_GAP;
    let following_row_top = first_advance + BORDER + next_header;
    assert!(following_row_top.rem_euclid(HOTKEY_ROW_HEIGHT).abs() < 1.0e-6);
    let following_advance = BORDER
        + next_header
        + ROWS * HOTKEY_ROW_HEIGHT
        + HOTKEY_CARD_BOTTOM_PADDING
        + BORDER
        + HOTKEY_CARD_GAP;
    assert!(following_advance.rem_euclid(HOTKEY_ROW_HEIGHT).abs() < 1.0e-6);
    // An extra error line shifts the next card; its header grows just
    // enough to put the following rows back on the same grid.
    let error_advance = first_advance + HOTKEY_ERROR_HEIGHT;
    let snapped = snapped_hotkey_header_height(error_advance);
    let snapped_row_top = error_advance + BORDER + snapped;
    assert!(snapped_row_top.rem_euclid(HOTKEY_ROW_HEIGHT).abs() < 1.0e-6);
    assert_eq!(HOTKEY_WHEEL_ROWS, 1.0);
    let notch = 40.0;
    let wheel_rows = (HOTKEY_WHEEL_ROWS * HOTKEY_ROW_HEIGHT / notch) * notch / HOTKEY_ROW_HEIGHT;
    assert!((wheel_rows - HOTKEY_WHEEL_ROWS).abs() < 1.0e-6);
}

#[test]
fn scroll_bar_rect_is_inset_from_tab_top_and_bottom() {
    let bounds = Rect::from_min_max(pos2(10.0, 20.0), pos2(110.0, 220.0));
    let bar = inset_scroll_bar_rect(bounds);
    assert_eq!(bar.top(), bounds.top() + SCROLL_BAR_EDGE_INSET);
    assert_eq!(bar.bottom(), bounds.bottom() - SCROLL_BAR_EDGE_INSET);
    assert_eq!(bar.x_range(), bounds.x_range());
}

#[test]
fn preview_slots_keep_every_other_profile_in_order() {
    assert_eq!(preview_slots(3, 0, 2), vec![Some(1), Some(2), None]);
    assert_eq!(preview_slots(3, 0, 0), vec![None, Some(1), Some(2)]);
    assert_eq!(preview_slots(3, 2, 0), vec![None, Some(0), Some(1)]);
    assert_eq!(preview_slots(3, 1, 1), vec![Some(0), None, Some(2)]);
    assert_eq!(preview_slots(1, 0, 0), vec![None]);
    assert_eq!(preview_slots(0, 0, 0), Vec::<Option<usize>>::new());
    // Out-of-range input falls back to the identity order.
    assert_eq!(preview_slots(2, 5, 0), vec![Some(0), Some(1)]);
}

#[test]
fn saved_empty_hotkey_stays_unassigned() {
    let mut hotkey = Hotkey {
        id: "quit".to_owned(),
        label: "Quit".to_owned(),
        key: "Alt+Q".to_owned(),
        default_key: "Alt+Q".to_owned(),
        enabled: true,
    };
    apply_saved_hotkey(&mut hotkey, Some(("", false)));
    assert_eq!(hotkey.key, "");
    assert!(!hotkey.enabled);

    // A missing saved entry keeps the default key.
    let mut untouched = Hotkey {
        id: "quit".to_owned(),
        label: "Quit".to_owned(),
        key: "Alt+Q".to_owned(),
        default_key: "Alt+Q".to_owned(),
        enabled: true,
    };
    apply_saved_hotkey(&mut untouched, None);
    assert_eq!(untouched.key, "Alt+Q");
    assert!(untouched.enabled);
}

#[test]
fn global_hotkey_action_ids_match_labels_in_order() {
    let ids: Vec<Option<i32>> = GLOBAL_HOTKEY_LABELS
        .iter()
        .map(|(id, _)| global_hotkey_action_id(id))
        .collect();
    assert_eq!(
        ids,
        vec![Some(1), Some(2), Some(3), Some(4)],
        "action IDs 1..=4 are part of the UI contract"
    );
    assert_eq!(global_hotkey_action_id("unknown"), None);
}

#[test]
fn next_profile_cycles_and_handles_empty_lists() {
    assert_eq!(next_profile_index(None, 0), None);
    assert_eq!(next_profile_index(Some(0), 0), None);
    assert_eq!(next_profile_index(None, 3), Some(0));
    assert_eq!(next_profile_index(Some(0), 3), Some(1));
    assert_eq!(next_profile_index(Some(1), 3), Some(2));
    assert_eq!(next_profile_index(Some(2), 3), Some(0));
}

#[test]
fn saved_hotkeys_are_normalized_but_invalid_values_survive() {
    let mut hotkey = Hotkey {
        id: "toggle_overlay".to_owned(),
        label: "Toggle overlay".to_owned(),
        key: String::new(),
        default_key: "Alt+H".to_owned(),
        enabled: false,
    };
    apply_saved_hotkey(&mut hotkey, Some((" shift+ctrl+f5 ", true)));
    assert_eq!(hotkey.key, "Ctrl+Shift+F5");
    assert!(hotkey.enabled);

    apply_saved_hotkey(&mut hotkey, Some(("H", true)));
    assert_eq!(
        hotkey.key, "H",
        "invalid keys must stay visible to be flagged"
    );
}

#[test]
fn capture_maps_egui_keys_to_canonical_shortcuts() {
    assert_eq!(
        captured_shortcut(egui::Key::H, egui::Modifiers::ALT),
        Ok("Alt+H".to_owned())
    );
    assert_eq!(
        captured_shortcut(
            egui::Key::K,
            egui::Modifiers {
                ctrl: true,
                alt: true,
                shift: true,
                ..Default::default()
            }
        ),
        Ok("Ctrl+Alt+Shift+K".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::Num5, egui::Modifiers::CTRL),
        Ok("Ctrl+5".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::F5, egui::Modifiers::default()),
        Ok("F5".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::F24, egui::Modifiers::SHIFT),
        Ok("Shift+F24".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::Backtick, egui::Modifiers::SHIFT),
        Ok("Shift+`".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::Slash, egui::Modifiers::CTRL),
        Ok("Ctrl+/".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::Comma, egui::Modifiers::ALT),
        Ok("Alt+,".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::Tab, egui::Modifiers::default()),
        Ok("Tab".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::ArrowDown, egui::Modifiers::ALT),
        Ok("Alt+Down".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::Delete, egui::Modifiers::CTRL),
        Ok("Ctrl+Delete".to_owned())
    );
    assert_eq!(
        captured_shortcut(egui::Key::PageUp, egui::Modifiers::SHIFT),
        Ok("Shift+PageUp".to_owned())
    );

    // Plain letters/digits/punctuation need a modifier.
    assert_eq!(
        captured_shortcut(egui::Key::H, egui::Modifiers::default()),
        Err(CaptureShortcutError::MissingModifier)
    );
    assert_eq!(
        captured_shortcut(egui::Key::Num1, egui::Modifiers::default()),
        Err(CaptureShortcutError::MissingModifier)
    );
    // Keys outside the supported set are rejected with an explanation.
    assert!(captured_shortcut(egui::Key::Copy, egui::Modifiers::ALT).is_err());
    assert!(captured_shortcut(egui::Key::F25, egui::Modifiers::default()).is_err());
}

#[test]
fn capture_input_uses_physical_keys_and_punctuation() {
    fn run(events: Vec<egui::Event>) -> (CaptureInput, usize) {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0))),
            ..Default::default()
        };
        let mut outcome = CaptureInput::None;
        let mut remaining = 0;
        let mut output = ctx.run_ui(raw, |ui| {
            outcome = ui.ctx().input_mut(|input| take_capture_input(input, None));
            remaining = ui.ctx().input(|input| input.events.len());
        });
        // Headless test: no painter to consume the font texture delta.
        output.textures_delta.clear();
        (outcome, remaining)
    }

    let key_event = |key, physical_key, modifiers| egui::Event::Key {
        key,
        physical_key,
        pressed: true,
        repeat: false,
        modifiers,
    };

    // Russian layout + Shift+1: logical key is "!", the physical key is
    // Num1 and must map to the layout-independent Shift+1.
    assert_eq!(
        run(vec![key_event(
            egui::Key::Exclamationmark,
            Some(egui::Key::Num1),
            egui::Modifiers::SHIFT,
        )]),
        (CaptureInput::Captured("Shift+1".to_owned()), 0)
    );
    // Shift+4 on a Russian layout produces ";" logically.
    assert_eq!(
        run(vec![key_event(
            egui::Key::Semicolon,
            Some(egui::Key::Num4),
            egui::Modifiers::SHIFT,
        )]),
        (CaptureInput::Captured("Shift+4".to_owned()), 0)
    );
    // The key left of 1 (` / ё): Shift+Backtick -> Shift+`.
    assert_eq!(
        run(vec![key_event(
            egui::Key::Backtick,
            Some(egui::Key::Backtick),
            egui::Modifiers::SHIFT,
        )]),
        (CaptureInput::Captured("Shift+`".to_owned()), 0)
    );
    assert_eq!(
        run(vec![key_event(
            egui::Key::Backtick,
            Some(egui::Key::Backtick),
            egui::Modifiers::default(),
        )]),
        (
            CaptureInput::Invalid(CaptureShortcutError::MissingModifier),
            0
        )
    );
}

#[test]
fn capture_input_swallows_keys_and_handles_pointer() {
    fn run(events: Vec<egui::Event>, capture_rect: Option<Rect>) -> (CaptureInput, usize) {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0))),
            ..Default::default()
        };
        let mut outcome = CaptureInput::None;
        let mut remaining = 0;
        let mut output = ctx.run_ui(raw, |ui| {
            outcome = ui
                .ctx()
                .input_mut(|input| take_capture_input(input, capture_rect));
            remaining = ui.ctx().input(|input| input.events.len());
        });
        // Headless test: no painter to consume the font texture delta.
        output.textures_delta.clear();
        (outcome, remaining)
    }

    let key_event = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };

    assert_eq!(
        run(
            vec![
                key_event(egui::Key::AltLeft, egui::Modifiers::ALT),
                egui::Event::Text("h".to_owned()),
                key_event(egui::Key::H, egui::Modifiers::ALT),
                key_event(egui::Key::H, egui::Modifiers::ALT),
            ],
            None,
        ),
        (CaptureInput::Captured("Alt+H".to_owned()), 0),
        "all key/text events are swallowed while capturing"
    );
    assert_eq!(
        run(
            vec![key_event(egui::Key::Escape, egui::Modifiers::default())],
            None,
        ),
        (CaptureInput::Cancel, 0)
    );
    assert_eq!(
        run(
            vec![key_event(egui::Key::H, egui::Modifiers::default())],
            None,
        ),
        (
            CaptureInput::Invalid(CaptureShortcutError::MissingModifier),
            0
        )
    );

    let pointer = |pos, button| egui::Event::PointerButton {
        pos,
        button,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    };
    let field = Rect::from_min_max(pos2(100.0, 100.0), pos2(200.0, 130.0));

    assert_eq!(
        run(
            vec![pointer(pos2(10.0, 10.0), egui::PointerButton::Primary)],
            Some(field)
        ),
        (CaptureInput::Cancel, 1),
        "a click outside the field cancels capture but still reaches the UI"
    );
    assert_eq!(
        run(
            vec![pointer(pos2(150.0, 110.0), egui::PointerButton::Primary)],
            Some(field)
        ),
        (CaptureInput::None, 1),
        "primary click on the capture field is ignored (caller keeps capture active)"
    );
    assert_eq!(
        run(
            vec![pointer(pos2(150.0, 110.0), egui::PointerButton::Secondary)],
            Some(field)
        ),
        (CaptureInput::None, 1),
        "secondary button on the capture field is ignored here (cleared in logic)"
    );
}

#[test]
fn startup_resolves_process_fallback_before_first_overlay_request() {
    let make_app = |foreground: &str| {
        let config_path = std::env::temp_dir().join(format!(
            "cdo-ui-startup-{}-{}.toml",
            std::process::id(),
            foreground
        ));
        let mut config = AppConfig::first_run();
        config.profiles.active = Some(ProfileId::new(1));
        config.profiles.profiles.push(ProfileConfig {
            id: ProfileId::new(1),
            name: "Game".to_owned(),
            image: None,
            process: Some("game.exe".to_owned()),
            monitor: None,
            offset_x: 0,
            offset_y: 0,
            scale: 1.0,
        });
        config.general.auto_switch_profiles = true;
        config.general.fallback_mode = "hide_overlay".to_owned();
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx);
        let mut app = SettingsUi::new(&cc, config, Some(config_path.clone()), Vec::new());
        app.apply_foreground_process(foreground);
        (app, config_path)
    };

    let (app, path) = make_app("other.exe");
    assert!(
        app.hide_overlay,
        "non-matching foreground must hide overlay at startup"
    );
    assert_eq!(app.active_profile, Some(ProfileId::new(1)));
    drop(app);
    let _ = std::fs::remove_file(path);

    let (app, path) = make_app("game.exe");
    assert!(
        !app.hide_overlay,
        "matching foreground must keep overlay visible"
    );
    assert_eq!(app.active_profile, Some(ProfileId::new(1)));
    drop(app);
    let _ = std::fs::remove_file(path);
}
