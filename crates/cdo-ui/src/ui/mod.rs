use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Align, Color32, Rect, Sense, Vec2, vec2};
use raw_window_handle::HasWindowHandle;

use cdo_core::config::{self, AppConfig, ProfileConfig};
use cdo_core::frame_cap::FrameCap;
use cdo_core::geometry::{self, RectI};
use cdo_core::hotkeys;
use cdo_core::media;
use cdo_core::profile_switch::{self, FallbackMode, SwitchProfile};
use cdo_platform::{
    HotkeyBinding, HotkeyService, InstanceEvent, InstanceListener, MonitorInfo, MonitorWatcher,
    NativeWindowHandle, OverlayRequest, OverlayService, PlatformHandle, ProcessChoice,
    ProcessWatcher, TrayEvent, TrayService, WindowWatcher,
};

use crate::preview_cache::PreviewCache;

mod general;
mod hotkeys_tab;
mod process;
mod profile_settings;
mod profiles;
mod util;
mod widgets;

#[cfg(test)]
mod tests;

use self::util::*;
use self::widgets::*;

const GREEN: Color32 = Color32::from_rgb(86, 184, 126);
const GRAY: Color32 = Color32::from_gray(138);
const ROW_HEIGHT: f32 = 46.0;
const SCROLL_GUTTER: i8 = 7;
const SCROLL_BAR_WIDTH: f32 = 4.0;
const CONTENT_MARGIN: i8 = 3;
const MONITOR_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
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
/// One wheel notch scrolls one hotkey row.
const HOTKEY_WHEEL_ROWS: f32 = 1.0;
/// Free space above and below the hotkey list viewport, matching the tabs.
const HOTKEY_LIST_PADDING: f32 = 6.0;
/// Inner bottom padding of a hotkey card, below its last row.
const HOTKEY_CARD_BOTTOM_PADDING: f32 = 3.0;
/// Vertical gap between hotkey cards.
const HOTKEY_CARD_GAP: f32 = 3.0;
/// Extra line under a hotkey row that has an error/conflict note.
const HOTKEY_ERROR_HEIGHT: f32 = 18.0;
const HOTKEY_ERROR_FONT_SIZE: f32 = 12.0;
const SCROLL_BAR_EDGE_INSET: f32 = 6.0;
/// Drag-and-drop payload: the stable ID of the profile being dragged. The
/// preview slot is derived from the pointer position every frame, so the
/// index of the dragged row never goes stale while neighbours shift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DraggedProfile(u64);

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
    profile_id: u64,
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
    profile_id: u64,
    choices: Vec<ProcessChoice>,
    icon_textures: HashMap<String, egui::TextureHandle>,
}

#[derive(Clone)]
struct Profile {
    id: u64,
    name: String,
    image: Option<String>,
    process: Option<String>,
    monitor: usize,
    offset_x: i32,
    offset_y: i32,
    scale: f32,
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

pub struct OverlayApp {
    tab: Tab,
    dark: bool,
    profiles: Vec<Profile>,
    active_profile: Option<usize>,
    selected_profile: Option<usize>,
    monitor_selection: usize,
    hide_overlay: bool,
    auto_switch_profiles: bool,
    fallback_mode: FallbackMode,
    fallback_profile: Option<usize>,
    global_hotkeys: Vec<Hotkey>,
    profile_hotkeys: Vec<Hotkey>,
    monitors: Vec<MonitorInfo>,
    monitor_watcher: Option<Box<dyn MonitorWatcher>>,
    platform: PlatformHandle,
    /// Native window handle used to keep the window hidden during
    /// hidden-in-tray startup until the user first shows it.
    window_handle: Option<NativeWindowHandle>,
    previews: PreviewCache,
    image_notice: Option<(u64, String)>,
    profiles_scroll_override: Option<f32>,
    profiles_scroll_to_end: bool,
    focus_name_field: bool,
    last_monitor_refresh: Instant,
    next_profile_id: u64,
    config_path: Option<PathBuf>,
    renderer: config::RendererConfig,
    config_saved: bool,
    frame_cap: FrameCap,
    overlay: Option<Box<dyn OverlayService>>,
    overlay_applied: Option<OverlayRequest>,
    overlay_reload_token: u64,
    /// Profile ID and result channel of an image dialog running on a worker
    /// thread, polled in `logic()`.
    image_dialog: Option<(u64, std::sync::mpsc::Receiver<Option<PathBuf>>)>,
    /// Same pattern for Browse .exe in Process binding.
    exe_dialog: Option<(u64, std::sync::mpsc::Receiver<Option<PathBuf>>)>,
    /// Worker thread listing visible processes for "Choose running process...".
    process_dialog: Option<(u64, std::sync::mpsc::Receiver<Vec<ProcessChoice>>)>,
    /// Modal list of running processes waiting for the user's choice.
    process_picker: Option<ProfilePicker>,
    /// Window open/close listener active only while the picker is open.
    process_picker_watcher: Option<Box<dyn WindowWatcher>>,
    /// A window event arrived while the picker list was already reloading.
    process_reload_pending: bool,
    /// Duplicate process-binding rejection, keyed by target profile id.
    process_binding_error: Option<(u64, String)>,
    previews_enabled: bool,
    animate_gif_previews: bool,
    tray_service: Option<Box<dyn TrayService>>,
    process_watcher: Option<Box<dyn ProcessWatcher>>,
    instance_listener: Option<Box<dyn InstanceListener>>,
    hotkey_service: Option<Box<dyn HotkeyService>>,
    hotkey_bindings_applied: Vec<HotkeyBinding>,
    hotkey_registration_errors: HashMap<i32, String>,
    hotkey_capture: Option<HotkeySlot>,
    hotkey_capture_error: Option<String>,
    /// Screen rect of the key field being captured; pointer clicks inside it
    /// are ignored instead of cancelling capture.
    hotkey_capture_rect: Option<Rect>,
    /// Key field rects of the last Hotkeys-tab frame, used to clear a field on
    /// right-click (works for disabled rows too).
    hotkey_field_rects: Vec<(HotkeySlot, Rect)>,
    /// Global row whose Reset was refused because its default shortcut is
    /// currently assigned to another row.
    hotkey_reset_error: Option<HotkeySlot>,
    /// Row whose checkbox enable was refused because another enabled row
    /// already owns its shortcut.
    hotkey_enable_error: Option<HotkeySlot>,
    /// Set by the Quit hotkey or tray menu so the close-request handler lets
    /// the window close instead of hiding it.
    quit_requested: bool,
    settings_visible: bool,
    /// Last known outer top-left of the settings window in logical points,
    /// persisted as `[window] x/y` so the next launch reopens in place.
    window_position: Option<(i32, i32)>,
}

impl OverlayApp {
    #[allow(dead_code)] // Used by the benchmark binary, not by main.rs.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        renderer: String,
        frame_cap: FrameCap,
        platform: PlatformHandle,
    ) -> Self {
        // The benchmark measures the settings window only, without an overlay.
        Self::build(
            cc,
            renderer,
            frame_cap,
            platform,
            AppConfig::first_run(),
            None,
            false,
            None,
        )
    }

    #[allow(dead_code)] // Used by main.rs, not by the benchmark binary.
    pub fn new_with_config(
        cc: &eframe::CreationContext<'_>,
        renderer: String,
        frame_cap: FrameCap,
        platform: PlatformHandle,
        config: AppConfig,
        config_path: PathBuf,
        instance_listener: Option<Box<dyn InstanceListener>>,
    ) -> Self {
        Self::build(
            cc,
            renderer,
            frame_cap,
            platform,
            config,
            Some(config_path),
            true,
            instance_listener,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        cc: &eframe::CreationContext<'_>,
        renderer: String,
        frame_cap: FrameCap,
        platform: PlatformHandle,
        config: AppConfig,
        config_path: Option<PathBuf>,
        enable_overlay: bool,
        instance_listener: Option<Box<dyn InstanceListener>>,
    ) -> Self {
        cc.egui_ctx.all_styles_mut(shared_style);

        eprintln!("renderer: {renderer}");

        let window_handle = cc
            .window_handle()
            .ok()
            .map(|handle| NativeWindowHandle::new(handle.as_raw()));

        let monitors = platform.list_monitors();
        eprintln!("monitors: {} detected", monitors.len());
        #[cfg(debug_assertions)]
        for monitor in &monitors {
            eprintln!("monitor: {}", monitor.label());
        }

        let previews = PreviewCache::new(cc.egui_ctx.clone());
        let monitor_watcher = platform.start_monitor_watcher({
            let ctx = cc.egui_ctx.clone();
            Box::new(move || ctx.request_repaint())
        });
        if monitor_watcher.is_none() {
            eprintln!("monitors: display-change watcher unavailable; polling instead");
        }

        let mut used_ids = HashSet::new();
        let mut max_id = 0u64;
        let mut profiles = Vec::with_capacity(config.profiles.profiles.len());

        for (index, profile) in config.profiles.profiles.iter().enumerate() {
            let mut id = profile.id;
            // IDs are 1-based; zero and duplicates are replaced by a free ID.
            if id == 0 || !used_ids.insert(id) {
                let mut candidate = max_id.saturating_add(1);
                while candidate == 0 || used_ids.contains(&candidate) {
                    candidate = candidate.saturating_add(1);
                }
                id = candidate;
                used_ids.insert(id);
            }
            max_id = max_id.max(id);

            let name = sanitize_profile_name(&profile.name, index);
            let monitor = profile
                .monitor
                .as_deref()
                .and_then(|id| {
                    monitors
                        .iter()
                        .position(|monitor| config::short_monitor_id(&monitor.id) == id)
                })
                .unwrap_or(0);

            profiles.push(Profile {
                id,
                name,
                image: profile.image.clone(),
                process: profile
                    .process
                    .as_deref()
                    .and_then(profile_switch::normalize_process_name),
                monitor,
                offset_x: profile.offset_x,
                offset_y: profile.offset_y,
                scale: sanitize_scale(profile.scale),
            });
        }

        let next_profile_id = if profiles.is_empty() {
            1
        } else {
            max_id.saturating_add(1)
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

        let mut active_profile = config
            .profiles
            .active
            .and_then(|id| profiles.iter().position(|profile| profile.id == id));
        let fallback_profile = config
            .general
            .fallback_profile
            .and_then(|id| profiles.iter().position(|profile| profile.id == id))
            .or_else(|| (!profiles.is_empty()).then_some(0));
        let fallback_mode = FallbackMode::from_config(&config.general.fallback_mode);
        // Resolve the current foreground process once before the first overlay
        // request. Otherwise a process-bound active profile with a
        // `hide_overlay` fallback would flash on screen at startup until the
        // first foreground event arrives. This is a single initial read, not
        // polling: later changes come from the event-driven watcher.
        let mut hide_overlay = false;
        if enable_overlay
            && config.general.auto_switch_profiles
            && let Some(exe) = platform.foreground_process()
        {
            let switch_profiles: Vec<SwitchProfile> = profiles
                .iter()
                .map(|profile| SwitchProfile {
                    id: profile.id,
                    process: profile.process.clone(),
                })
                .collect();
            let active_profile_id = active_profile
                .and_then(|index| profiles.get(index))
                .map(|profile| profile.id);
            let fallback_profile_id = fallback_profile
                .and_then(|index| profiles.get(index))
                .map(|profile| profile.id);
            let action = profile_switch::resolve_switch(
                true,
                Some(exe.as_str()),
                active_profile_id,
                &switch_profiles,
                fallback_mode,
                fallback_profile_id,
            );
            apply_switch_action(action, &profiles, &mut active_profile, &mut hide_overlay);
        }
        // With no active profile yet, the first profile is only highlighted so
        // Profile Settings stays reachable; it does not become active until
        // the user activates it explicitly.
        let selected_profile = active_profile.or_else(|| (!profiles.is_empty()).then_some(0));
        let monitor_selection = selected_profile
            .and_then(|index| profiles.get(index))
            .map(|profile| profile.monitor)
            .unwrap_or(0);

        let overlay = if enable_overlay {
            let overlay = platform.start_overlay();
            if overlay.is_none() {
                eprintln!("overlay: could not start the overlay window thread");
            }
            overlay
        } else {
            None
        };

        // Global hotkeys live on their own hidden window thread; its wake
        // callback requests a repaint, which also ticks `logic()` while the
        // settings window is hidden.
        let hotkey_service = if enable_overlay {
            let wake_ctx = cc.egui_ctx.clone();
            let service =
                platform.start_hotkey_service(Box::new(move || wake_ctx.request_repaint()));
            if service.is_none() {
                eprintln!("hotkeys: could not start the global hotkey listener");
            }
            service
        } else {
            None
        };

        let tray_service = if enable_overlay {
            let wake_ctx = cc.egui_ctx.clone();
            let service = platform.start_tray_service(
                Box::new(move || wake_ctx.request_repaint()),
                config.general.theme != "light",
            );
            if service.is_none() {
                eprintln!("tray: could not start the system tray icon");
            }
            service
        } else {
            None
        };

        let process_watcher = if enable_overlay {
            let wake_ctx = cc.egui_ctx.clone();
            let service =
                platform.start_process_watcher(Box::new(move || wake_ctx.request_repaint()));
            if service.is_none() {
                eprintln!("process watcher: could not start the foreground listener");
            }
            service
        } else {
            None
        };

        if let Some(listener) = &instance_listener {
            let wake_ctx = cc.egui_ctx.clone();
            listener.set_wake(Box::new(move || wake_ctx.request_repaint()));
        }

        // Normal launch is hidden in the tray. If neither tray nor global
        // hotkeys could start, show the window immediately so the app cannot
        // become inaccessible.
        let start_hidden = enable_overlay && (hotkey_service.is_some() || tray_service.is_some());
        if start_hidden {
            // eframe unconditionally calls `set_visible(true)` after painting
            // the first frame; ask the platform to keep that frame invisible
            // and hide the window again in the same frame, so a normal launch
            // stays in the tray from the start. The hide is released on the
            // first explicit show.
            if let Some(handle) = window_handle {
                platform.hide_window_before_first_frame(handle);
            }
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }

        let app = Self {
            tab: Tab::Profiles,
            dark: config.general.theme != "light",
            profiles,
            active_profile,
            selected_profile,
            monitor_selection,
            hide_overlay,
            auto_switch_profiles: config.general.auto_switch_profiles,
            fallback_mode,
            fallback_profile,
            global_hotkeys,
            profile_hotkeys,
            monitors,
            monitor_watcher,
            platform,
            window_handle,
            previews,
            image_notice: None,
            profiles_scroll_override: None,
            profiles_scroll_to_end: false,
            focus_name_field: false,
            last_monitor_refresh: Instant::now(),
            next_profile_id,
            config_path,
            renderer: config.renderer.clone(),
            config_saved: false,
            frame_cap,
            overlay,
            overlay_applied: None,
            overlay_reload_token: 0,
            image_dialog: None,
            exe_dialog: None,
            process_dialog: None,
            process_picker: None,
            process_picker_watcher: None,
            process_reload_pending: false,
            process_binding_error: None,
            previews_enabled: config.general.previews,
            animate_gif_previews: config.general.animate_gif_previews,
            tray_service,
            process_watcher,
            instance_listener,
            hotkey_service,
            hotkey_bindings_applied: Vec::new(),
            hotkey_registration_errors: HashMap::new(),
            hotkey_capture: None,
            hotkey_capture_error: None,
            hotkey_capture_rect: None,
            hotkey_field_rects: Vec::new(),
            hotkey_reset_error: None,
            hotkey_enable_error: None,
            quit_requested: false,
            settings_visible: !start_hidden,
            window_position: config.window.position(),
        };
        app.apply_theme(&cc.egui_ctx);
        app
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

    fn refresh_monitors(&mut self) {
        self.last_monitor_refresh = Instant::now();
        let new = self.platform.list_monitors();
        if new.is_empty() || new == self.monitors {
            return;
        }

        let old = std::mem::replace(&mut self.monitors, new);
        for profile in &mut self.profiles {
            profile.monitor = cdo_platform::remap_index(&old, &self.monitors, profile.monitor);
        }
        self.monitor_selection =
            cdo_platform::remap_index(&old, &self.monitors, self.monitor_selection);
        eprintln!(
            "monitors: configuration changed, {} display(s)",
            self.monitors.len()
        );
    }

    /// Open the native image picker on a worker thread so the file dialog and
    /// its modal loop never block the settings window's event loop. The result
    /// is polled in `logic()` and applied by profile ID (the profile may have
    /// been removed or reordered while the dialog was open).
    fn start_choose_image_for(&mut self, index: usize, ctx: &egui::Context) {
        let Some(profile) = self.profiles.get(index) else {
            return;
        };
        if self.image_dialog.is_some() {
            return;
        }
        let profile_id = profile.id;
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = std::sync::Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-image-dialog".to_owned())
            .spawn(move || {
                let path = platform.choose_image_file();
                let _ = tx.send(path);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            eprintln!("image dialog: could not start the dialog thread: {error}");
            return;
        }
        self.image_dialog = Some((profile_id, rx));
    }

    fn poll_image_dialog(&mut self) {
        let Some((profile_id, rx)) = self.image_dialog.as_ref() else {
            return;
        };
        let profile_id = *profile_id;
        match rx.try_recv() {
            Ok(path) => {
                self.image_dialog = None;
                if let Some(path) = path {
                    self.apply_chosen_image(profile_id, path);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.image_dialog = None;
            }
        }
    }

    fn start_browse_exe_for(&mut self, index: usize, ctx: &egui::Context) {
        let Some(profile) = self.profiles.get(index) else {
            return;
        };
        if self.exe_dialog.is_some() {
            return;
        }
        let profile_id = profile.id;
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = std::sync::Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-exe-dialog".to_owned())
            .spawn(move || {
                let path = platform.choose_executable_file();
                let _ = tx.send(path);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            eprintln!("exe dialog: could not start the dialog thread: {error}");
            return;
        }
        self.exe_dialog = Some((profile_id, rx));
    }

    fn poll_exe_dialog(&mut self) {
        let Some((profile_id, rx)) = self.exe_dialog.as_ref() else {
            return;
        };
        let profile_id = *profile_id;
        match rx.try_recv() {
            Ok(path) => {
                self.exe_dialog = None;
                if let Some(path) = path {
                    let process = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .and_then(profile_switch::normalize_process_name);
                    if let Some(process) = process {
                        self.set_profile_process_by_id(profile_id, Some(process));
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.exe_dialog = None;
            }
        }
    }

    fn apply_chosen_image(&mut self, profile_id: u64, path: PathBuf) {
        let Some(index) = self
            .profiles
            .iter()
            .position(|profile| profile.id == profile_id)
        else {
            return;
        };
        match media::probe(&path) {
            Ok(_) => {
                if let Some(profile) = self.profiles.get_mut(index) {
                    profile.image = Some(path.to_string_lossy().into_owned());
                }
                self.image_notice = None;
                self.previews.reload(path);
                self.prune_previews();
                // Re-render the overlay even when the same file was picked again.
                self.overlay_reload_token = self.overlay_reload_token.wrapping_add(1);
                self.overlay_applied = None;
            }
            Err(error) => {
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                self.image_notice = Some((profile_id, format!("{file_name}: {error}")));
            }
        }
    }

    fn overlay_request(&self) -> OverlayRequest {
        let Some(profile) = self
            .active_profile
            .and_then(|index| self.profiles.get(index))
        else {
            return OverlayRequest {
                image: None,
                monitor: None,
                offset_x: 0,
                offset_y: 0,
                scale: 1.0,
                visible: false,
                reload_token: self.overlay_reload_token,
            };
        };
        OverlayRequest {
            image: self.resolve_image_path(profile),
            monitor: self.monitors.get(profile.monitor).map(|monitor| RectI {
                x: monitor.x,
                y: monitor.y,
                width: monitor.width,
                height: monitor.height,
            }),
            offset_x: profile.offset_x,
            offset_y: profile.offset_y,
            scale: profile.scale,
            visible: !self.hide_overlay,
            reload_token: self.overlay_reload_token,
        }
    }

    /// Publish the active profile's overlay state when it changed. Decoding,
    /// scaling and window updates all happen on background threads; the UI
    /// thread only hands over a small request.
    fn sync_overlay(&mut self) {
        if self.overlay.is_none() {
            return;
        }
        let request = self.overlay_request();
        if self.overlay_applied.as_ref() == Some(&request) {
            return;
        }
        if let Some(overlay) = self.overlay.as_ref() {
            overlay.update(request.clone());
        }
        self.overlay_applied = Some(request);
    }

    fn process_tray_events(&mut self, ctx: &egui::Context) {
        let Some(service) = self.tray_service.as_ref() else {
            return;
        };
        let events = service.drain();
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                TrayEvent::ToggleSettings => self.toggle_settings_window(ctx),
                TrayEvent::ToggleOverlay => self.hide_overlay = !self.hide_overlay,
                TrayEvent::NextProfile => {
                    if let Some(index) =
                        next_profile_index(self.active_profile, self.profiles.len())
                    {
                        self.set_active_profile(index);
                    }
                }
                TrayEvent::Quit => self.quit_app(ctx),
            }
        }
    }

    fn process_instance_events(&mut self, ctx: &egui::Context) {
        let Some(listener) = self.instance_listener.as_ref() else {
            return;
        };
        let events = listener.drain();
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                InstanceEvent::ShowSettings => self.show_settings_window(ctx),
            }
        }
    }

    /// Hide the settings window without exiting; the app keeps running in the
    /// background and the toggle-settings hotkey (or taskbar icon) restores it.
    fn hide_settings_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.settings_visible = false;
        self.cancel_hotkey_capture();
    }

    fn show_settings_window(&mut self, ctx: &egui::Context) {
        // Release the platform hide applied before the first frame, then show
        // and focus the window (also covers the "visible but in the
        // background" case, like the old implementation).
        if let Some(handle) = self.window_handle {
            self.platform.release_hidden_window(handle);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
        self.settings_visible = true;
    }

    /// Same semantics as the `toggle_settings_window` hotkey and old CDO:
    /// hide only when already visible and focused, otherwise show/focus.
    fn toggle_settings_window(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|input| input.viewport().focused == Some(true));
        if self.settings_visible && focused {
            self.hide_settings_window(ctx);
        } else {
            self.show_settings_window(ctx);
        }
    }

    fn quit_app(&mut self, ctx: &egui::Context) {
        self.quit_requested = true;
        self.save_config();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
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
        if let Some(tray) = self.tray_service.as_ref() {
            tray.set_dark_theme(self.dark);
        }
    }

    fn config_snapshot(&self) -> AppConfig {
        let active_profile = self
            .active_profile
            .and_then(|index| self.profiles.get(index))
            .map(|profile| profile.id);
        let fallback_profile = if self.fallback_mode == FallbackMode::ShowProfile {
            self.fallback_profile
                .and_then(|index| self.profiles.get(index))
                .map(|profile| profile.id)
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
                    .map(|profile| ProfileConfig {
                        id: profile.id,
                        name: profile.name.clone(),
                        image: profile.image.clone(),
                        process: profile.process.clone(),
                        monitor: self
                            .monitors
                            .get(profile.monitor)
                            .map(|monitor| config::short_monitor_id(&monitor.id)),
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
                animate_gif_previews: self.animate_gif_previews,
            },
        }
    }

    fn save_config(&mut self) {
        if self.config_saved {
            return;
        }
        let Some(path) = self.config_path.clone() else {
            return;
        };

        let config = self.config_snapshot();
        match config::save(&path, &config) {
            Ok(()) => self.config_saved = true,
            Err(error) => eprintln!("failed to save {}: {error}", path.display()),
        }
    }

    fn tabs(&mut self, ui: &mut egui::Ui) {
        let has_selection = self
            .selected_profile
            .is_some_and(|index| index < self.profiles.len());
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
                }
            }
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        full_width_separator(ui);
        // Compact top gap: together with the fixed 400 px window height it
        // keeps the tab area at a whole number of hotkey rows (6 px padding +
        // 12 × 27 px rows + 6 px padding).
        ui.add_space(1.0);
        ui.checkbox(&mut self.hide_overlay, "Hide overlay");
    }
}

impl Drop for OverlayApp {
    fn drop(&mut self) {
        self.save_config();
    }
}

impl eframe::App for OverlayApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Track the outer top-left in logical points; it is saved on exit and
        // passed back to ViewportBuilder::with_position on the next launch.
        // Minimized windows report no rect, so the last known position stays.
        if let Some(rect) = ctx.input(|input| input.viewport().outer_rect) {
            self.window_position = Some((rect.min.x.round() as i32, rect.min.y.round() as i32));
        }

        self.poll_image_dialog();
        self.poll_exe_dialog();
        self.poll_process_dialog(ctx);
        self.poll_process_picker_window_events(ctx);
        self.previews.poll();
        if !self.previews_enabled {
            self.previews.clear();
        }

        // The title-bar close button and Alt+F4 hide the window instead of
        // exiting: the app exits only through Quit (hotkey or tray).
        if ctx.input(|input| input.viewport().close_requested()) {
            // If neither global hotkeys nor a tray icon are available
            // (non-Windows stub or startup failure), closing must still exit
            // or there would be no way to restore or quit the app.
            let can_restore = self.hotkey_service.is_some() || self.tray_service.is_some();
            if self.quit_requested || !can_restore {
                self.save_config();
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_settings_window(ctx);
            }
        }

        // Tray/instance events are handled in `logic()` because it also runs
        // while the settings window is hidden (eframe's logic-only pass).
        self.process_instance_events(ctx);
        self.process_tray_events(ctx);
        self.process_hotkey_events(ctx);
        self.process_process_events(ctx);
        self.process_hotkey_field_right_clicks(ctx);
        self.process_hotkey_capture(ctx);

        let monitor_event = self
            .monitor_watcher
            .as_ref()
            .is_some_and(|watcher| watcher.changed());
        let fallback_due = self.monitor_watcher.is_none()
            && self.last_monitor_refresh.elapsed() >= MONITOR_REFRESH_INTERVAL;
        #[cfg(debug_assertions)]
        if monitor_event {
            eprintln!("monitors: display-change event received");
        }
        if monitor_event || fallback_due {
            self.refresh_monitors();
        }

        if let Some(tray) = self.tray_service.as_ref() {
            tray.set_hide_overlay(self.hide_overlay);
            tray.set_dark_theme(self.dark);
        }
        self.sync_hotkeys();
        self.sync_overlay();

        let refresh_hz = ctx.input(|input| input.viewport().monitor_refresh_rate);
        #[cfg(debug_assertions)]
        let old_hz = self.frame_cap.hz();
        self.frame_cap.set_refresh(refresh_hz);
        #[cfg(debug_assertions)]
        if old_hz != self.frame_cap.hz() {
            eprintln!(
                "frame cap: {old_hz} -> {} Hz (monitor {refresh_hz:?})",
                self.frame_cap.hz()
            );
        }
        self.frame_cap.wait();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_config();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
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
                ui.add_space(2.0);
                full_width_separator(ui);
                ui.add_space(1.0);
                self.hotkey_field_rects.clear();
                match self.tab {
                    Tab::Profiles => self.profiles_tab(ui),
                    Tab::ProfileSettings => self.profile_settings_tab(ui),
                    Tab::Hotkeys => self.hotkeys_tab(ui),
                    Tab::General => self.general_tab(ui),
                }
                // UI edits (checkbox, Reset, capture click, profile changes)
                // reach the OS listener in the same frame.
                self.sync_hotkeys();
            });
        self.process_picker_modal(ui.ctx());
    }
}
