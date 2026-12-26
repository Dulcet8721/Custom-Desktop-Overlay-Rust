//! Human-editable application configuration.
//!
//! The file lives next to the executable and is written atomically on exit
//! (manual quit, external close request or Windows session end, plus once at
//! startup to persist the renderer that actually works).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::ids::{MonitorId, ProfileId};

/// File name of the portable configuration stored next to the executable.
pub const CONFIG_FILE_NAME: &str = "settings.toml";

/// Error returned when saving the configuration file fails.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Writing, renaming or backing up the configuration failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
/// Top-level configuration persisted in `settings.toml`.
pub struct AppConfig {
    /// Selected renderer and wgpu backend.
    pub renderer: RendererConfig,
    /// Saved settings-window position.
    pub window: WindowConfig,
    /// Profiles and the active profile id.
    pub profiles: ProfilesConfig,
    /// Global and per-profile shortcuts.
    pub hotkey: HotkeysConfig,
    /// General UI and profile-switching options.
    pub general: GeneralConfig,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
/// Renderer selection persisted under `[renderer]`.
pub struct RendererConfig {
    /// `glow` or `wgpu`.
    pub api: String,
    /// `auto`, `dx12`, `vulkan`, `gl` or `metal`. Used by wgpu.
    pub backend: String,
}

/// Saved settings-window position (outer top-left in physical screen pixels).
/// Both values are omitted until the window has actually been placed.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    /// Horizontal position in physical screen pixels, once placed.
    pub x: Option<i32>,
    /// Vertical position in physical screen pixels, once placed.
    pub y: Option<i32>,
}

impl WindowConfig {
    /// Return the saved position only when both coordinates are present.
    pub fn position(&self) -> Option<(i32, i32)> {
        Some((self.x?, self.y?))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
/// Profiles section: the active profile id and the ordered profile list.
pub struct ProfilesConfig {
    /// Stable id of the active profile, if any.
    pub active: Option<ProfileId>,
    #[serde(rename = "profile")]
    /// Profiles in display order.
    pub profiles: Vec<ProfileConfig>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
/// One overlay profile stored under `[[profiles.profile]]`.
pub struct ProfileConfig {
    /// Stable profile identifier.
    pub id: ProfileId,
    /// Display name shown in the profile list.
    pub name: String,
    /// Image path as entered or chosen by the user.
    pub image: Option<String>,
    /// Optional executable name bound to this profile.
    pub process: Option<String>,
    /// Stable monitor id in short config form: `"DISPLAY1"` for `\\.\DISPLAY1`.
    /// A missing or unknown monitor falls back to the first detected monitor.
    pub monitor: Option<MonitorId>,
    /// Horizontal offset from the monitor center in physical pixels.
    pub offset_x: i32,
    /// Vertical offset from the monitor center in physical pixels.
    pub offset_y: i32,
    /// Uniform overlay scale in the 0.0–2.0 range.
    pub scale: f32,
}

/// Strip the Win32 GDI prefix from `\\.\DISPLAY1` and keep the short form
/// `DISPLAY1` stored in `settings.toml`.
pub fn short_monitor_id(id: &str) -> String {
    id.trim()
        .strip_prefix(r"\\.\")
        .unwrap_or_else(|| id.trim())
        .to_owned()
}

/// Clamp scale to 0.00–2.00 and round to the UI's 0.01 step. Non-finite
/// values fall back to 1.0.
pub fn normalize_scale(value: f32) -> f32 {
    if value.is_finite() {
        (value.clamp(0.0, 2.0) * 100.0).round() / 100.0
    } else {
        1.0
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
/// Hotkey section: global actions and per-profile shortcuts.
pub struct HotkeysConfig {
    #[serde(rename = "global")]
    /// Global actions (toggle overlay/settings, next profile, quit).
    pub global: Vec<GlobalHotkeyConfig>,
    #[serde(rename = "profile")]
    /// Per-profile shortcuts keyed by stable profile id.
    pub profiles: Vec<ProfileHotkeyConfig>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
/// One persisted global shortcut.
pub struct GlobalHotkeyConfig {
    /// Stable action id (for example `toggle_overlay`).
    pub id: String,
    /// Canonical shortcut string, empty when unassigned.
    pub key: String,
    /// Whether the shortcut should be registered.
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
/// One persisted per-profile shortcut.
pub struct ProfileHotkeyConfig {
    /// Profile this shortcut belongs to.
    pub profile_id: ProfileId,
    /// Canonical shortcut string, empty when unassigned.
    pub key: String,
    /// Whether the shortcut should be registered.
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
/// General application options under `[general]`.
pub struct GeneralConfig {
    /// `dark` or `light`.
    pub theme: String,
    /// Whether foreground process changes switch profiles automatically.
    pub auto_switch_profiles: bool,
    /// Fallback mode name: `hide_overlay`, `do_nothing` or `show_profile`.
    pub fallback_mode: String,
    /// Profile activated by the `show_profile` fallback mode.
    pub fallback_profile: Option<ProfileId>,
    /// Master switch for previews in the profile list and Profile Settings.
    pub previews: bool,
    /// Animate GIF and WebP previews in Profile Settings (child of `previews`).
    pub animate_previews: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::first_run()
    }
}

impl AppConfig {
    /// Default configuration used when no configuration file exists.
    pub fn first_run() -> Self {
        Self {
            renderer: RendererConfig::default(),
            window: WindowConfig::default(),
            profiles: ProfilesConfig::default(),
            hotkey: HotkeysConfig::default(),
            general: GeneralConfig::default(),
        }
    }
}

impl Default for RendererConfig {
    fn default() -> Self {
        Self {
            api: "glow".to_owned(),
            backend: "auto".to_owned(),
        }
    }
}

impl Default for ProfileConfig {
    fn default() -> Self {
        Self {
            id: ProfileId::default(),
            name: "Profile".to_owned(),
            image: None,
            process: None,
            monitor: None,
            offset_x: 0,
            offset_y: 0,
            scale: 1.0,
        }
    }
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            global: vec![
                GlobalHotkeyConfig {
                    id: "toggle_overlay".to_owned(),
                    key: "Alt+H".to_owned(),
                    enabled: true,
                },
                GlobalHotkeyConfig {
                    id: "toggle_settings_window".to_owned(),
                    key: "Alt+S".to_owned(),
                    enabled: true,
                },
                GlobalHotkeyConfig {
                    id: "next_profile".to_owned(),
                    key: "Alt+N".to_owned(),
                    enabled: true,
                },
                GlobalHotkeyConfig {
                    id: "quit".to_owned(),
                    key: "Alt+Q".to_owned(),
                    enabled: true,
                },
            ],
            profiles: Vec::new(),
        }
    }
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            theme: "dark".to_owned(),
            auto_switch_profiles: true,
            fallback_mode: "hide_overlay".to_owned(),
            fallback_profile: None,
            previews: true,
            animate_previews: true,
        }
    }
}

/// Result of loading the configuration, including a non-fatal warning.
pub struct LoadOutcome {
    /// Loaded configuration or first-run defaults.
    pub config: AppConfig,
    /// Recovery warning when the primary file was invalid or missing.
    pub warning: Option<String>,
}

/// Path of `settings.toml` next to the current executable.
pub fn default_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(CONFIG_FILE_NAME)))
        .unwrap_or_else(|| PathBuf::from(CONFIG_FILE_NAME))
}

/// Load `path`, falling back to its backup or defaults with a warning.
pub fn load(path: &Path) -> LoadOutcome {
    let backup = backup_path(path);

    if path.exists() {
        match fs::read_to_string(path) {
            Ok(text) if !has_toml_content(&text) => {
                move_corrupt(path);
                let warning = format!("configuration {} is empty; trying backup", path.display());
                return load_backup(&backup, Some(warning));
            }
            Ok(text) => match toml::from_str::<AppConfig>(&text) {
                Ok(config) => {
                    return LoadOutcome {
                        config,
                        warning: None,
                    };
                }
                Err(error) => {
                    move_corrupt(path);
                    let warning = format!(
                        "configuration {} is invalid: {error}; trying backup",
                        path.display()
                    );
                    return load_backup(&backup, Some(warning));
                }
            },
            Err(error) => {
                move_corrupt(path);
                let warning = format!(
                    "configuration {} could not be read: {error}; trying backup",
                    path.display()
                );
                return load_backup(&backup, Some(warning));
            }
        }
    }

    if backup.exists() {
        return load_backup(
            &backup,
            Some(format!(
                "configuration {} is missing; using backup",
                path.display()
            )),
        );
    }

    LoadOutcome {
        config: AppConfig::first_run(),
        warning: None,
    }
}

fn has_toml_content(text: &str) -> bool {
    text.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty() && !trimmed.starts_with('#')
    })
}

fn load_backup(path: &Path, warning: Option<String>) -> LoadOutcome {
    if let Ok(text) = fs::read_to_string(path)
        && has_toml_content(&text)
        && let Ok(config) = toml::from_str::<AppConfig>(&text)
    {
        return LoadOutcome { config, warning };
    }

    LoadOutcome {
        config: AppConfig::first_run(),
        warning,
    }
}

/// Write `config` atomically to `path`, keeping a backup of the last valid file.
pub fn save(path: &Path, config: &AppConfig) -> Result<(), ConfigError> {
    let text = format_config(config);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let tmp = temp_path(path);
    let backup = backup_path(path);

    let write_result = (|| -> io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(error.into());
    }

    if path.exists() {
        // Only refresh the backup from the current primary when it is a valid
        // configuration; a corrupt primary must never overwrite a good .bak.
        let primary_valid = fs::read_to_string(path).ok().is_some_and(|text| {
            has_toml_content(&text) && toml::from_str::<AppConfig>(&text).is_ok()
        });
        if primary_valid && let Err(error) = fs::copy(path, &backup) {
            let _ = fs::remove_file(&tmp);
            return Err(error.into());
        }
        if let Err(error) = fs::remove_file(path) {
            let _ = fs::remove_file(&tmp);
            return Err(error.into());
        }
    }

    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        if backup.exists()
            && let Err(restore_error) = fs::copy(&backup, path)
        {
            tracing::warn!(
                path = %path.display(),
                error = %restore_error,
                "failed to restore configuration backup after save failure"
            );
        }
        return Err(error.into());
    }

    // Keep the last successfully written file as the recovery copy. This makes
    // a manually corrupted primary recover to the latest saved state, not to
    // the previous save.
    if let Err(error) = fs::copy(path, &backup) {
        tracing::warn!(
            path = %backup.display(),
            error = %error,
            "failed to refresh configuration backup"
        );
    }

    Ok(())
}

fn move_corrupt(path: &Path) {
    let corrupt = corrupt_path(path);
    if let Err(error) = fs::remove_file(&corrupt)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(
            path = %corrupt.display(),
            error = %error,
            "failed to remove previous corrupt configuration copy"
        );
    }
    if let Err(error) = fs::rename(path, &corrupt) {
        tracing::warn!(
            path = %path.display(),
            error = %error,
            "failed to move corrupt configuration aside"
        );
    }
}

fn temp_path(path: &Path) -> PathBuf {
    path.with_extension("toml.tmp")
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("toml.bak")
}

fn corrupt_path(path: &Path) -> PathBuf {
    path.with_extension("toml.corrupt")
}

/// Emit a stable, hand-editable TOML file: every string is a basic
/// double-quoted string, scale uses at most two decimals, and only one
/// canonical monitor field is written per profile.
pub fn format_config(config: &AppConfig) -> String {
    let mut out = String::new();

    out.push_str("[renderer]\n");
    key_string(&mut out, "api", &config.renderer.api);
    key_string(&mut out, "backend", &config.renderer.backend);

    if let Some((x, y)) = config.window.position() {
        out.push_str("\n[window]\n");
        key_int(&mut out, "x", i64::from(x));
        key_int(&mut out, "y", i64::from(y));
    }

    out.push_str("\n[profiles]\n");
    if let Some(active) = config.profiles.active {
        key_int(&mut out, "active", profile_id_i64(active));
    }
    for profile in &config.profiles.profiles {
        out.push_str("\n[[profiles.profile]]\n");
        key_int(&mut out, "id", profile_id_i64(profile.id));
        key_string(&mut out, "name", &profile.name);
        if let Some(image) = &profile.image {
            key_string(&mut out, "image", image);
        }
        if let Some(process) = &profile.process {
            key_string(&mut out, "process", process);
        }
        if let Some(monitor) = &profile.monitor {
            key_string(&mut out, "monitor", monitor.as_str());
        }
        key_int(&mut out, "offset_x", i64::from(profile.offset_x));
        key_int(&mut out, "offset_y", i64::from(profile.offset_y));
        key_raw(&mut out, "scale", &format_scale(profile.scale));
    }

    for hotkey in &config.hotkey.global {
        out.push_str("\n[[hotkey.global]]\n");
        key_string(&mut out, "id", &hotkey.id);
        key_string(&mut out, "key", &hotkey.key);
        key_bool(&mut out, "enabled", hotkey.enabled);
    }
    for hotkey in &config.hotkey.profiles {
        out.push_str("\n[[hotkey.profile]]\n");
        key_int(&mut out, "profile_id", profile_id_i64(hotkey.profile_id));
        key_string(&mut out, "key", &hotkey.key);
        key_bool(&mut out, "enabled", hotkey.enabled);
    }

    out.push_str("\n[general]\n");
    key_string(&mut out, "theme", &config.general.theme);
    key_bool(
        &mut out,
        "auto_switch_profiles",
        config.general.auto_switch_profiles,
    );
    key_string(&mut out, "fallback_mode", &config.general.fallback_mode);
    if config.general.fallback_mode == "show_profile"
        && let Some(profile) = config.general.fallback_profile
    {
        key_int(&mut out, "fallback_profile", profile_id_i64(profile));
    }
    key_bool(&mut out, "previews", config.general.previews);
    key_bool(
        &mut out,
        "animate_previews",
        config.general.animate_previews,
    );

    out
}

fn profile_id_i64(id: ProfileId) -> i64 {
    i64::try_from(id.get()).unwrap_or(i64::MAX)
}

fn format_scale(scale: f32) -> String {
    let value = normalize_scale(scale);
    let mut text = format!("{value:.2}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.push('0');
    }
    text
}

/// Basic TOML string with double quotes; backslashes, quotes and control
/// characters are escaped so arbitrary profile names and paths round-trip.
fn toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{08}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{0C}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            ch if ch.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04X}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn key_raw(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push_str(" = ");
    out.push_str(value);
    out.push('\n');
}

fn key_string(out: &mut String, key: &str, value: &str) {
    key_raw(out, key, &toml_string(value));
}

fn key_int(out: &mut String, key: &str, value: i64) {
    key_raw(out, key, &value.to_string());
}

fn key_bool(out: &mut String, key: &str, value: bool) {
    key_raw(out, key, if value { "true" } else { "false" });
}
