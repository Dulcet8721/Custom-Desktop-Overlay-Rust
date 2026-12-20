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

    /// Parse a stored fallback mode, defaulting to `DoNothing`.
    pub fn from_config(value: &str) -> Self {
        match value {
            "hide_overlay" => Self::HideOverlay,
            "show_profile" => Self::ShowProfile,
            _ => Self::DoNothing,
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
/// exists. An unknown foreground process (`None`) keeps the current state.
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
    let Some(focused) = focused_exe.and_then(normalize_process_name) else {
        return SwitchAction::None;
    };
    if let Some(profile) = profiles.iter().find(|profile| {
        profile
            .process
            .as_deref()
            .and_then(normalize_process_name)
            .is_some_and(|bound| bound == focused)
    }) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn profiles() -> Vec<SwitchProfile> {
        vec![
            SwitchProfile {
                id: ProfileId::new(10),
                process: Some("Code.exe".to_owned()),
            },
            SwitchProfile {
                id: ProfileId::new(20),
                process: Some("game.exe".to_owned()),
            },
            SwitchProfile {
                id: ProfileId::new(30),
                process: Some("code.exe".to_owned()),
            },
            SwitchProfile {
                id: ProfileId::new(40),
                process: None,
            },
        ]
    }

    #[test]
    fn normalizes_paths_and_names() {
        assert_eq!(
            normalize_process_name(r"C:\Program Files\App\Code.EXE"),
            Some("code.exe".to_owned())
        );
        assert_eq!(
            normalize_process_name("  /usr/bin/FireFox  "),
            Some("firefox".to_owned())
        );
        assert_eq!(normalize_process_name("   "), None);
        assert_eq!(normalize_process_name(""), None);
    }

    #[test]
    fn disabled_auto_switch_ignores_everything() {
        assert_eq!(
            resolve_switch(
                false,
                Some("code.exe"),
                Some(ProfileId::new(20)),
                &profiles(),
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::None
        );
    }

    #[test]
    fn matching_is_case_insensitive_and_first_profile_wins() {
        assert_eq!(
            resolve_switch(
                true,
                Some("CODE.EXE"),
                Some(ProfileId::new(40)),
                &profiles(),
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::Activate {
                profile_id: ProfileId::new(10)
            }
        );
        assert_eq!(
            resolve_switch(
                true,
                Some("game.exe"),
                Some(ProfileId::new(10)),
                &profiles(),
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::Activate {
                profile_id: ProfileId::new(20)
            }
        );
    }

    #[test]
    fn fallback_modes_apply_when_no_profile_matches() {
        let profiles = profiles();
        assert_eq!(
            resolve_switch(
                true,
                Some("explorer.exe"),
                Some(ProfileId::new(10)),
                &profiles,
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::HideOverlay
        );
        assert_eq!(
            resolve_switch(
                true,
                Some("explorer.exe"),
                Some(ProfileId::new(10)),
                &profiles,
                FallbackMode::DoNothing,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::None
        );
        assert_eq!(
            resolve_switch(
                true,
                Some("explorer.exe"),
                Some(ProfileId::new(10)),
                &profiles,
                FallbackMode::ShowProfile,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::Activate {
                profile_id: ProfileId::new(20)
            }
        );
        assert_eq!(
            resolve_switch(
                true,
                Some("explorer.exe"),
                Some(ProfileId::new(10)),
                &profiles,
                FallbackMode::ShowProfile,
                Some(ProfileId::new(999)),
            ),
            SwitchAction::None
        );
        assert_eq!(
            resolve_switch(
                true,
                Some("explorer.exe"),
                Some(ProfileId::new(10)),
                &profiles,
                FallbackMode::ShowProfile,
                None,
            ),
            SwitchAction::None
        );
    }

    #[test]
    fn fallback_does_not_touch_manual_profiles() {
        let profiles = profiles();
        // Profile 40 has no process binding: focus changes of unmatched apps
        // must leave it and the overlay visibility alone.
        assert_eq!(
            resolve_switch(
                true,
                Some("explorer.exe"),
                Some(ProfileId::new(40)),
                &profiles,
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::None
        );
        assert_eq!(
            resolve_switch(
                true,
                Some("explorer.exe"),
                Some(ProfileId::new(40)),
                &profiles,
                FallbackMode::ShowProfile,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::None
        );
        // No active profile at all also has no process binding to fall back from.
        assert_eq!(
            resolve_switch(
                true,
                Some("explorer.exe"),
                None,
                &profiles,
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::None
        );
        // Focusing a bound app still activates its profile from a manual one.
        assert_eq!(
            resolve_switch(
                true,
                Some("game.exe"),
                Some(ProfileId::new(40)),
                &profiles,
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::Activate {
                profile_id: ProfileId::new(20)
            }
        );
    }

    #[test]
    fn unknown_foreground_process_does_not_trigger_fallback() {
        assert_eq!(
            resolve_switch(
                true,
                None,
                Some(ProfileId::new(10)),
                &profiles(),
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::None
        );
        assert_eq!(
            resolve_switch(
                true,
                Some("   "),
                Some(ProfileId::new(10)),
                &profiles(),
                FallbackMode::HideOverlay,
                Some(ProfileId::new(20)),
            ),
            SwitchAction::None
        );
    }

    #[test]
    fn fallback_config_values_roundtrip() {
        for mode in FallbackMode::ALL {
            assert_eq!(FallbackMode::from_config(mode.config_value()), mode);
        }
        assert_eq!(
            FallbackMode::from_config("unknown"),
            FallbackMode::DoNothing
        );
    }
}
