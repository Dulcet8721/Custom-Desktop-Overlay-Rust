//! Pure focus-driven profile switching rules.
//!
//! No OS calls here: the process watcher supplies the focused executable name
//! and the UI applies the returned [`SwitchAction`]. Keeping this separate
//! makes priority and fallback behavior testable without real windows.

use crate::ids::ProfileId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// What happens when the focused process matches no bound profile.
pub enum FallbackMode {
    /// Hide the overlay while the bound profile is inactive.
    HideOverlay,
    /// Leave the active profile and overlay unchanged.
    DoNothing,
    /// Activate a configured fallback profile.
    ShowProfile,
}

impl FallbackMode {
    /// All fallback modes in UI order.
    pub const ALL: [Self; 3] = [Self::HideOverlay, Self::DoNothing, Self::ShowProfile];

    /// Human-readable label shown in the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::HideOverlay => "Hide overlay",
            Self::DoNothing => "Do nothing",
            Self::ShowProfile => "Show profile",
        }
    }

    /// Identifier stored in `settings.toml`.
    pub fn config_value(self) -> &'static str {
        match self {
            Self::HideOverlay => "hide_overlay",
            Self::DoNothing => "do_nothing",
            Self::ShowProfile => "show_profile",
        }
    }

    /// Parse a stored fallback mode, defaulting to `HideOverlay`.
    pub fn from_config(value: &str) -> Self {
        match value {
            "do_nothing" => Self::DoNothing,
            "show_profile" => Self::ShowProfile,
            _ => Self::HideOverlay,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Minimal profile view used for switching decisions.
pub struct SwitchProfile {
    /// Stable profile id.
    pub id: ProfileId,
    /// Optional executable name bound to the profile.
    pub process: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Decision produced by [`resolve_switch`].
pub enum SwitchAction {
    /// No change is needed.
    None,
    /// Activate the profile with this id.
    Activate {
        /// Id of the profile to activate.
        profile_id: ProfileId,
    },
    /// Hide the overlay because the bound profile lost focus.
    HideOverlay,
}

/// Normalize an executable path or name to the lowercase file name used for
/// matching (`C:\Program Files\App\Code.EXE` → `code.exe`).
pub fn normalize_process_name(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim();
    if file_name.is_empty() {
        return None;
    }
    Some(file_name.to_lowercase())
}

/// Decide what a foreground-process change should do.
///
/// A matching bound profile always wins (first match in list order). When no
/// profile matches, fallback applies only while the active profile itself is
/// process-bound: profiles without a process binding stay under manual
/// control. `ShowProfile` only activates a fallback profile that still
/// exists. An unknown foreground process (`None` or an empty name) is treated
/// as no match, so fallback applies too; this is important at startup-folder
/// launches before the shell has established a foreground window.
pub fn resolve_switch(
    auto_switch: bool,
    focused_exe: Option<&str>,
    active_profile_id: Option<ProfileId>,
    profiles: &[SwitchProfile],
    fallback_mode: FallbackMode,
    fallback_profile_id: Option<ProfileId>,
) -> SwitchAction {
    if !auto_switch {
        return SwitchAction::None;
    }
    if let Some(focused) = focused_exe.and_then(normalize_process_name)
        && let Some(profile) = profiles.iter().find(|profile| {
            profile
                .process
                .as_deref()
                .and_then(normalize_process_name)
                .is_some_and(|bound| bound == focused)
        })
    {
        return SwitchAction::Activate {
            profile_id: profile.id,
        };
    }
    let active_is_bound = active_profile_id
        .and_then(|id| profiles.iter().find(|profile| profile.id == id))
        .is_some_and(|profile| {
            profile
                .process
                .as_deref()
                .and_then(normalize_process_name)
                .is_some()
        });
    if !active_is_bound {
        return SwitchAction::None;
    }
    match fallback_mode {
        FallbackMode::HideOverlay => SwitchAction::HideOverlay,
        FallbackMode::DoNothing => SwitchAction::None,
        FallbackMode::ShowProfile => fallback_profile_id
            .filter(|id| profiles.iter().any(|profile| profile.id == *id))
            .map(|profile_id| SwitchAction::Activate { profile_id })
            .unwrap_or(SwitchAction::None),
    }
}
