use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use eframe::egui;
use egui::{Align, Color32, Rect, Sense, Vec2, vec2};

use cdo_core::config::{self, AppConfig, ProfileConfig};
use cdo_core::geometry::{self, RectI};
use cdo_core::hotkeys;
use cdo_core::ids::{MonitorId, ProfileId};
use cdo_core::profile_switch::{self, FallbackMode};
use cdo_platform::{MonitorInfo, OverlayRequest, ProcessChoice};

use crate::preview_cache::PreviewCache;

mod dialogs;
mod general;
mod hotkeys_tab;
mod process;
mod profile_settings;
mod profiles;
mod util;
mod widgets;

use self::dialogs::{DialogAction, MessageDialog};
use self::util::*;
use self::widgets::*;

const GREEN: Color32 = Color32::from_rgb(86, 184, 126);
const GRAY: Color32 = Color32::from_gray(138);
const ROW_HEIGHT: f32 = 46.0;
const SCROLL_GUTTER: i8 = 7;
const SCROLL_BAR_WIDTH: f32 = 4.0;
const CONTENT_MARGIN: i8 = 3;
const MAX_PROFILE_NAME_CHARS: usize = 100;
const TOOLTIP_WIDTH: f32 = 300.0;
const COMBO_WIDTH: f32 = 120.0;
const COMBO_HEIGHT: f32 = 22.0;
const COMBO_ROW_HEIGHT: f32 = 22.0;
const COMBO_ROW_SPACING: f32 = 2.0;
const COMBO_VISIBLE_ROWS: usize = 5;
/// How far outside the visible list viewport a release still counts as a drop.
const DROP_VIEWPORT_MARGIN: f32 = 6.0;
const PROCESS_PICKER_VISIBLE_ROWS: usize = 5;
const PROCESS_PICKER_ROW_SPACING: f32 = 4.0;
const HOTKEY_ROW_HEIGHT: f32 = 27.0;
/// Wheel distance in hotkey rows.
const HOTKEY_WHEEL_ROWS: f32 = 1.0;
/// Free space above and below the hotkey list viewport, matching the tabs.
const HOTKEY_LIST_PADDING: f32 = 6.0;
/// Inner bottom padding of a hotkey card, below its last row.
const HOTKEY_CARD_BOTTOM_PADDING: f32 = 6.0;
/// Vertical gap between hotkey cards, matching section spacing elsewhere.
const HOTKEY_CARD_GAP: f32 = 6.0;
const SCROLL_BAR_EDGE_INSET: f32 = 6.0;
/// Drag-and-drop payload: the stable ID of the profile being dragged. The
/// preview slot is derived from the pointer position every frame, so the
/// index of the dragged row never goes stale while neighbours shift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DraggedProfile(ProfileId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DragPreview {
    /// Index of the dragged profile in the real (not preview) order.
    from: usize,
    /// Slot in the preview list where the profile will land (empty frame).
    gap: usize,
    /// True on the frame the mouse button was released.
    releasing: bool,
}

/// Offset from the row centre to the pointer at the moment the drag started.
/// Keeping it makes the floating card stay under the grabbed spot instead of
/// jumping its centre to the cursor.
#[derive(Clone, Copy)]
struct DragAnchor {
    profile_id: ProfileId,
    offset: Vec2,
}

fn drag_anchor_id() -> egui::Id {
    egui::Id::unique("profile_drag_anchor")
}

/// Stable IDs and UI labels of the global hotkeys. Default keys live in
/// `config::HotkeysConfig::default`.
const GLOBAL_HOTKEY_LABELS: [(&str, &str); 4] = [
    ("toggle_overlay", "Toggle overlay"),
    ("toggle_settings_window", "Toggle settings window"),
    ("next_profile", "Next profile"),
    ("quit", "Quit"),
];

/// Action IDs passed to the global hotkey listener. `1..=4` are the fixed
/// global actions; per-profile hotkeys start at [`PROFILE_HOTKEY_ACTION_BASE`]
/// with the profile's current list index as offset.
const HOTKEY_ACTION_TOGGLE_OVERLAY: i32 = 1;
const HOTKEY_ACTION_TOGGLE_SETTINGS: i32 = 2;
const HOTKEY_ACTION_NEXT_PROFILE: i32 = 3;
const HOTKEY_ACTION_QUIT: i32 = 4;
const PROFILE_HOTKEY_ACTION_BASE: i32 = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Profiles,
    ProfileSettings,
    Hotkeys,
    General,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::Profiles => "Profiles",
            Self::ProfileSettings => "Profile Settings",
            Self::Hotkeys => "Hotkeys",
            Self::General => "General",
        }
    }
}

struct ProfilePicker {
    profile_id: ProfileId,
    choices: Vec<ProcessChoice>,
    icon_textures: HashMap<String, egui::TextureHandle>,
}

#[derive(Clone)]
struct Profile {
    id: ProfileId,
    name: String,
    image: Option<String>,
    process: Option<String>,
    monitor: usize,
    offset_x: i32,
    offset_y: i32,
    scale: f32,
    /// Bumped when this profile's image is re-picked/reloaded so the overlay
    /// re-reads the file even when the path is unchanged.
    reload_token: u64,
}

fn profile_id_valid(id: ProfileId) -> bool {
    id.get() >= 1 && id.get() <= ProfileId::MAX_VALUE
}

fn clamp_profile_offsets(
    offset_x: i32,
    offset_y: i32,
    monitors: &[MonitorInfo],
    monitor: usize,
) -> (i32, i32) {
    let Some(monitor) = monitors.get(monitor) else {
        // No real monitor to clamp against (for example, portable stubs or a
        // transient empty monitor list): keep the saved offsets intact.
        return (offset_x, offset_y);
    };
    (
        geometry::clamp_offset(offset_x, monitor.width),
        geometry::clamp_offset(offset_y, monitor.height),
    )
}

fn next_free_profile_id(start: ProfileId, used: impl Fn(ProfileId) -> bool) -> ProfileId {
    let mut candidate = if profile_id_valid(start) {
        start
    } else {
        ProfileId::new(1)
    };
    while used(candidate) {
        candidate = if candidate.get() >= ProfileId::MAX_VALUE {
            ProfileId::new(1)
        } else {
            candidate.next()
        };
    }
    candidate
}

#[derive(Clone)]
struct Hotkey {
    id: String,
    label: String,
    key: String,
    default_key: String,
    enabled: bool,
}

/// Row whose shortcut is currently being captured from the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotkeySlot {
    Global(usize),
    Profile(usize),
}

enum ProfileAction {
    Select(usize),
    OpenSettings(usize),
    Activate(usize),
    Rename(usize),
    Duplicate(usize),
    OpenImageLocation(usize),
    Remove(usize),
    Move { from: usize, insert_at: usize },
}

/// Portable settings window state and egui views.
pub struct SettingsUi {
    tab: Tab,
    dark: bool,
    profiles: Vec<Profile>,
    active_profile: Option<ProfileId>,
    selected_profile: Option<ProfileId>,
    monitor_selection: usize,
    hide_overlay: bool,
    auto_switch_profiles: bool,
    fallback_mode: FallbackMode,
    fallback_profile: Option<ProfileId>,
    global_hotkeys: Vec<Hotkey>,
    profile_hotkeys: Vec<Hotkey>,
    monitors: Vec<MonitorInfo>,
    previews: PreviewCache,
    /// Modal message dialogs waiting in stack order (newest at the front and
    /// visible; closing it reveals the previous one).
    dialogs: VecDeque<MessageDialog>,
    /// Preview paths/errors already reported in a modal (avoid repeats on the
    /// automatic 5-second retry).
    notified_preview_errors: HashMap<PathBuf, String>,
    /// OS hotkey registration errors already reported in a modal.
    notified_hotkey_registration_errors: HashMap<i32, String>,
    profiles_scroll_override: Option<f32>,
    profiles_scroll_to_end: bool,
    focus_name_field: bool,
    /// Profile row that should take keyboard focus on its next layout pass
    /// (after creating, duplicating or deleting a profile).
    focus_profile_row: Option<ProfileId>,
    next_profile_id: ProfileId,
    config_path: Option<PathBuf>,
    renderer: config::RendererConfig,
    config_saved: bool,
    /// Modal list of running processes waiting for the user's choice.
    process_picker: Option<ProfilePicker>,
    previews_enabled: bool,
    animate_previews: bool,
    hotkey_registration_errors: HashMap<i32, String>,
    hotkey_capture: Option<HotkeySlot>,
    /// Screen rect of the key field being captured; pointer clicks inside it
    /// are ignored instead of cancelling capture.
    hotkey_capture_rect: Option<Rect>,
    /// Key field rects of the last Hotkeys-tab frame, used to clear a field on
    /// right-click (works for disabled rows too).
    hotkey_field_rects: Vec<(HotkeySlot, Rect)>,
    /// Last known outer top-left of the settings window in logical points,
    /// persisted as `[window] x/y` so the next launch reopens in place.
    window_position: Option<(i32, i32)>,
    /// The foreground process changed or a binding was edited; the
    /// orchestrator must re-evaluate switching once.
    process_refresh_requested: bool,
    /// Pending native image dialog request for this profile.
    pending_image_dialog: Option<ProfileId>,
    /// Pending native "Browse .exe..." dialog request for this profile.
    pending_exe_dialog: Option<ProfileId>,
    /// Pending process-picker list worker request for this profile.
    pending_process_dialog: Option<ProfileId>,
    /// Pending "show in file manager" request.
    pending_reveal_path: Option<PathBuf>,
}

impl SettingsUi {
    /// Build the settings UI state from the persisted config and the initial
    /// monitor list. Platform services and the event loop live in `cdo-app`.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: AppConfig,
        config_path: Option<PathBuf>,
        monitors: Vec<MonitorInfo>,
    ) -> Self {
        cc.egui_ctx.all_styles_mut(shared_style);

        let previews = PreviewCache::new(cc.egui_ctx.clone());
        // Reserve every valid explicit ID first so a generated replacement for
        // a missing/invalid/duplicate ID can never steal a later profile's ID.
        let reserved_ids: HashSet<ProfileId> = config
            .profiles
            .profiles
            .iter()
            .map(|profile| profile.id)
            .filter(|id| profile_id_valid(*id))
            .collect();
        let mut used_ids = HashSet::new();
        let mut max_id = ProfileId::new(0);
        let mut profiles = Vec::with_capacity(config.profiles.profiles.len());

        for (index, profile) in config.profiles.profiles.iter().enumerate() {
            let mut id = profile.id;
            // IDs are 1-based and must fit a TOML integer; zero, oversized
            // and duplicate IDs are replaced by an ID free both in the
            // already assigned rows and in the reserved explicit IDs.
            if !profile_id_valid(id) || !used_ids.insert(id) {
                id = next_free_profile_id(ProfileId::new(1), |candidate| {
                    reserved_ids.contains(&candidate) || used_ids.contains(&candidate)
                });
                used_ids.insert(id);
            }
            max_id = max_id.max(id);

            let name = sanitize_profile_name(&profile.name, index);
            let monitor = profile
                .monitor
                .as_ref()
                .and_then(|id| {
                    monitors.iter().position(|monitor| {
                        config::short_monitor_id(monitor.id.as_str())
                            == config::short_monitor_id(id.as_str())
                    })
                })
                .unwrap_or(0);

            let (offset_x, offset_y) =
                clamp_profile_offsets(profile.offset_x, profile.offset_y, &monitors, monitor);
            profiles.push(Profile {
                id,
                name,
                image: profile.image.clone(),
                process: profile
                    .process
                    .as_deref()
                    .and_then(profile_switch::normalize_process_name),
                monitor,
                offset_x,
                offset_y,
                scale: sanitize_scale(profile.scale),
                reload_token: 0,
            });
        }

        let next_profile_id = if profiles.is_empty() {
            ProfileId::new(1)
        } else {
            let start = if max_id.get() >= ProfileId::MAX_VALUE {
                ProfileId::new(1)
            } else {
                max_id.next()
            };
            next_free_profile_id(start, |candidate| {
                profiles.iter().any(|profile| profile.id == candidate)
            })
        };
        let mut profile_hotkeys: Vec<Hotkey> = profiles
            .iter()
            .map(|profile| Hotkey {
                id: String::new(),
                label: format!("Show {}", profile.name),
                key: String::new(),
                default_key: String::new(),
                enabled: false,
            })
            .collect();
        for (index, profile) in profiles.iter().enumerate() {
            let saved = config
                .hotkey
                .profiles
                .iter()
                .find(|hotkey| hotkey.profile_id == profile.id);
            if let Some(hotkey) = profile_hotkeys.get_mut(index) {
                apply_saved_hotkey(
                    hotkey,
                    saved.map(|saved| (saved.key.as_str(), saved.enabled)),
                );
            }
        }

        // Defaults come from the config module so a fresh file and the first
        // run in memory always agree on the same keys.
        let default_hotkeys = config::HotkeysConfig::default().global;
        let mut global_hotkeys = GLOBAL_HOTKEY_LABELS
            .iter()
            .map(|(id, label)| {
                let default_key = default_hotkeys
                    .iter()
                    .find(|hotkey| hotkey.id == *id)
                    .map(|hotkey| hotkey.key.clone())
                    .unwrap_or_default();
                Hotkey {
                    id: (*id).to_owned(),
                    label: (*label).to_owned(),
                    key: default_key.clone(),
                    default_key,
                    enabled: true,
                }
            })
            .collect::<Vec<_>>();
        for hotkey in &mut global_hotkeys {
            let saved = config
                .hotkey
                .global
                .iter()
                .find(|saved| saved.id == hotkey.id);
            apply_saved_hotkey(
                hotkey,
                saved.map(|saved| (saved.key.as_str(), saved.enabled)),
            );
        }

        let active_profile = config
            .profiles
            .active
            .filter(|id| profiles.iter().any(|profile| profile.id == *id));
        let fallback_profile = config
            .general
            .fallback_profile
            .filter(|id| profiles.iter().any(|profile| profile.id == *id))
            .or_else(|| profiles.first().map(|profile| profile.id));
        let fallback_mode = FallbackMode::from_config(&config.general.fallback_mode);
        // With no active profile yet, the first profile is only highlighted so
        // Profile Settings stays reachable; it does not become active until
        // the user activates it explicitly.
        let selected_profile =
            active_profile.or_else(|| profiles.first().map(|profile| profile.id));
        let monitor_selection = selected_profile
            .and_then(|id| profiles.iter().find(|profile| profile.id == id))
            .map(|profile| profile.monitor)
            .unwrap_or(0);

        let mut ui = Self {
            tab: Tab::Profiles,
            dark: config.general.theme != "light",
            profiles,
            active_profile,
            selected_profile,
            monitor_selection,
            hide_overlay: false,
            auto_switch_profiles: config.general.auto_switch_profiles,
            fallback_mode,
            fallback_profile,
            global_hotkeys,
            profile_hotkeys,
            monitors,
            previews,
            dialogs: VecDeque::new(),
            notified_preview_errors: HashMap::new(),
            notified_hotkey_registration_errors: HashMap::new(),
            profiles_scroll_override: None,
            profiles_scroll_to_end: false,
            focus_name_field: false,
            focus_profile_row: selected_profile,
            next_profile_id,
            config_path,
            renderer: config.renderer.clone(),
            config_saved: false,
            process_picker: None,
            previews_enabled: config.general.previews,
            animate_previews: config.general.animate_previews,
            hotkey_registration_errors: HashMap::new(),
            hotkey_capture: None,
            hotkey_capture_rect: None,
            hotkey_field_rects: Vec::new(),
            window_position: config.window.position(),
            process_refresh_requested: false,
            pending_image_dialog: None,
            pending_exe_dialog: None,
            pending_process_dialog: None,
            pending_reveal_path: None,
        };
        ui.apply_theme(&cc.egui_ctx);
        ui.queue_startup_config_dialogs();
        ui
    }

    /// Index of a profile by its stable ID (transient UI iteration helper).
    pub fn profile_index(&self, id: ProfileId) -> Option<usize> {
        self.profiles.iter().position(|profile| profile.id == id)
    }

    /// True when the enabled `toggle_settings_window` hotkey is configured
    /// and not known to have failed OS registration, so it can restore a
    /// hidden settings window.
    pub fn has_restorable_hotkey(&self) -> bool {
        self.desired_hotkey_bindings().iter().any(|binding| {
            binding.id == HOTKEY_ACTION_TOGGLE_SETTINGS
                && !self.hotkey_registration_errors.contains_key(&binding.id)
        })
    }

    /// Commit a pending profile-name edit when the window is hidden.
    pub fn finish_name_editing(&mut self) {
        self.normalize_profile_names();
    }

    /// Freeze animated previews when the settings window is hidden.
    pub fn pause_previews(&mut self) {
        self.previews.pause_animations();
    }

    /// Resume animated previews after the settings window is shown again.
    pub fn resume_previews(&mut self) {
        self.previews.resume_animations();
    }

    /// Index of the active profile in the current list, if any.
    pub fn active_profile_index(&self) -> Option<usize> {
        self.active_profile.and_then(|id| self.profile_index(id))
    }

    /// Index of the selected profile in the current list, if any.
    pub fn selected_profile_index(&self) -> Option<usize> {
        self.selected_profile.and_then(|id| self.profile_index(id))
    }

    /// Replace the detected monitor list and keep every profile selection
    /// pointing at the same physical display by stable id.
    pub fn update_monitors(&mut self, new: Vec<MonitorInfo>) {
        if new.is_empty() || new == self.monitors {
            return;
        }

        let old = std::mem::replace(&mut self.monitors, new);
        for profile in &mut self.profiles {
            profile.monitor = cdo_platform::remap_index(&old, &self.monitors, profile.monitor);
            let (offset_x, offset_y) = clamp_profile_offsets(
                profile.offset_x,
                profile.offset_y,
                &self.monitors,
                profile.monitor,
            );
            profile.offset_x = offset_x;
            profile.offset_y = offset_y;
        }
        self.monitor_selection =
            cdo_platform::remap_index(&old, &self.monitors, self.monitor_selection);
        tracing::debug!(
            count = self.monitors.len(),
            "monitors: configuration changed"
        );
    }

    fn resolve_image_path(&self, profile: &Profile) -> Option<PathBuf> {
        profile
            .image
            .as_deref()
            .map(|image| resolve_image_path(self.config_path.as_deref(), image))
    }

    /// Queue the preview decode for a profile that is about to be drawn, if
    /// previews are enabled. Cached, pending and failed paths are ignored by
    /// the cache itself.
    fn request_preview(&mut self, index: usize) {
        if !self.previews_enabled {
            return;
        }
        if let Some(path) = self
            .profiles
            .get(index)
            .and_then(|profile| self.resolve_image_path(profile))
        {
            self.previews.request(path);
        }
    }

    /// Free preview textures that no profile references anymore.
    fn prune_previews(&mut self) {
        let keep: HashSet<PathBuf> = self
            .profiles
            .iter()
            .filter_map(|profile| self.resolve_image_path(profile))
            .collect();
        self.previews.retain(&keep);
    }

    /// Apply an image path that has already passed [`media::probe`] on a
    /// worker thread, avoiding synchronous disk access on the UI thread.
    pub fn apply_validated_image(&mut self, profile_id: ProfileId, path: PathBuf) {
        let Some(index) = self
            .profiles
            .iter()
            .position(|profile| profile.id == profile_id)
        else {
            return;
        };
        if let Some(profile) = self.profiles.get_mut(index) {
            profile.image = Some(path.to_string_lossy().into_owned());
            // Re-render the overlay even when the same file was picked again,
            // without touching the reload token of the currently active profile
            // when a different (inactive) profile is edited.
            profile.reload_token = profile.reload_token.wrapping_add(1);
        }
        self.notified_preview_errors.remove(&path);
        if self.previews_enabled {
            self.previews.reload(path);
            self.prune_previews();
        } else {
            self.previews.clear();
        }
    }

    /// Report a rejected image choice for `profile_id` without changing it.
    /// The profile keeps its previous image; Yes reopens the chooser, No
    /// leaves the previous image in place.
    pub fn show_image_error(&mut self, profile_id: ProfileId, path: &Path, error: &str) {
        if self.profile_index(profile_id).is_none() {
            return;
        }
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        self.push_yes_no_dialog(
            format!(
                "Failed to load image \"{file_name}\": {error}.\n\nTry choosing another image?\nYes — choose another file. No — keep the previous image."
            ),
            DialogAction::RetryImage(profile_id),
            DialogAction::None,
        );
    }

    /// Build the overlay request for the active profile and current monitors.
    pub fn overlay_request(&self) -> OverlayRequest {
        let Some(profile) = self
            .active_profile_index()
            .and_then(|index| self.profiles.get(index))
        else {
            return OverlayRequest {
                image: None,
                monitor: None,
                offset_x: 0,
                offset_y: 0,
                scale: 1.0,
                visible: false,
                reload_token: 0,
            };
        };
        let monitor = self.monitors.get(profile.monitor);
        let (offset_x, offset_y) = clamp_profile_offsets(
            profile.offset_x,
            profile.offset_y,
            &self.monitors,
            profile.monitor,
        );
        OverlayRequest {
            image: self.resolve_image_path(profile),
            monitor: monitor.map(|monitor| RectI {
                x: monitor.x,
                y: monitor.y,
                width: monitor.width,
                height: monitor.height,
            }),
            offset_x,
            offset_y,
            scale: profile.scale,
            visible: !self.hide_overlay,
            reload_token: profile.reload_token,
        }
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        let theme = if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        let mut visuals = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };

        if self.dark {
            visuals.panel_fill = Color32::from_rgb(24, 26, 31);
            visuals.window_fill = Color32::from_rgb(24, 26, 31);
            visuals.extreme_bg_color = Color32::from_rgb(15, 17, 21);
            visuals.faint_bg_color = Color32::from_rgb(31, 34, 41);
        }

        ctx.set_theme(theme);
        ctx.set_visuals_of(theme, visuals);
        ctx.all_styles_mut(shared_style);
    }

    fn config_snapshot(&self) -> AppConfig {
        let active_profile = self.active_profile;
        let fallback_profile = if self.fallback_mode == FallbackMode::ShowProfile {
            self.fallback_profile
                .filter(|id| self.profiles.iter().any(|profile| profile.id == *id))
        } else {
            None
        };

        AppConfig {
            renderer: self.renderer.clone(),
            window: config::WindowConfig {
                x: self.window_position.map(|(x, _)| x),
                y: self.window_position.map(|(_, y)| y),
            },
            profiles: config::ProfilesConfig {
                active: active_profile,
                profiles: self
                    .profiles
                    .iter()
                    .enumerate()
                    .map(|(index, profile)| ProfileConfig {
                        id: profile.id,
                        name: sanitize_profile_name(&profile.name, index),
                        image: profile.image.clone(),
                        process: profile.process.clone(),
                        monitor: self.monitors.get(profile.monitor).map(|monitor| {
                            MonitorId::new(config::short_monitor_id(monitor.id.as_str()))
                        }),
                        offset_x: profile.offset_x,
                        offset_y: profile.offset_y,
                        scale: profile.scale,
                    })
                    .collect(),
            },
            hotkey: config::HotkeysConfig {
                global: self
                    .global_hotkeys
                    .iter()
                    .map(|hotkey| config::GlobalHotkeyConfig {
                        id: hotkey.id.clone(),
                        key: hotkey.key.clone(),
                        enabled: hotkey.enabled,
                    })
                    .collect(),
                profiles: self
                    .profiles
                    .iter()
                    .enumerate()
                    .filter_map(|(index, profile)| {
                        self.profile_hotkeys
                            .get(index)
                            .map(|hotkey| config::ProfileHotkeyConfig {
                                profile_id: profile.id,
                                key: hotkey.key.clone(),
                                enabled: hotkey.enabled,
                            })
                    })
                    .collect(),
            },
            general: config::GeneralConfig {
                theme: if self.dark { "dark" } else { "light" }.to_owned(),
                auto_switch_profiles: self.auto_switch_profiles,
                fallback_mode: self.fallback_mode.config_value().to_owned(),
                fallback_profile,
                previews: self.previews_enabled,
                animate_previews: self.animate_previews,
            },
        }
    }

    /// Persist the configuration once; later calls are no-ops.
    pub fn save_config(&mut self) {
        if self.config_saved {
            return;
        }
        let Some(path) = self.config_path.clone() else {
            return;
        };

        let config = self.config_snapshot();
        match config::save(&path, &config) {
            Ok(()) => self.config_saved = true,
            Err(error) => {
                tracing::error!(path = %path.display(), %error, "failed to save configuration")
            }
        }
    }

    fn tabs(&mut self, ui: &mut egui::Ui) {
        let has_selection = self.selected_profile_index().is_some();
        if !has_selection {
            self.selected_profile = None;
            if self.tab == Tab::ProfileSettings {
                self.tab = Tab::Profiles;
            }
        }

        let spacing = 2.0;
        let width = ((ui.available_width() - spacing * 3.0) / 4.0).max(1.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = spacing;
            ui.spacing_mut().button_padding.x = 4.0;
            for tab in [
                Tab::Profiles,
                Tab::ProfileSettings,
                Tab::Hotkeys,
                Tab::General,
            ] {
                let selected = self.tab == tab;
                let enabled = tab != Tab::ProfileSettings || has_selection;
                let button = egui::Button::new(tab.label()).selected(selected);
                let response = ui
                    .add_enabled_ui(enabled, |ui| ui.add_sized([width, 24.0], button))
                    .inner;
                if !enabled {
                    response
                        .clone()
                        .on_disabled_hover_text("Select a profile in Profiles to edit it");
                }
                if response.clicked() {
                    self.tab = tab;
                    if tab == Tab::Profiles {
                        // Returning from another tab should restore keyboard
                        // focus to the selected row so Delete keeps working.
                        self.focus_profile_row = self.selected_profile;
                    }
                }
            }
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        full_width_separator(ui);
        // Compact top gap between the separator and the footer controls.
        ui.add_space(1.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.hide_overlay, "Hide overlay");
        });
    }
}

impl Drop for SettingsUi {
    fn drop(&mut self) {
        self.save_config();
    }
}

impl SettingsUi {
    /// Draw the settings window content. Returns after issuing any UI requests
    /// (dialogs, process refresh, reveal) through the request accessors.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let fill = ui.visuals().panel_fill;
        ui.painter().rect_filled(ui.max_rect(), 0.0, fill);

        egui::Panel::bottom("footer")
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(fill).inner_margin(egui::Margin {
                left: CONTENT_MARGIN + SCROLL_GUTTER,
                right: CONTENT_MARGIN,
                top: 0,
                bottom: 4,
            }))
            .show(ui, |ui| {
                self.footer(ui);
            });

        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: CONTENT_MARGIN,
                right: CONTENT_MARGIN,
                top: 6,
                bottom: 0,
            })
            .show(ui, |ui| {
                self.tabs(ui);
                if self.tab != Tab::ProfileSettings {
                    self.normalize_profile_names();
                }
                ui.add_space(2.0);
                full_width_separator(ui);
                ui.add_space(1.0);
                self.hotkey_field_rects.clear();
                if self.tab != Tab::ProfileSettings {
                    self.previews.keep_animation(None);
                }
                match self.tab {
                    Tab::Profiles => self.profiles_tab(ui),
                    Tab::ProfileSettings => self.profile_settings_tab(ui),
                    Tab::Hotkeys => self.hotkeys_tab(ui),
                    Tab::General => self.general_tab(ui),
                }
            });
        if self.dialogs.is_empty() {
            self.process_picker_modal(ui.ctx());
        } else {
            self.message_dialog_modal(ui.ctx());
        }
    }

    /// Trim names and replace empty/whitespace-only names with `Profile N`
    /// when the Profile Settings name field is not actively being edited.
    fn normalize_profile_names(&mut self) {
        for (index, profile) in self.profiles.iter_mut().enumerate() {
            profile.name = sanitize_profile_name(&profile.name, index);
        }
    }

    /// Poll background preview decodes; called once per frame by the app loop.
    pub fn poll_previews(&mut self) {
        if self.previews_enabled {
            self.previews.poll();
            self.previews.schedule_retry_repaint();
            self.notify_selected_preview_error();
        } else {
            self.previews.clear();
            self.notified_preview_errors.clear();
        }
    }

    fn notify_selected_preview_error(&mut self) {
        let Some(profile) = self
            .selected_profile_index()
            .and_then(|index| self.profiles.get(index))
        else {
            return;
        };
        let Some(path) = self.resolve_image_path(profile) else {
            return;
        };
        match self.previews.error(&path) {
            Some(error) => {
                if self
                    .notified_preview_errors
                    .get(&path)
                    .is_some_and(|notified| notified == &error)
                {
                    return;
                }
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                self.notified_preview_errors
                    .insert(path.clone(), error.clone());
                self.push_yes_no_dialog(
                    format!(
                        "Failed to load image \"{file_name}\": {error}.\n\nTry loading it again?\nYes — retry now. No — keep the current state."
                    ),
                    DialogAction::RetryPreview(path),
                    DialogAction::None,
                );
            }
            None => {
                self.notified_preview_errors.remove(&path);
            }
        }
    }

    /// Store the settings-window top-left position in logical points.
    pub fn set_window_position(&mut self, position: (i32, i32)) {
        self.window_position = Some(position);
    }

    /// Profile id of the open process picker, if any.
    pub fn process_picker_profile(&self) -> Option<ProfileId> {
        self.process_picker.as_ref().map(|picker| picker.profile_id)
    }

    /// True while the process picker modal is open.
    pub fn process_picker_open(&self) -> bool {
        self.process_picker.is_some()
    }

    /// True while a hotkey field is capturing keyboard input.
    pub fn hotkey_capture_active(&self) -> bool {
        self.hotkey_capture.is_some()
    }

    /// Replace OS hotkey registration errors and queue one modal for each
    /// newly failed shortcut (unchanged failures are not repeated).
    pub fn set_hotkey_registration_errors(&mut self, errors: Vec<cdo_platform::RegistrationError>) {
        let mut new_messages = Vec::new();
        let mut registration_errors = HashMap::new();
        let mut notified_errors = HashMap::new();
        for error in errors {
            let label = self.hotkey_label_for_action(error.id);
            let message = format!("{label}: Unavailable: {}", error.message);
            if self
                .notified_hotkey_registration_errors
                .get(&error.id)
                .is_none_or(|previous| previous != &message)
            {
                new_messages.push(message.clone());
            }
            notified_errors.insert(error.id, message);
            registration_errors.insert(error.id, error.message);
        }
        // Preserve the report's own order inside the batch while placing the
        // whole batch on top of dialogs that were already waiting.
        for message in new_messages.into_iter().rev() {
            self.show_info_dialog(message);
        }
        self.notified_hotkey_registration_errors = notified_errors;
        self.hotkey_registration_errors = registration_errors;
    }

    /// Clear OS registration errors after new bindings were applied.
    pub fn clear_hotkey_registration_errors(&mut self) {
        self.hotkey_registration_errors.clear();
    }

    /// True when the user hid the overlay.
    pub fn hide_overlay_visible(&self) -> bool {
        self.hide_overlay
    }

    /// True when the dark theme is active.
    pub fn theme_dark(&self) -> bool {
        self.dark
    }

    /// Toggle the stored "Hide overlay" flag.
    pub fn toggle_overlay_visibility(&mut self) {
        self.hide_overlay = !self.hide_overlay;
    }

    /// Activate the next profile in list order, wrapping around.
    pub fn next_profile(&mut self) {
        if let Some(index) = next_profile_index(self.active_profile_index(), self.profiles.len()) {
            self.set_active_profile(index);
        }
    }

    /// Activate the profile at `index` and reveal the overlay (profile hotkey).
    pub fn activate_profile_and_show(&mut self, index: usize) {
        if index < self.profiles.len() {
            self.set_active_profile(index);
            self.hide_overlay = false;
        }
    }

    /// Take the pending "re-evaluate foreground process" request flag.
    pub fn take_process_refresh_request(&mut self) -> bool {
        std::mem::take(&mut self.process_refresh_requested)
    }

    /// Take a pending native image dialog request.
    pub fn take_pending_image_dialog(&mut self) -> Option<ProfileId> {
        self.pending_image_dialog.take()
    }

    /// Take a pending native "Browse .exe..." dialog request.
    pub fn take_pending_exe_dialog(&mut self) -> Option<ProfileId> {
        self.pending_exe_dialog.take()
    }

    /// Take a pending process-picker worker request.
    pub fn take_pending_process_dialog(&mut self) -> Option<ProfileId> {
        self.pending_process_dialog.take()
    }

    /// Take a pending "reveal path in file manager" request.
    pub fn take_pending_reveal_path(&mut self) -> Option<PathBuf> {
        self.pending_reveal_path.take()
    }
}
