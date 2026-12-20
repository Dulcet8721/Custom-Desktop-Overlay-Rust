use std::path::{Path, PathBuf};

use cdo_core::profile_switch::SwitchAction;

use super::*;

/// Apply a resolved focus-change action to the active profile and visibility,
/// returning the newly activated profile index when switching occurred.
pub(super) fn apply_switch_action(
    action: SwitchAction,
    profiles: &[Profile],
    active_profile: &mut Option<usize>,
    hide_overlay: &mut bool,
) -> Option<usize> {
    match action {
        SwitchAction::None => None,
        SwitchAction::HideOverlay => {
            *hide_overlay = true;
            None
        }
        SwitchAction::Activate { profile_id } => {
            let index = profiles
                .iter()
                .position(|profile| profile.id == profile_id)?;
            *active_profile = Some(index);
            *hide_overlay = false;
            Some(index)
        }
    }
}

/// Slot index the dragged profile would occupy if dropped at `pointer_y`.
/// Slots form a fixed grid starting at `content_top` with `step` between row
/// tops, so the gap never oscillates while neighbours shift around it.
pub(super) fn drop_gap(pointer_y: f32, content_top: f32, count: usize, step: f32) -> Option<usize> {
    if count == 0 || !pointer_y.is_finite() || !content_top.is_finite() || step <= 0.0 {
        return (count > 0).then_some(0);
    }
    let raw = ((pointer_y - content_top - ROW_HEIGHT * 0.5) / step).round();
    Some(raw.clamp(0.0, (count - 1) as f32) as usize)
}

/// Source index of the profile shown in every preview slot; `None` marks the
/// empty gap slot that shows the drop frame instead.
pub(super) fn preview_slots(len: usize, from: usize, gap: usize) -> Vec<Option<usize>> {
    if len == 0 || from >= len || gap >= len {
        return (0..len).map(Some).collect();
    }
    let mut remaining = (0..len).filter(|&index| index != from);
    (0..len)
        .map(|slot| if slot == gap { None } else { remaining.next() })
        .collect()
}

/// Merge a saved hotkey into its in-memory row. An empty saved key means
/// "not assigned" and must survive a restart instead of falling back to the
/// default combination.
pub(super) fn apply_saved_hotkey(hotkey: &mut Hotkey, saved: Option<(&str, bool)>) {
    if let Some((key, enabled)) = saved {
        // Valid shortcuts are stored canonical (`alt+h` -> `Alt+H`); blank
        // values become unassigned and invalid hand-edited values stay visible
        // so the Hotkeys tab can flag them.
        hotkey.key = if key.trim().is_empty() {
            String::new()
        } else {
            hotkeys::normalize(key).unwrap_or_else(|| key.to_owned())
        };
        hotkey.enabled = enabled;
    }
}

/// Map an old Vec index after removing `from` and inserting it at `insert_at`
/// in the already-shortened Vec.
pub(super) fn remap_reordered_index(index: usize, from: usize, insert_at: usize) -> usize {
    if index == from {
        return insert_at;
    }
    let after_removal = if index > from { index - 1 } else { index };
    if after_removal >= insert_at {
        after_removal + 1
    } else {
        after_removal
    }
}

/// Scale must stay in 0.00–2.00 and on the UI's 0.01 grid. Non-finite values
/// (e.g. `nan` typed into the hand-editable TOML) fall back to 1.0 instead of
/// poisoning the slider.
pub(super) fn sanitize_scale(value: f32) -> f32 {
    config::normalize_scale(value)
}

/// Config files are hand-editable, so the UI must not trust the name length.
/// Keep the stored name bounded as well; display code can still ellipsize it.
pub(super) fn sanitize_profile_name(raw: &str, index: usize) -> String {
    let name = raw.trim();
    if name.is_empty() {
        format!("Profile {}", index + 1)
    } else {
        name.chars().take(MAX_PROFILE_NAME_CHARS).collect()
    }
}

/// Character-based shortening for contexts where text is not measured by
/// pixels (tooltips, combo box selected text, popup items).
pub(super) fn shorten_text(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

/// Next profile for the "Next profile" hotkey (cyclic, wraps around).
pub(super) fn next_profile_index(active: Option<usize>, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match active {
        Some(index) if index + 1 < len => index + 1,
        _ => 0,
    })
}

pub(super) fn resolve_image_path(config_path: Option<&Path>, image: &str) -> PathBuf {
    let path = Path::new(image);
    if path.is_absolute() {
        return path.to_path_buf();
    }

    let base = config_path
        .and_then(Path::parent)
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(path)
}

/// Fixed action ID for a built-in global hotkey row.
pub(super) fn global_hotkey_action_id(id: &str) -> Option<i32> {
    match id {
        "toggle_overlay" => Some(HOTKEY_ACTION_TOGGLE_OVERLAY),
        "toggle_settings_window" => Some(HOTKEY_ACTION_TOGGLE_SETTINGS),
        "next_profile" => Some(HOTKEY_ACTION_NEXT_PROFILE),
        "quit" => Some(HOTKEY_ACTION_QUIT),
        _ => None,
    }
}
