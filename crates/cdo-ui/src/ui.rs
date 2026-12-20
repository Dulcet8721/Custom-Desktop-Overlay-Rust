use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::style::ScrollStyle;
use egui::{
    Align, Color32, FontId, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2,
    vec2,
};
use raw_window_handle::HasWindowHandle;

use cdo_core::config::{self, AppConfig, ProfileConfig};
use cdo_core::frame_cap::FrameCap;
use cdo_core::geometry::{self, RectI};
use cdo_core::hotkeys;
use cdo_core::media;
use cdo_core::profile_switch::{self, FallbackMode, SwitchAction, SwitchProfile};
use cdo_platform::{
    HotkeyBinding, HotkeyEvent, HotkeyService, InstanceEvent, InstanceListener, MonitorInfo,
    MonitorWatcher, NativeWindowHandle, OverlayRequest, OverlayService, PlatformHandle,
    ProcessChoice, ProcessEvent, ProcessWatcher, TrayEvent, TrayService, WindowWatcher,
};

use crate::preview_cache::{PreviewCache, PreviewEntry};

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

#[derive(Default)]
struct HotkeyRowResponse {
    capture_clicked: bool,
    reset_clicked: bool,
    changed: bool,
    enable_blocked: bool,
    key_rect: Option<Rect>,
}

/// Result of looking at one frame of keyboard/pointer input while capturing.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CaptureInput {
    None,
    Cancel,
    Invalid(&'static str),
    Captured(String),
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

/// Apply a resolved focus-change action to the active profile and visibility,
/// returning the newly activated profile index when switching occurred.
fn apply_switch_action(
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

    fn start_choose_process_for(&mut self, index: usize, ctx: &egui::Context) {
        let Some(profile) = self.profiles.get(index) else {
            return;
        };
        if self.process_dialog.is_some() {
            return;
        }
        let profile_id = profile.id;
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = std::sync::Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-process-list".to_owned())
            .spawn(move || {
                let choices = platform.list_window_processes();
                let _ = tx.send(choices);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            eprintln!("process list: could not start the worker thread: {error}");
            return;
        }
        self.process_dialog = Some((profile_id, rx));
        self.process_reload_pending = false;
    }

    fn start_process_list_refresh(&mut self, ctx: &egui::Context) {
        let Some(picker) = self.process_picker.as_ref() else {
            return;
        };
        if self.process_dialog.is_some() {
            return;
        }
        let profile_id = picker.profile_id;
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = std::sync::Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-process-list".to_owned())
            .spawn(move || {
                let choices = platform.list_window_processes();
                let _ = tx.send(choices);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            eprintln!("process list: could not start the worker thread: {error}");
            return;
        }
        self.process_dialog = Some((profile_id, rx));
        self.process_reload_pending = false;
    }

    fn install_process_choices(
        &mut self,
        profile_id: u64,
        choices: Vec<ProcessChoice>,
        ctx: &egui::Context,
    ) {
        let textures = icon_textures_for(ctx, &choices);
        match self.process_picker.as_mut() {
            Some(picker) if picker.profile_id == profile_id => {
                if picker.choices != choices {
                    picker.choices = choices;
                    picker.icon_textures = textures;
                }
            }
            _ => {
                self.process_picker = Some(ProfilePicker {
                    profile_id,
                    choices,
                    icon_textures: textures,
                });
            }
        }
        if self.process_picker_watcher.is_none() {
            let wake_ctx = ctx.clone();
            self.process_picker_watcher = self
                .platform
                .start_window_watcher(Box::new(move || wake_ctx.request_repaint()));
        }
    }

    fn poll_process_dialog(&mut self, ctx: &egui::Context) {
        let Some((profile_id, rx)) = self.process_dialog.as_ref() else {
            return;
        };
        let profile_id = *profile_id;
        match rx.try_recv() {
            Ok(choices) => {
                self.process_dialog = None;
                // The profile may have been removed while the list was built.
                if self.profiles.iter().any(|profile| profile.id == profile_id) {
                    self.install_process_choices(profile_id, choices, ctx);
                    if self.process_reload_pending && self.process_dialog.is_none() {
                        self.start_process_list_refresh(ctx);
                    }
                } else {
                    self.close_process_picker();
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.process_dialog = None;
            }
        }
    }

    fn poll_process_picker_window_events(&mut self, ctx: &egui::Context) {
        let changed = self
            .process_picker_watcher
            .as_ref()
            .is_some_and(|watcher| watcher.changed());
        if !changed || self.process_picker.is_none() {
            return;
        }
        if self.process_dialog.is_some() {
            self.process_reload_pending = true;
        } else {
            self.start_process_list_refresh(ctx);
        }
    }

    fn close_process_picker(&mut self) {
        self.process_picker = None;
        self.process_picker_watcher = None;
        self.process_dialog = None;
        self.process_reload_pending = false;
    }

    fn process_owner_except(&self, process: &str, profile_id: u64) -> Option<String> {
        let normalized = profile_switch::normalize_process_name(process)?;
        self.profiles
            .iter()
            .find(|profile| {
                profile.id != profile_id
                    && profile
                        .process
                        .as_deref()
                        .and_then(profile_switch::normalize_process_name)
                        .as_deref()
                        == Some(normalized.as_str())
            })
            .map(|profile| profile.name.clone())
    }

    fn set_profile_process_by_id(&mut self, profile_id: u64, process: Option<String>) {
        let Some(index) = self
            .profiles
            .iter()
            .position(|profile| profile.id == profile_id)
        else {
            return;
        };
        if let Some(process) = process.as_deref()
            && let Some(owner) = self.process_owner_except(process, profile_id)
        {
            self.process_binding_error = Some((profile_id, format!("Already bound to {owner}")));
            return;
        }
        if self
            .process_binding_error
            .as_ref()
            .is_some_and(|(id, _)| *id == profile_id)
        {
            self.process_binding_error = None;
        }
        if self.profiles[index].process == process {
            return;
        }
        self.profiles[index].process = process;
        self.refresh_process_state();
    }

    /// Re-evaluate the current foreground process after an edit that affects
    /// switching. This posts one message to the hook thread; there is no
    /// periodic polling.
    fn refresh_process_state(&self) {
        if let Some(watcher) = self.process_watcher.as_ref() {
            watcher.refresh();
        }
    }

    fn process_process_events(&mut self, _ctx: &egui::Context) {
        let Some(watcher) = self.process_watcher.as_ref() else {
            return;
        };
        let events = watcher.drain();
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                ProcessEvent::Foreground { exe } => self.apply_foreground_process(&exe),
            }
        }
    }

    fn apply_foreground_process(&mut self, exe: &str) {
        let profiles: Vec<SwitchProfile> = self
            .profiles
            .iter()
            .map(|profile| SwitchProfile {
                id: profile.id,
                process: profile.process.clone(),
            })
            .collect();
        let active_profile_id = self
            .active_profile
            .and_then(|index| self.profiles.get(index))
            .map(|profile| profile.id);
        let fallback_profile_id = self
            .fallback_profile
            .and_then(|index| self.profiles.get(index))
            .map(|profile| profile.id);
        let action = profile_switch::resolve_switch(
            self.auto_switch_profiles,
            Some(exe),
            active_profile_id,
            &profiles,
            self.fallback_mode,
            fallback_profile_id,
        );
        if let Some(index) = apply_switch_action(
            action,
            &self.profiles,
            &mut self.active_profile,
            &mut self.hide_overlay,
        ) {
            self.select_profile(index);
        }
    }

    fn process_picker_modal(&mut self, ctx: &egui::Context) {
        let Some(picker) = self.process_picker.as_ref() else {
            return;
        };
        let profile_id = picker.profile_id;
        let Some(profile_name) = self
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .map(|profile| profile.name.clone())
        else {
            self.close_process_picker();
            return;
        };
        let used_by: Vec<Option<String>> = picker
            .choices
            .iter()
            .map(|choice| self.process_owner_except(&choice.exe, profile_id))
            .collect();

        let mut chosen: Option<String> = None;
        let mut close_clicked = false;
        let list_height = PROCESS_PICKER_VISIBLE_ROWS as f32 * ROW_HEIGHT
            + (PROCESS_PICKER_VISIBLE_ROWS - 1) as f32 * PROCESS_PICKER_ROW_SPACING;
        let wheel_multiplier = (ROW_HEIGHT + PROCESS_PICKER_ROW_SPACING) / 40.0;
        let response = egui::Modal::new(egui::Id::unique("process_picker_modal")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(RichText::new("Choose running process").size(13.0).strong());
            ui.label(
                RichText::new(format!(
                    "Bind to profile: {}",
                    shorten_text(&profile_name, 44)
                ))
                .size(11.0)
                .color(GRAY),
            );
            ui.add_space(4.0);
            if picker.choices.is_empty() {
                ui.label(RichText::new("No running window processes found.").color(GRAY));
            } else {
                egui::ScrollArea::vertical()
                    .max_height(list_height)
                    .animated(false)
                    .wheel_scroll_multiplier(vec2(1.0, wheel_multiplier))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        scroll_sides(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = PROCESS_PICKER_ROW_SPACING;
                            for (index, choice) in picker.choices.iter().enumerate() {
                                let texture = picker.icon_textures.get(&choice.exe);
                                let owner = used_by[index].as_deref();
                                let clicked = ui
                                    .push_id(("process_picker_row", choice.exe.as_str()), |ui| {
                                        process_picker_row(ui, choice, texture, owner)
                                    })
                                    .inner;
                                if clicked {
                                    chosen = Some(choice.exe.clone());
                                }
                            }
                        });
                    });
            }
            ui.add_space(4.0);
            if ui
                .add_sized([ui.available_width(), 24.0], egui::Button::new("Cancel"))
                .clicked()
            {
                close_clicked = true;
            }
        });

        if let Some(exe) = chosen {
            self.close_process_picker();
            self.set_profile_process_by_id(profile_id, Some(exe));
        } else if close_clicked || response.should_close() {
            self.close_process_picker();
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

    fn hotkey_mut(&mut self, slot: HotkeySlot) -> Option<&mut Hotkey> {
        match slot {
            HotkeySlot::Global(index) => self.global_hotkeys.get_mut(index),
            HotkeySlot::Profile(index) => self.profile_hotkeys.get_mut(index),
        }
    }

    fn set_hotkey_key(&mut self, slot: HotkeySlot, key: String) {
        if let Some(hotkey) = self.hotkey_mut(slot) {
            hotkey.key = key;
        }
    }

    /// Label of the action owning `slot`, used in conflict messages.
    fn hotkey_slot_label(&self, slot: HotkeySlot) -> String {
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
    fn hotkey_owner_of(&self, exclude: HotkeySlot, canonical: &str) -> Option<String> {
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
    fn enable_conflict_for(&self, slot: HotkeySlot, hotkey: &Hotkey) -> Option<String> {
        if hotkey.enabled {
            return None;
        }
        let canonical = hotkeys::normalize(&hotkey.key)?;
        self.hotkey_owner_of(slot, &canonical)
    }

    /// Resolve every hotkey row (global rows first, then profile rows) against
    /// the others: canonical shortcut, invalid flag and conflict owner.
    fn resolved_hotkeys(&self) -> Vec<hotkeys::ResolvedHotkey> {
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
    fn desired_hotkey_bindings(&self) -> Vec<HotkeyBinding> {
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
    fn sync_hotkeys(&mut self) {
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

    fn process_hotkey_events(&mut self, ctx: &egui::Context) {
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

    fn apply_hotkey_action(&mut self, action_id: i32, ctx: &egui::Context) {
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
    fn process_hotkey_field_right_clicks(&mut self, ctx: &egui::Context) {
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

    fn process_hotkey_capture(&mut self, ctx: &egui::Context) {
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

    fn cancel_hotkey_capture(&mut self) {
        self.hotkey_capture = None;
        self.hotkey_capture_error = None;
        self.hotkey_capture_rect = None;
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

    fn profiles_tab(&mut self, ui: &mut egui::Ui) {
        let add_height = 28.0;
        let row_spacing = ui.spacing().item_spacing.y;
        let row_step = ROW_HEIGHT + row_spacing;
        let list_height = 5.0 * ROW_HEIGHT + 4.0 * row_spacing;
        // One wheel notch moves 40 px. A profile occupies 46 px plus the 4 px
        // inter-row gap, so scale the wheel delta to move exactly one row.
        let wheel_multiplier = row_step / 40.0;
        let mut action = None;
        // Adding or duplicating a profile appends it at the end of the list.
        // The jump to the bottom is requested through `scroll_to_cursor`
        // inside the scroll area on the frame the new row is laid out; the
        // area itself is not animated, so there is no easing/trailing drift.
        let scroll_to_end = std::mem::take(&mut self.profiles_scroll_to_end);
        let scroll_override = self.profiles_scroll_override.take();

        scroll_sides(ui, |ui| {
            ui.add_space(6.0);
            section(ui, "Profiles", |ui| {
                egui::Frame::NONE
                    .stroke(Stroke::new(
                        1.0,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ))
                    .corner_radius(3)
                    .inner_margin(2)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if self.profiles.is_empty() {
                            ui.allocate_ui(vec2(ui.available_width(), list_height), |ui| {
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new("No profiles yet. Add one below.")
                                            .color(GRAY),
                                    );
                                });
                            });
                        } else {
                            let mut scroll_area = egui::ScrollArea::vertical()
                                .max_height(list_height)
                                .animated(false)
                                .wheel_scroll_multiplier(vec2(1.0, wheel_multiplier))
                                .auto_shrink([false, false]);
                            if let Some(offset) = scroll_override {
                                scroll_area = scroll_area.vertical_scroll_offset(offset);
                            }
                            let scroll_output = scroll_area.show(ui, |ui| {
                                // Content coordinates of the list are known before
                                // any row is laid out: the first slot starts at the
                                // cursor and the visible part is the clip rect.
                                let content_top = ui.cursor().top();
                                let viewport = ui.clip_rect();
                                let pointer = ui.ctx().pointer_latest_pos();
                                let releasing = ui.input(|input| input.pointer.any_released());
                                let dragged =
                                    egui::DragAndDrop::payload::<DraggedProfile>(ui.ctx())
                                        .and_then(|payload| {
                                            self.profiles
                                                .iter()
                                                .position(|profile| profile.id == payload.0)
                                        });

                                // While a profile is dragged, the list shows a live
                                // preview: the gap slot (empty frame) follows the
                                // pointer's grid slot and the neighbours shift around
                                // it. Releasing outside the list cancels the drag.
                                let preview = dragged.and_then(|from| {
                                    let pointer = pointer?;
                                    let gap = drop_gap(
                                        pointer.y,
                                        content_top,
                                        self.profiles.len(),
                                        row_step,
                                    )?;
                                    if releasing
                                        && !viewport.expand(DROP_VIEWPORT_MARGIN).contains(pointer)
                                    {
                                        None
                                    } else {
                                        Some(DragPreview {
                                            from,
                                            gap,
                                            releasing,
                                        })
                                    }
                                });

                                if let Some(preview) = preview {
                                    if preview.releasing {
                                        if preview.gap != preview.from {
                                            action = Some(ProfileAction::Move {
                                                from: preview.from,
                                                insert_at: preview.gap,
                                            });
                                        }
                                    } else {
                                        // Windows maps Grabbing to the 4-arrow "move"
                                        // cursor; keep the hand used before the drag.
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                }

                                scroll_sides(ui, |ui| {
                                    self.profile_rows(ui, &mut action, preview);
                                    if scroll_to_end {
                                        // Places the bottom of the freshly laid out
                                        // content at the bottom of the viewport in
                                        // this same pass, with no animation.
                                        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                                    }
                                });

                                // Consume the payload ourselves on release so a drop
                                // outside the list is discarded right away.
                                if releasing && dragged.is_some() {
                                    let _ =
                                        egui::DragAndDrop::take_payload::<DraggedProfile>(ui.ctx());
                                }
                            });

                            // Auto-scroll while a profile is dragged near the
                            // top or bottom edge of the visible list.
                            if egui::DragAndDrop::has_payload_of_type::<DraggedProfile>(ui.ctx())
                                && let Some(pointer) = ui.ctx().pointer_latest_pos()
                            {
                                let rect = scroll_output.inner_rect;
                                let edge = 26.0;
                                let direction = if pointer.y >= rect.top() - 10.0
                                    && pointer.y < rect.top() + edge
                                {
                                    -1.0
                                } else if pointer.y > rect.bottom() - edge
                                    && pointer.y <= rect.bottom() + 10.0
                                {
                                    1.0
                                } else {
                                    0.0
                                };
                                if direction != 0.0
                                    && pointer.x >= rect.left()
                                    && pointer.x <= rect.right()
                                {
                                    let current = scroll_output.state.clamped_offset().y;
                                    let max_scroll =
                                        (scroll_output.content_size.y - rect.height()).max(0.0);
                                    let dt = ui.input(|input| input.stable_dt).min(0.05);
                                    let next =
                                        (current + direction * 140.0 * dt).clamp(0.0, max_scroll);
                                    if (next - current).abs() > 0.01 {
                                        self.profiles_scroll_override = Some(next);
                                        ui.ctx().request_repaint();
                                    }
                                }
                            }
                        }
                    });

                ui.add_space(2.0);
                if ui
                    .add_sized(
                        [ui.available_width(), add_height],
                        egui::Button::new("+ Add Profile"),
                    )
                    .clicked()
                {
                    self.add_profile();
                }
            });
        });

        if let Some(action) = action {
            self.apply_profile_action(action);
        }
    }

    fn row_data(&self, index: usize) -> RowData {
        let profile = &self.profiles[index];
        let previews_enabled = self.previews_enabled;
        let image_path = self.resolve_image_path(profile);
        let preview = if previews_enabled {
            image_path
                .as_ref()
                .and_then(|path| self.previews.entry(path))
        } else {
            None
        };
        let preview_error = previews_enabled
            && image_path
                .as_ref()
                .is_some_and(|path| self.previews.error(path).is_some());
        let preview_pending = previews_enabled
            && image_path
                .as_ref()
                .is_some_and(|path| self.previews.is_pending(path));
        let has_image = profile.image.is_some();
        let image_name = image_display_name(profile.image.as_deref());
        let subtitle = if preview_error {
            format!("{image_name} — image error")
        } else {
            image_name
        };

        RowData {
            id: profile.id,
            name: profile.name.clone(),
            subtitle,
            preview,
            preview_pending,
            preview_error,
            has_image,
            previews_enabled,
            selected: self.selected_profile == Some(index),
            active: self.active_profile == Some(index),
        }
    }

    /// Draw the list in preview order: while dragging, the gap slot shows the
    /// empty drop frame and the dragged profile is painted as an unclipped
    /// floating card that follows the pointer. On the release frame the dragged
    /// profile is drawn in its landing slot and the move is applied afterwards.
    fn profile_rows(
        &mut self,
        ui: &mut egui::Ui,
        action: &mut Option<ProfileAction>,
        preview: Option<DragPreview>,
    ) {
        let slots: Vec<Option<usize>> = match preview {
            Some(preview) => preview_slots(self.profiles.len(), preview.from, preview.gap),
            None => (0..self.profiles.len()).map(Some).collect(),
        };
        let mut ghost: Option<(usize, Vec2)> = None;

        // Previews are requested lazily: only rows that are actually laid out
        // (the visible list rows and the floating drag copy) trigger decoding.
        for source in slots {
            match source {
                Some(index) => {
                    self.request_preview(index);
                    self.profile_row(ui, index, action);
                }
                None => {
                    let Some(preview) = preview else {
                        continue;
                    };
                    if preview.releasing {
                        // Release frame: the row is shown in its landing slot.
                        self.request_preview(preview.from);
                        self.profile_row(ui, preview.from, action);
                    } else {
                        let (rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), ROW_HEIGHT),
                            Sense::hover(),
                        );
                        paint_profile_placeholder(ui.painter(), rect, ui.visuals());
                        ghost = Some((preview.from, rect.size()));
                    }
                }
            }
        }

        // The floating copy lives on its own top-most layer whose clip rect is
        // the whole window, so it is never cut off by the list viewport while
        // auto-scrolling near its edge.
        if let Some((index, size)) = ghost
            && let Some(pointer) = ui.ctx().pointer_latest_pos()
        {
            let anchor = ui
                .ctx()
                .data(|data| data.get_temp::<DragAnchor>(drag_anchor_id()))
                .filter(|anchor| anchor.profile_id == self.profiles[index].id)
                .map(|anchor| anchor.offset)
                .unwrap_or(Vec2::ZERO);
            let rect = Rect::from_center_size(pointer - anchor, size);
            let layer =
                egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("profile_drag_ghost"));
            let painter = ui.ctx().layer_painter(layer);
            let visuals = ui.visuals().clone();
            self.request_preview(index);
            let data = self.row_data(index);
            let look = RowLook {
                selected: false,
                hovered: false,
                lifted: true,
            };
            paint_profile_row(&painter, rect, &visuals, &data, look);
        }
    }

    fn profile_row(&self, ui: &mut egui::Ui, index: usize, action: &mut Option<ProfileAction>) {
        let data = self.row_data(index);
        let profile_id = data.id;

        // Rows are keyed by stable profile ID, not by position, so drag state,
        // tooltips and the context menu follow the same profile after a move.
        ui.push_id(("profile_row", profile_id), |ui| {
            let (rect, response) = ui.allocate_exact_size(
                vec2(ui.available_width(), ROW_HEIGHT),
                Sense::click_and_drag(),
            );
            let visuals = ui.visuals().clone();
            let look = RowLook {
                selected: data.selected,
                hovered: response.hovered(),
                lifted: false,
            };
            let (name_truncated, subtitle_truncated) =
                paint_profile_row(ui.painter(), rect, &visuals, &data, look);

            // Remember where inside the row the user grabbed it, so the
            // floating copy keeps that point under the cursor.
            if response.drag_started()
                && let Some(pointer) = response
                    .interact_pointer_pos()
                    .or_else(|| ui.ctx().pointer_latest_pos())
            {
                let anchor = DragAnchor {
                    profile_id,
                    offset: pointer - rect.center(),
                };
                ui.ctx()
                    .data_mut(|data| data.insert_temp(drag_anchor_id(), anchor));
            }

            response.dnd_set_drag_payload(DraggedProfile(profile_id));
            let response = response.on_hover_and_drag_cursor(egui::CursorIcon::PointingHand);
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }

            if response.secondary_clicked() {
                *action = Some(ProfileAction::Select(index));
            }
            if response.double_clicked() {
                *action = Some(ProfileAction::Activate(index));
            } else if response.clicked() {
                *action = Some(ProfileAction::Select(index));
            }

            if (name_truncated || subtitle_truncated) && profile_tooltips_ready(ui, &response) {
                if name_truncated {
                    show_row_tooltip(ui, &response, rect, &data.name, true);
                }
                if subtitle_truncated {
                    show_row_tooltip(ui, &response, rect, &data.subtitle, false);
                }
            }

            let has_image = data.has_image;
            response.context_menu(|ui| {
                if ui.button("Open settings").clicked() {
                    *action = Some(ProfileAction::OpenSettings(index));
                    ui.close();
                }
                if ui.button("Show in overlay").clicked() {
                    *action = Some(ProfileAction::Activate(index));
                    ui.close();
                }
                ui.separator();
                if ui.button("Rename").clicked() {
                    *action = Some(ProfileAction::Rename(index));
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    *action = Some(ProfileAction::Duplicate(index));
                    ui.close();
                }
                if ui
                    .add_enabled(has_image, egui::Button::new("Open image location"))
                    .clicked()
                {
                    *action = Some(ProfileAction::OpenImageLocation(index));
                    ui.close();
                }
                ui.separator();
                if ui.button("Remove").clicked() {
                    *action = Some(ProfileAction::Remove(index));
                    ui.close();
                }
            });
        });
    }

    fn apply_profile_action(&mut self, action: ProfileAction) {
        match action {
            ProfileAction::Select(index) => {
                self.select_profile(index);
            }
            ProfileAction::OpenSettings(index) => {
                self.select_profile(index);
                self.tab = Tab::ProfileSettings;
            }
            ProfileAction::Activate(index) => {
                self.set_active_profile(index);
                // Explicit activation shows the profile even if automatic
                // fallback had hidden the overlay.
                self.hide_overlay = false;
            }
            ProfileAction::Rename(index) => {
                self.select_profile(index);
                self.tab = Tab::ProfileSettings;
                self.focus_name_field = true;
            }
            ProfileAction::Duplicate(index) => self.duplicate_profile(index),
            ProfileAction::OpenImageLocation(index) => {
                self.select_profile(index);
                if let Some(profile) = self.profiles.get(index)
                    && let Some(path) = self.resolve_image_path(profile)
                {
                    self.platform.reveal_in_file_manager(&path);
                }
            }
            ProfileAction::Remove(index) => self.remove_profile(index),
            ProfileAction::Move { from, insert_at } => self.move_profile(from, insert_at),
        }
        // Removal, move or duplicate can change which profile wins a process
        // match or the fallback selection.
        self.process_binding_error = None;
        self.refresh_process_state();
    }

    /// Reorder a profile together with its per-profile hotkey and keep every
    /// index-based selection pointing at the same logical profile.
    fn move_profile(&mut self, from: usize, insert_at: usize) {
        #[cfg(debug_assertions)]
        eprintln!("profile move: from={from} insert_at={insert_at}");
        if from >= self.profiles.len() || insert_at >= self.profiles.len() || from == insert_at {
            return;
        }

        let profile = self.profiles.remove(from);
        let hotkey = self.profile_hotkeys.remove(from);
        let insert_at = insert_at.min(self.profiles.len());
        self.profiles.insert(insert_at, profile);
        self.profile_hotkeys.insert(insert_at, hotkey);

        let remap = |slot: &mut Option<usize>| {
            if let Some(old) = *slot {
                *slot = Some(remap_reordered_index(old, from, insert_at));
            }
        };
        remap(&mut self.active_profile);
        remap(&mut self.selected_profile);
        remap(&mut self.fallback_profile);
        if let Some(selected) = self.selected_profile {
            self.monitor_selection = self.profiles[selected].monitor;
        }
    }

    /// Keep the monitor highlight in sync when another profile is opened.
    fn select_profile(&mut self, index: usize) {
        if self.selected_profile != Some(index)
            && let Some(profile) = self.profiles.get(index)
        {
            self.monitor_selection = profile.monitor;
        }
        self.selected_profile = Some(index);
    }

    /// Make a profile active and keep the list focused on it. Hotkey and
    /// process-based switching should go through this method as well, so the
    /// currently shown profile is always selected for editing.
    fn set_active_profile(&mut self, index: usize) {
        if index >= self.profiles.len() {
            return;
        }
        self.active_profile = Some(index);
        self.select_profile(index);
    }

    fn add_profile(&mut self) {
        let index = self.profiles.len();
        let name = format!("Profile {}", index + 1);
        let id = self.next_profile_id;
        self.next_profile_id = self.next_profile_id.saturating_add(1);
        self.profiles.push(Profile {
            id,
            name: name.clone(),
            image: None,
            process: None,
            monitor: 0,
            offset_x: 0,
            offset_y: 0,
            scale: 1.0,
        });
        self.profile_hotkeys.push(Hotkey {
            id: String::new(),
            label: format!("Show {name}"),
            key: String::new(),
            default_key: String::new(),
            enabled: false,
        });
        if self.fallback_profile.is_none() {
            self.fallback_profile = Some(index);
        }
        // Only select the new profile for editing; activation stays explicit
        // (double-click/context menu, profile hotkey or process switch).
        self.select_profile(index);
        self.profiles_scroll_to_end = true;
        // Adding a profile can change the fallback target/priority.
        self.refresh_process_state();
    }

    fn duplicate_profile(&mut self, index: usize) {
        if index >= self.profiles.len() {
            return;
        }
        let mut profile = self.profiles[index].clone();
        profile.id = self.next_profile_id;
        self.next_profile_id = self.next_profile_id.saturating_add(1);
        profile.name = format!("{} copy", profile.name);
        profile.process = None;
        let new_index = self.profiles.len();
        let name = profile.name.clone();
        self.profiles.push(profile);
        self.profile_hotkeys.push(Hotkey {
            id: String::new(),
            label: format!("Show {name}"),
            key: String::new(),
            default_key: String::new(),
            enabled: false,
        });
        self.select_profile(new_index);
        self.profiles_scroll_to_end = true;
    }

    fn remove_profile(&mut self, index: usize) {
        if index >= self.profiles.len() {
            return;
        }
        self.profiles.remove(index);
        self.profile_hotkeys.remove(index);

        self.active_profile = match self.active_profile {
            Some(active) if active == index => None,
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
        self.selected_profile = match self.selected_profile {
            Some(selected) if selected == index => {
                if self.profiles.is_empty() {
                    None
                } else {
                    Some(index.min(self.profiles.len() - 1))
                }
            }
            Some(selected) if selected > index => Some(selected - 1),
            other => other,
        };
        self.fallback_profile = match self.fallback_profile {
            Some(profile) if profile == index => {
                if self.profiles.is_empty() {
                    None
                } else {
                    Some(0)
                }
            }
            Some(profile) if profile > index => Some(profile - 1),
            other => other,
        };
        if let Some(selected) = self.selected_profile {
            self.monitor_selection = self.profiles[selected].monitor;
        }
        self.prune_previews();
    }

    fn profile_settings_tab(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.selected_profile else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Select a profile in the Profiles tab to edit it.").color(GRAY),
                );
            });
            return;
        };

        if index >= self.profiles.len() {
            self.selected_profile = None;
            return;
        }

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
        let (monitor_width, monitor_height) = monitors
            .get(profile.monitor)
            .map(|monitor| (monitor.width, monitor.height))
            .unwrap_or((2560, 1440));
        let (half_width, half_height) = (monitor_width / 2, monitor_height / 2);
        profile.offset_x = geometry::clamp_offset(profile.offset_x, monitor_width);
        profile.offset_y = geometry::clamp_offset(profile.offset_y, monitor_height);
        profile.scale = sanitize_scale(profile.scale);

        let previews_enabled = self.previews_enabled;
        let image_path = self.resolve_image_path(&profile);
        if previews_enabled && let Some(path) = &image_path {
            // Lazy loading: only the preview of the profile open in Profile
            // Settings is requested while this tab is visible. This variant
            // also decodes downscaled GIF frames (for playback and for the
            // duration / FPS shown in Image Info).
            self.previews.request_animated(path.clone());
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
            && self.animate_gif_previews
            && let Some(path) = image_path.as_deref()
        {
            self.previews.animation_texture(path)
        } else {
            None
        };
        let animated_texture = animated.as_ref().map(|(texture, _)| texture.clone());
        let image_notice = self
            .image_notice
            .as_ref()
            .filter(|(profile_id, _)| *profile_id == profile.id)
            .map(|(_, message)| message.clone());
        let image_error = image_notice.as_deref().or(preview_error.as_deref());
        let image_text = if profile.image.is_some() {
            image_display_name(profile.image.as_deref())
        } else {
            "No image selected".to_owned()
        };
        let mut choose_image_clicked = false;
        let mut choose_process_clicked = false;
        let mut browse_exe_clicked = false;
        let original_process = profile.process.clone();
        let binding_error: Option<String> = self
            .process_binding_error
            .as_ref()
            .filter(|(id, _)| *id == profile.id)
            .map(|(_, message)| message.clone())
            .or_else(|| {
                profile
                    .process
                    .as_deref()
                    .and_then(|process| self.process_owner_except(process, profile.id))
                    .map(|owner| format!("Already bound to {owner}"))
            });
        let focus_name_field = std::mem::take(&mut self.focus_name_field);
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
                        if focus_name_field {
                            response.request_focus();
                        }
                    });

                    ui.add_space(0.0);

                    section(ui, "Image Info", |ui| {
                        let name_color = if profile.image.is_some() {
                            ui.visuals().text_color()
                        } else {
                            GRAY
                        };
                        let name_font = FontId::proportional(12.0);
                        let name_truncated = ui
                            .painter()
                            .layout_no_wrap(image_text.clone(), name_font, name_color)
                            .size()
                            .x
                            > ui.available_width();
                        let name_response = ui.add(
                            egui::Label::new(
                                RichText::new(&image_text).size(12.0).color(name_color),
                            )
                            .truncate()
                            .show_tooltip_when_elided(false),
                        );
                        if profile.image.is_some() && name_truncated {
                            with_wrapped_tooltip(name_response, &[&image_text]);
                        }

                        let (data_text, data_color) = if let Some(error) = image_error {
                            (error.to_owned(), ui.visuals().error_fg_color)
                        } else if let Some(info) = preview.as_ref().map(PreviewEntry::info) {
                            (info.metadata_label(), GRAY)
                        } else if preview_pending {
                            ("Loading…".to_owned(), GRAY)
                        } else {
                            (String::new(), GRAY)
                        };
                        if !data_text.is_empty() {
                            let data_font = FontId::proportional(10.5);
                            let data_truncated = ui
                                .painter()
                                .layout_no_wrap(data_text.clone(), data_font, data_color)
                                .size()
                                .x
                                > ui.available_width();
                            let response = ui.add(
                                egui::Label::new(
                                    RichText::new(&data_text).size(10.5).color(data_color),
                                )
                                .truncate()
                                .show_tooltip_when_elided(false),
                            );
                            if image_error.is_some() && data_truncated {
                                with_wrapped_tooltip(response, &[&data_text]);
                            }
                        }
                    });

                    ui.add_space(0.0);

                    const BLOCK_HEIGHT: f32 = 222.0;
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

                        section_inline(&mut columns[1], "Process binding", BLOCK_HEIGHT, |ui| {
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

                            let error_height = if binding_error.is_some() { 15.0 } else { 0.0 };
                            let buttons_height =
                                3.0 * 22.0 + 2.0 * ui.spacing().item_spacing.y + error_height;
                            let remaining = (ui.available_height() - buttons_height - 4.0).max(0.0);
                            ui.add_space(remaining);
                            if let Some(error) = binding_error.as_deref() {
                                ui.label(
                                    RichText::new(shorten_text(error, 34))
                                        .size(10.5)
                                        .color(ui.visuals().error_fg_color),
                                );
                            }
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
                        });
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

                                        if response.double_clicked() {
                                            profile.monitor = monitor_index;
                                            selected_monitor = monitor_index;
                                        } else if response.clicked() {
                                            selected_monitor = monitor_index;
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

        self.monitor_selection = selected_monitor;
        let process_changed = original_process != profile.process;
        let profile_id = profile.id;
        self.profiles[index] = profile;
        if process_changed {
            if self
                .process_binding_error
                .as_ref()
                .is_some_and(|(id, _)| *id == profile_id)
            {
                self.process_binding_error = None;
            }
            self.refresh_process_state();
        }
        if choose_process_clicked {
            self.start_choose_process_for(index, &ctx);
        }
        if browse_exe_clicked {
            self.start_browse_exe_for(index, &ctx);
        }
        if choose_image_clicked {
            self.start_choose_image_for(index, &ctx);
        }
        if let Some((_, next_frame)) = animated
            && ctx.input(|input| input.viewport().focused != Some(false))
        {
            // Wake up exactly at the next GIF frame boundary. While the window
            // is unfocused the animation shows its current frame without
            // scheduling repaints; focus gain repaints immediately.
            ctx.request_repaint_after(next_frame);
        }
    }

    fn hotkeys_tab(&mut self, ui: &mut egui::Ui) {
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

    fn general_tab(&mut self, ui: &mut egui::Ui) {
        let mut refresh_process = false;
        let bounds = ui.available_rect_before_wrap();
        egui::ScrollArea::vertical()
            .id_salt("general_scroll")
            .auto_shrink([false, false])
            .scroll_bar_rect(inset_scroll_bar_rect(bounds))
            .show(ui, |ui| {
                scroll_sides(ui, |ui| {
                    ui.add_space(6.0);
                    section(ui, "Appearance", |ui| {
                        let label = if self.dark {
                            "Theme: Dark"
                        } else {
                            "Theme: Light"
                        };
                        if ui
                            .add_sized([ui.available_width(), 24.0], egui::Button::new(label))
                            .clicked()
                        {
                            self.dark = !self.dark;
                            self.apply_theme(ui.ctx());
                        }
                    });

                    ui.add_space(0.0);

                    section(ui, "Previews", |ui| {
                        ui.checkbox(&mut self.previews_enabled, "Show image previews");
                        if !self.previews_enabled {
                            // Release cached preview textures and animated GIF frames
                            // immediately instead of waiting for the next logic pass.
                            self.previews.clear();
                        }
                        ui.add_enabled_ui(self.previews_enabled, |ui| {
                            ui.checkbox(
                                &mut self.animate_gif_previews,
                                "Animate GIF previews in Profile Settings",
                            );
                        });
                    });

                    ui.add_space(0.0);

                    section(ui, "Profile switching", |ui| {
                        if ui
                            .checkbox(
                                &mut self.auto_switch_profiles,
                                "Switch profiles by focused process",
                            )
                            .changed()
                        {
                            refresh_process = true;
                        }

                        ui.add_enabled_ui(self.auto_switch_profiles, |ui| {
                            let label_font = FontId::proportional(13.0);
                            let label_color = ui.visuals().text_color();
                            let text_width = |text: &str| {
                                ui.painter()
                                    .layout_no_wrap(
                                        text.to_owned(),
                                        label_font.clone(),
                                        label_color,
                                    )
                                    .size()
                                    .x
                            };
                            // Both rows start with their labels at the left edge. The
                            // profile combo is wider by the difference in label widths
                            // so both combos end on the same vertical line.
                            let fallback_label_width = text_width("If no profile matches:").round();
                            let profile_label_width = text_width("Profile").round();
                            let profile_combo_width =
                                COMBO_WIDTH + (fallback_label_width - profile_label_width).max(0.0);

                            ui.horizontal(|ui| {
                                ui.label("If no profile matches:");
                                if let Some(mode) = thin_combo(
                                    ui,
                                    "fallback_mode",
                                    COMBO_WIDTH,
                                    self.fallback_mode,
                                    self.fallback_mode.label(),
                                    || {
                                        FallbackMode::ALL
                                            .into_iter()
                                            .map(|mode| (mode, mode.label().to_owned()))
                                            .collect()
                                    },
                                ) {
                                    self.fallback_mode = mode;
                                    refresh_process = true;
                                }
                            });

                            ui.add_enabled_ui(
                                self.fallback_mode == FallbackMode::ShowProfile
                                    && !self.profiles.is_empty(),
                                |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label("Profile");
                                        let selected_index = self
                                            .fallback_profile
                                            .filter(|index| *index < self.profiles.len());
                                        let selected_text = selected_index
                                            .map(|index| self.profiles[index].name.clone())
                                            .unwrap_or_else(|| "No profiles".to_owned());
                                        if let Some(choice) = thin_combo(
                                            ui,
                                            "fallback_profile",
                                            profile_combo_width,
                                            selected_index,
                                            &selected_text,
                                            || {
                                                self.profiles
                                                    .iter()
                                                    .enumerate()
                                                    .map(|(index, profile)| {
                                                        (Some(index), profile.name.clone())
                                                    })
                                                    .collect()
                                            },
                                        ) {
                                            self.fallback_profile = choice;
                                            refresh_process = true;
                                        }
                                    });
                                },
                            );
                        });
                    });
                });
            });
        if refresh_process {
            self.refresh_process_state();
        }
    }
}

impl Drop for OverlayApp {
    fn drop(&mut self) {
        self.save_config();
    }
}

fn shared_style(style: &mut egui::Style) {
    style.spacing.item_spacing = vec2(6.0, 4.0);
    style.spacing.button_padding = vec2(8.0, 4.0);
    style.spacing.interact_size.y = 22.0;
    style.animation_time = 0.12;
    // Only text edit fields should be selectable.
    style.interaction.selectable_labels = false;
    style.interaction.multi_widget_text_select = false;
    style.spacing.scroll = compact_scroll_style();
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(12.0));
}

/// Narrow, non-expanding scroll bars. The width stays the same on hover,
/// and the reserved gutter is handled by the scroll content itself.
fn compact_scroll_style() -> ScrollStyle {
    let mut scroll = ScrollStyle::floating();
    scroll.bar_width = SCROLL_BAR_WIDTH;
    scroll.floating_width = SCROLL_BAR_WIDTH;
    scroll.floating_allocated_width = 0.0;
    scroll.foreground_color = false;
    scroll.dormant_background_opacity = 1.0;
    scroll.active_background_opacity = 1.0;
    scroll.interact_background_opacity = 1.0;
    scroll.dormant_handle_opacity = 1.0;
    scroll.active_handle_opacity = 1.0;
    scroll.interact_handle_opacity = 1.0;
    scroll.content_margin = Margin::ZERO;
    scroll.fade.strength = 0.0;
    scroll
}

fn full_width_separator(ui: &mut egui::Ui) {
    let y = ui.cursor().top();
    let color = if ui.visuals().dark_mode {
        Color32::from_gray(78)
    } else {
        Color32::from_gray(180)
    };
    ui.painter().hline(
        ui.ctx().content_rect().x_range(),
        y,
        Stroke::new(1.0, color),
    );
}

/// Area in which a tab's scroll bar is drawn: inset 6 px from the top and
/// bottom edges of the tab content, so the bar ends level with the tab strip
/// instead of touching the panel edges.
fn inset_scroll_bar_rect(bounds: Rect) -> Rect {
    let top = bounds.top() + SCROLL_BAR_EDGE_INSET;
    let bottom = (bounds.bottom() - SCROLL_BAR_EDGE_INSET).max(top);
    Rect::from_x_y_ranges(bounds.x_range(), top..=bottom)
}

/// Symmetric empty margins for scrollable pages. The scroll bar lives in
/// the right margin, so content is inset by the same amount on both sides
/// and nothing shifts when the bar appears or disappears.
fn scroll_sides(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .inner_margin(Margin::symmetric(SCROLL_GUTTER, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn section(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) -> Rect {
    section_sized(ui, title, 0.0, add_contents)
}

fn section_sized(
    ui: &mut egui::Ui,
    title: &str,
    content_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Rect {
    let response = egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(4)
        .inner_margin(Margin::symmetric(7, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if content_height > 0.0 {
                ui.set_height(content_height);
            }
            ui.label(RichText::new(title).size(12.0).color(GRAY).strong());
            ui.add_space(3.0);
            add_contents(ui);
        });
    ui.add_space(2.0);
    response.response.rect
}

/// Section without automatic trailing space, for side-by-side blocks where
/// the gap to the next section is controlled explicitly in pixels.
fn section_inline(
    ui: &mut egui::Ui,
    title: &str,
    content_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> Rect {
    let response = egui::Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .stroke(Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(4)
        .inner_margin(Margin::symmetric(7, 6))
        .show(ui, |ui| {
            // The parent row has zero vertical item spacing; restore the
            // normal internal spacing for the section contents.
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.set_width(ui.available_width());
            ui.set_height(content_height);
            ui.label(RichText::new(title).size(12.0).color(GRAY).strong());
            ui.add_space(3.0);
            add_contents(ui);
        });
    response.response.rect
}

#[allow(clippy::too_many_arguments)]
fn image_preview(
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

fn paint_texture_fit(painter: &egui::Painter, bounds: Rect, texture: &egui::TextureHandle) {
    let size = texture.resolution();
    let (width, height) = geometry::fit_size(
        size[0] as u32,
        size[1] as u32,
        (bounds.width(), bounds.height()),
    );
    if width <= 0.0 || height <= 0.0 {
        return;
    }

    let rect = Rect::from_center_size(bounds.center(), vec2(width, height));
    painter.image(
        texture.id(),
        rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

fn image_display_name(image: Option<&str>) -> String {
    image
        .and_then(|value| Path::new(value).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "No image".to_owned())
}

/// Everything needed to paint one profile row or its floating drag copy.
struct RowData {
    id: u64,
    name: String,
    subtitle: String,
    preview: Option<PreviewEntry>,
    preview_pending: bool,
    preview_error: bool,
    has_image: bool,
    previews_enabled: bool,
    selected: bool,
    active: bool,
}

#[derive(Clone, Copy)]
struct RowLook {
    selected: bool,
    hovered: bool,
    lifted: bool,
}

/// Paints a profile row card. Shared by the list rows and the floating copy
/// that follows the pointer during drag-and-drop. Returns whether the name and
/// the subtitle were truncated.
fn icon_textures_for(
    ctx: &egui::Context,
    choices: &[ProcessChoice],
) -> HashMap<String, egui::TextureHandle> {
    let mut textures = HashMap::new();
    for choice in choices {
        let Some(icon) = choice.icon.as_ref() else {
            continue;
        };
        let expected = (icon.width as usize)
            .saturating_mul(icon.height as usize)
            .saturating_mul(4);
        if icon.width == 0 || icon.height == 0 || icon.pixels.len() != expected {
            continue;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.pixels,
        );
        let texture = ctx.load_texture(
            format!("process-icon:{}", choice.exe),
            image,
            egui::TextureOptions::LINEAR,
        );
        textures.insert(choice.exe.clone(), texture);
    }
    textures
}

/// One row of the running-process picker: icon, window title above, exe name
/// below. Rows whose process is already bound to another profile are shown
/// disabled with the owner name instead of being selectable.
fn process_picker_row(
    ui: &mut egui::Ui,
    choice: &ProcessChoice,
    icon: Option<&egui::TextureHandle>,
    used_by: Option<&str>,
) -> bool {
    let enabled = used_by.is_none();
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), ROW_HEIGHT),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    let visuals = ui.visuals().clone();
    let painter = ui.painter();
    if enabled && response.hovered() {
        painter.rect_filled(rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
    }

    let icon_rect = Rect::from_min_size(
        pos2(rect.left() + 8.0, rect.center().y - 14.0),
        vec2(28.0, 28.0),
    );
    if let Some(texture) = icon {
        paint_texture_fit(painter, icon_rect, texture);
    } else {
        painter.rect_filled(icon_rect, 4.0, visuals.extreme_bg_color);
        painter.rect_stroke(
            icon_rect,
            4.0,
            Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
            StrokeKind::Inside,
        );
        let letter = choice
            .exe
            .chars()
            .next()
            .map(|ch| ch.to_ascii_uppercase())
            .unwrap_or('?');
        painter.text(
            icon_rect.center(),
            egui::Align2::CENTER_CENTER,
            letter.to_string(),
            FontId::proportional(13.0),
            GRAY,
        );
    }

    let text_left = rect.left() + 46.0;
    let text_right = rect.right() - 8.0;
    let max_width = (text_right - text_left).max(1.0);
    let title_color = if enabled { visuals.text_color() } else { GRAY };
    let title_font = FontId::proportional(12.5);
    let (title, title_truncated) = ellipsize(
        painter,
        &choice.title,
        title_font.clone(),
        title_color,
        max_width,
    );
    painter.text(
        pos2(text_left, rect.top() + 7.0),
        egui::Align2::LEFT_TOP,
        title,
        title_font,
        title_color,
    );
    let subtitle_full = match used_by {
        Some(owner) => format!("{} · used by {}", choice.exe, owner),
        None => choice.exe.clone(),
    };
    let subtitle_font = FontId::proportional(10.5);
    let subtitle_color = if used_by.is_some() {
        visuals.error_fg_color
    } else {
        GRAY
    };
    let (subtitle, subtitle_truncated) = ellipsize(
        painter,
        &subtitle_full,
        subtitle_font.clone(),
        subtitle_color,
        max_width,
    );
    painter.text(
        pos2(text_left, rect.top() + 25.0),
        egui::Align2::LEFT_TOP,
        subtitle,
        subtitle_font,
        subtitle_color,
    );

    if (title_truncated || subtitle_truncated) && profile_tooltips_ready(ui, &response) {
        if title_truncated {
            show_row_tooltip(ui, &response, rect, &choice.title, true);
        }
        if subtitle_truncated {
            show_row_tooltip(ui, &response, rect, &subtitle_full, false);
        }
    }
    enabled && response.clicked()
}

fn paint_profile_row(
    painter: &egui::Painter,
    rect: Rect,
    visuals: &egui::Visuals,
    data: &RowData,
    look: RowLook,
) -> (bool, bool) {
    let background = if look.lifted {
        // Same base as the list background, so the opaque floating copy looks
        // exactly like a selected row lifted above the list.
        visuals.panel_fill
    } else if look.selected {
        visuals.selection.bg_fill.linear_multiply(0.24)
    } else if look.hovered {
        visuals.widgets.hovered.weak_bg_fill
    } else {
        Color32::TRANSPARENT
    };
    if look.lifted {
        let shadow = egui::epaint::Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: Color32::from_black_alpha(70),
        };
        painter.add(shadow.as_shape(rect, 3.5));
    }
    if background != Color32::TRANSPARENT {
        painter.rect_filled(rect, 3.0, background);
    }
    if look.lifted {
        // The floating card reads as the selected row: opaque base plus the
        // selection tint and the selection stroke. It keeps the full row size
        // so there is no shrink jump when the drag starts.
        painter.rect_filled(rect, 3.0, visuals.selection.bg_fill.linear_multiply(0.24));
    }

    if data.active {
        painter.rect_filled(
            Rect::from_min_size(
                pos2(rect.left() + 2.0, rect.top() + 6.0),
                vec2(3.0, rect.height() - 12.0),
            ),
            1.5,
            GREEN,
        );
    }

    let thumb = Rect::from_min_size(
        pos2(rect.left() + 10.0, rect.center().y - 18.0),
        vec2(40.0, 36.0),
    );
    if let Some(preview) = &data.preview {
        paint_texture_fit(painter, thumb, preview.texture());
    } else {
        painter.rect_filled(thumb, 4.0, visuals.extreme_bg_color);
        painter.rect_stroke(
            thumb,
            4.0,
            Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
            StrokeKind::Inside,
        );
        if data.preview_error {
            paint_thumb_status(painter, thumb, ["Image", "error"], visuals.error_fg_color);
        } else if data.preview_pending {
            painter.text(
                thumb.center(),
                egui::Align2::CENTER_CENTER,
                "…",
                FontId::proportional(11.0),
                GRAY,
            );
        } else if data.has_image && !data.previews_enabled {
            paint_thumb_status(painter, thumb, ["Preview", "off"], GRAY);
        } else if data.has_image {
            painter.text(
                thumb.center(),
                egui::Align2::CENTER_CENTER,
                "IMG",
                FontId::proportional(9.0),
                GRAY,
            );
        } else {
            paint_thumb_status(painter, thumb, ["No", "image"], GRAY);
        }
    }

    let text_left = rect.left() + 60.0;
    let text_right = if data.active {
        rect.right() - 62.0
    } else {
        rect.right() - 10.0
    };
    let text_width = (text_right - text_left).max(0.0);
    let name_font = FontId::proportional(14.0);
    let subtitle_font = FontId::proportional(11.5);
    let (name_text, name_truncated) = ellipsize(
        painter,
        &data.name,
        name_font.clone(),
        visuals.text_color(),
        text_width,
    );
    let (subtitle_text, subtitle_truncated) = ellipsize(
        painter,
        &data.subtitle,
        subtitle_font.clone(),
        GRAY,
        text_width,
    );

    painter.text(
        pos2(text_left, rect.top() + 4.0),
        egui::Align2::LEFT_TOP,
        &name_text,
        name_font,
        visuals.text_color(),
    );
    painter.text(
        pos2(text_left, rect.top() + 22.0),
        egui::Align2::LEFT_TOP,
        &subtitle_text,
        subtitle_font,
        GRAY,
    );

    if data.active {
        painter.text(
            pos2(rect.right() - 14.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            "overlay",
            FontId::proportional(10.5),
            GREEN,
        );
        painter.circle_filled(pos2(rect.right() - 7.0, rect.center().y), 3.0, GREEN);
    }

    // The floating copy keeps the exact selected-row frame, only lifted by
    // the shadow, so grabbing a row does not change its size or border.
    if look.lifted || look.selected {
        painter.rect_stroke(
            rect.shrink(0.5),
            3.0,
            Stroke::new(1.6, visuals.selection.stroke.color),
            StrokeKind::Inside,
        );
    }

    (name_truncated, subtitle_truncated)
}

/// Two-line caption for the 40×36 thumbnail placeholder ("No" / "image",
/// "Image" / "error"), large enough to stay readable at that size.
fn paint_thumb_status(painter: &egui::Painter, thumb: Rect, lines: [&str; 2], color: Color32) {
    const FONT_SIZE: f32 = 9.0;
    const LINE_OFFSET: f32 = 5.5;
    let font = FontId::proportional(FONT_SIZE);
    let center = thumb.center();
    painter.text(
        pos2(center.x, center.y - LINE_OFFSET),
        egui::Align2::CENTER_CENTER,
        lines[0],
        font.clone(),
        color,
    );
    painter.text(
        pos2(center.x, center.y + LINE_OFFSET),
        egui::Align2::CENTER_CENTER,
        lines[1],
        font,
        color,
    );
}

/// Empty drop frame shown in the gap slot while a profile is dragged.
/// A thin gray outline marks the slot the profile will take on release.
fn paint_profile_placeholder(painter: &egui::Painter, rect: Rect, visuals: &egui::Visuals) {
    painter.rect_filled(rect, 3.0, visuals.faint_bg_color);
    painter.rect_stroke(
        rect.shrink(0.5),
        3.5,
        Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
        StrokeKind::Inside,
    );
}

/// Slot index the dragged profile would occupy if dropped at `pointer_y`.
/// Slots form a fixed grid starting at `content_top` with `step` between row
/// tops, so the gap never oscillates while neighbours shift around it.
fn drop_gap(pointer_y: f32, content_top: f32, count: usize, step: f32) -> Option<usize> {
    if count == 0 || !pointer_y.is_finite() || !content_top.is_finite() || step <= 0.0 {
        return (count > 0).then_some(0);
    }
    let raw = ((pointer_y - content_top - ROW_HEIGHT * 0.5) / step).round();
    Some(raw.clamp(0.0, (count - 1) as f32) as usize)
}

/// Source index of the profile shown in every preview slot; `None` marks the
/// empty gap slot that shows the drop frame instead.
fn preview_slots(len: usize, from: usize, gap: usize) -> Vec<Option<usize>> {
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
fn apply_saved_hotkey(hotkey: &mut Hotkey, saved: Option<(&str, bool)>) {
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
fn remap_reordered_index(index: usize, from: usize, insert_at: usize) -> usize {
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
fn sanitize_scale(value: f32) -> f32 {
    config::normalize_scale(value)
}

/// Config files are hand-editable, so the UI must not trust the name length.
/// Keep the stored name bounded as well; display code can still ellipsize it.
fn sanitize_profile_name(raw: &str, index: usize) -> String {
    let name = raw.trim();
    if name.is_empty() {
        format!("Profile {}", index + 1)
    } else {
        name.chars().take(MAX_PROFILE_NAME_CHARS).collect()
    }
}

/// Character-based shortening for contexts where text is not measured by
/// pixels (tooltips, combo box selected text, popup items).
fn shorten_text(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

/// Pixel-accurate ellipsis for the custom-painted profile and monitor rows.
fn ellipsize(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> (String, bool) {
    let full = painter.layout_no_wrap(text.to_owned(), font.clone(), color);
    if full.size().x <= max_width {
        return (text.to_owned(), false);
    }

    let ellipsis = "…";
    let ellipsis_width = painter
        .layout_no_wrap(ellipsis.to_owned(), font.clone(), color)
        .size()
        .x;
    if max_width <= ellipsis_width {
        return (ellipsis.to_owned(), true);
    }

    let chars: Vec<char> = text.chars().collect();
    let mut low = 0;
    let mut high = chars.len();
    while low < high {
        let middle = (low + high).div_ceil(2);
        let mut candidate: String = chars[..middle].iter().collect();
        candidate.push('…');
        let width = painter
            .layout_no_wrap(candidate, font.clone(), color)
            .size()
            .x;
        if width <= max_width {
            low = middle;
        } else {
            high = middle - 1;
        }
    }

    let mut result: String = chars[..low].iter().collect();
    result.push('…');
    (result, true)
}

/// Tooltip that cannot grow beyond the readable width used across the app,
/// even for config-supplied names or long file names without spaces.
fn with_wrapped_tooltip(response: egui::Response, lines: &[&str]) -> egui::Response {
    if lines.is_empty() {
        return response;
    }
    response.on_hover_ui(|ui| {
        ui.set_max_width(TOOLTIP_WIDTH);
        for line in lines {
            ui.label(*line);
        }
    })
}

/// Profile-row tooltip anchored to the row instead of following the pointer.
/// The name sits above the row and the image name below it, so both stay
/// visible while the cursor is anywhere over the profile and never overlap.
fn show_row_tooltip(
    ui: &egui::Ui,
    response: &egui::Response,
    row_rect: Rect,
    text: &str,
    above: bool,
) {
    let mut tooltip = egui::Tooltip::always_open(
        ui.ctx().clone(),
        response.layer_id,
        response.id.with(if above {
            "tooltip_above"
        } else {
            "tooltip_below"
        }),
        row_rect,
    )
    .gap(6.0)
    .width(TOOLTIP_WIDTH);
    tooltip.popup = tooltip.popup.align(if above {
        egui::RectAlign::TOP_START
    } else {
        egui::RectAlign::BOTTOM_START
    });
    tooltip.show(|ui| {
        ui.set_max_width(TOOLTIP_WIDTH);
        ui.label(text);
    });
}

/// Same hover delay/stillness rules as egui's normal tooltips, but keeps the
/// two row tooltips independent so both can be shown together.
fn profile_tooltips_ready(ui: &egui::Ui, response: &egui::Response) -> bool {
    let armed_id = response.id.with("profile_tooltip_armed");
    if !response.hovered() || egui::DragAndDrop::has_any_payload(ui.ctx()) {
        ui.ctx().data_mut(|data| data.remove::<bool>(armed_id));
        return false;
    }

    let interaction = ui.style().interaction.clone();
    let (still, scrolling, since_scroll, since_move, since_click) = ui.input(|input| {
        (
            input.pointer.is_still(),
            input.is_scrolling(),
            input.time_since_last_scroll(),
            input.pointer.time_since_last_movement(),
            input.pointer.time_since_last_click(),
        )
    });

    // A click or right-click should hide the tooltip instead of pinning it.
    if since_click < since_move + 0.1 {
        ui.ctx().data_mut(|data| data.remove::<bool>(armed_id));
        return false;
    }

    if ui
        .ctx()
        .data(|data| data.get_temp::<bool>(armed_id).unwrap_or(false))
    {
        return true;
    }

    let delay = interaction.tooltip_delay;
    if interaction.show_tooltips_only_when_still && (!still || scrolling) {
        ui.ctx().request_repaint();
        return false;
    }

    let elapsed = since_scroll.min(since_move);
    if elapsed < delay {
        ui.ctx().request_repaint_after_secs(delay - elapsed);
        return false;
    }

    ui.ctx().data_mut(|data| data.insert_temp(armed_id, true));
    true
}

fn resolve_image_path(config_path: Option<&Path>, image: &str) -> PathBuf {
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

fn step_button(ui: &mut egui::Ui, label: &str, hover: &str) -> bool {
    ui.add_sized(
        [22.0, 22.0],
        egui::Button::new(RichText::new(label).size(13.0)),
    )
    .on_hover_text(hover)
    .clicked()
}

/// Min / default / max labels under a slider. No fake tick marks.
fn slider_endpoints(ui: &mut egui::Ui, min: &str, default: &str, max: &str) {
    let text = |value: &str| RichText::new(value).size(10.5).color(GRAY);
    ui.columns(3, |columns| {
        columns[0].label(text(min));
        columns[1].with_layout(Layout::top_down(Align::Center), |ui| {
            ui.label(text(default));
        });
        columns[2].with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(text(max));
        });
    });
}

/// One axis of the placement control: the axis label sits above a full-width
/// slider, followed by min/default/max labels and precise step controls.
fn axis_control(ui: &mut egui::Ui, label: &str, value: &mut i32, min: i32, max: i32) {
    ui.label(RichText::new(label).size(11.5).color(GRAY).strong());
    ui.spacing_mut().slider_width = ui.available_width();
    // The slider moves in 10 px steps, but the precise value from +/- or the
    // text field must survive. Never let the slider round `value` on its own:
    // give it a quantized local copy and write back only real user changes.
    let mut slider_value = (((*value as f32) / 10.0).round() as i32 * 10).clamp(min, max);
    let slider_response = ui.add(
        egui::Slider::new(&mut slider_value, min..=max)
            .show_value(false)
            .step_by(10.0),
    );
    if slider_response.changed() {
        *value = slider_value;
    }
    let min_label = min.to_string();
    let max_label = max.to_string();
    slider_endpoints(ui, &min_label, "0", &max_label);
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        stepper_i32(ui, value, min, max);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_sized([52.0, 22.0], egui::Button::new("Reset"))
                .clicked()
            {
                *value = 0;
            }
        });
    });
}

/// Numeric field with explicit step buttons. `DragValue` keeps text editing,
/// but its drag-to-change behavior is disabled with zero speed. The cursor is
/// forced to a text cursor so the field does not look like a resize handle.
fn stepper_i32(ui: &mut egui::Ui, value: &mut i32, min: i32, max: i32) {
    if step_button(ui, "−", "Decrease") {
        *value = (*value - 1).clamp(min, max);
    }
    ui.add_sized(
        [64.0, 22.0],
        egui::DragValue::new(value)
            .range(min..=max)
            .speed(0.0)
            .suffix(" px"),
    )
    .on_hover_cursor(egui::CursorIcon::Text);
    if step_button(ui, "+", "Increase") {
        *value = (*value + 1).clamp(min, max);
    }
}

fn stepper_f32(ui: &mut egui::Ui, value: &mut f32, min: f32, max: f32, step: f32) {
    if step_button(ui, "−", "Decrease") {
        *value = ((*value - step).max(min) * 100.0).round() / 100.0;
    }
    ui.add_sized(
        [64.0, 22.0],
        egui::DragValue::new(value)
            .range(min..=max)
            .speed(0.0)
            .fixed_decimals(2)
            .suffix("×"),
    )
    .on_hover_cursor(egui::CursorIcon::Text);
    if step_button(ui, "+", "Increase") {
        *value = ((*value + step).min(max) * 100.0).round() / 100.0;
    }
}

/// Thin-bordered drop-down used by every combo box in the app.
///
/// The closed button shows `selected_text`; when the popup is open,
/// `build_items` is called once to produce the rows, so closed combo boxes do
/// not allocate item lists every frame. The popup uses a flat 1 px frame,
/// keeps at most [`COMBO_VISIBLE_ROWS`] rows visible and scrolls exactly one
/// row per wheel notch. The thin scrollbar lives in a right-side gutter that
/// is reserved only while the list actually scrolls. Returns the newly chosen
/// value when the user clicks an item.
fn thin_combo<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: &str,
    width: f32,
    selected: T,
    selected_text: &str,
    build_items: impl FnOnce() -> Vec<(T, String)>,
) -> Option<T> {
    let ctx = ui.ctx().clone();
    let enabled = ui.is_enabled();
    let button_id = ui.make_persistent_id((id_salt, "combo_button"));
    let popup_id = button_id.with("combo_popup");

    let (rect, _) = ui.allocate_exact_size(vec2(width, COMBO_HEIGHT), Sense::hover());
    let response = ui.interact(rect, button_id, Sense::click());
    if enabled && response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let is_open = egui::Popup::is_id_open(&ctx, popup_id);

    let visuals = ui.visuals().clone();
    let widget = if !enabled {
        visuals.widgets.noninteractive
    } else if is_open {
        visuals.widgets.open
    } else if response.is_pointer_button_down_on() {
        visuals.widgets.active
    } else if response.hovered() {
        visuals.widgets.hovered
    } else {
        visuals.widgets.inactive
    };
    let border = visuals.widgets.noninteractive.bg_stroke.color;

    // Same font as regular egui buttons (Body, 13 px) and as the popup rows,
    // so the closed value matches both the tabs and the list.
    let body_font = egui::TextStyle::Body.resolve(ui.style());
    let font = body_font.clone();
    let text_color = widget.fg_stroke.color;
    let text_left = rect.left() + 7.0;
    let arrow_center = pos2(rect.right() - 11.0, rect.center().y);
    let text_width = (arrow_center.x - 7.0 - text_left).max(0.0);
    let (shown, truncated) = ellipsize(
        ui.painter(),
        selected_text,
        font.clone(),
        text_color,
        text_width,
    );

    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, widget.weak_bg_fill);
    painter.rect_stroke(
        rect.shrink(0.5),
        3.0,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    painter.text(
        pos2(text_left, rect.center().y),
        egui::Align2::LEFT_CENTER,
        &shown,
        font,
        text_color,
    );
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(arrow_center.x - 3.5, arrow_center.y - 2.0),
            pos2(arrow_center.x + 3.5, arrow_center.y - 2.0),
            pos2(arrow_center.x, arrow_center.y + 2.0),
        ],
        text_color,
        Stroke::NONE,
    ));
    let response = if truncated {
        with_wrapped_tooltip(response, &[selected_text])
    } else {
        response
    };

    // The "already scrolled to the selected row" marker lives only while the
    // popup is open.
    let seen_id = popup_id.with("rows_seen");
    if !is_open || !enabled {
        ctx.data_mut(|data| data.remove::<bool>(seen_id));
    }

    let frame = egui::Frame::NONE
        .fill(visuals.panel_fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(3)
        .inner_margin(Margin::same(2));

    let mut chosen = None;
    egui::Popup::menu(&response)
        .id(popup_id)
        .width(rect.width())
        .gap(2.0)
        .frame(frame)
        .show(|ui| {
            ui.set_min_width(ui.available_width());
            let items = build_items();

            let step = COMBO_ROW_HEIGHT + COMBO_ROW_SPACING;
            let list_height = COMBO_VISIBLE_ROWS as f32 * COMBO_ROW_HEIGHT
                + (COMBO_VISIBLE_ROWS - 1) as f32 * COMBO_ROW_SPACING;
            let wheel_multiplier = step / 40.0;
            let content_height = items.len() as f32 * step - COMBO_ROW_SPACING;
            let max_scroll = (content_height - list_height).max(0.0);
            let selected_index = items
                .iter()
                .position(|(value, _)| *value == selected)
                .unwrap_or(0);
            let initial_offset = (selected_index as f32 * step
                - (list_height - COMBO_ROW_HEIGHT) * 0.5)
                .clamp(0.0, max_scroll);

            // Reserve the scrollbar gutter only when the list actually
            // scrolls; otherwise rows fill the whole popup width.
            let scroll_gutter = if items.len() > COMBO_VISIBLE_ROWS {
                SCROLL_BAR_WIDTH + 3.0
            } else {
                0.0
            };

            let first_frame = !ctx.data(|data| data.get_temp::<bool>(seen_id).unwrap_or(false));
            if first_frame {
                ctx.data_mut(|data| data.insert_temp(seen_id, true));
            }

            let mut scroll = egui::ScrollArea::vertical()
                .max_height(list_height)
                .auto_shrink([false, true])
                .wheel_scroll_multiplier(vec2(1.0, wheel_multiplier));
            if first_frame {
                scroll = scroll.vertical_scroll_offset(initial_offset);
            }
            scroll.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = COMBO_ROW_SPACING;
                let row_width = (ui.available_width() - scroll_gutter).max(0.0);
                for (value, label) in &items {
                    let is_selected = *value == selected;
                    let (row_rect, row_response) =
                        ui.allocate_exact_size(vec2(row_width, COMBO_ROW_HEIGHT), Sense::click());
                    let row_visuals = ui.visuals().clone();
                    // Selected rows use the same accent fill and light text as
                    // the rest of egui's selectable items; hovered rows get the
                    // hover fill without changing the text color.
                    let (background, text_color) = if is_selected {
                        (
                            row_visuals.selection.bg_fill,
                            row_visuals.selection.stroke.color,
                        )
                    } else if row_response.hovered() {
                        (
                            row_visuals.widgets.hovered.weak_bg_fill,
                            row_visuals.widgets.inactive.fg_stroke.color,
                        )
                    } else {
                        (
                            Color32::TRANSPARENT,
                            row_visuals.widgets.inactive.fg_stroke.color,
                        )
                    };
                    if background != Color32::TRANSPARENT {
                        ui.painter().rect_filled(row_rect, 2.5, background);
                    }
                    let font = body_font.clone();
                    let text_left = row_rect.left() + 5.0;
                    let (text, truncated) = ellipsize(
                        ui.painter(),
                        label,
                        font.clone(),
                        text_color,
                        (row_rect.right() - 5.0 - text_left).max(0.0),
                    );
                    ui.painter().text(
                        pos2(text_left, row_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &text,
                        font,
                        text_color,
                    );
                    let row_response = row_response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if row_response.clicked() {
                        chosen = Some(*value);
                        ui.close();
                    }
                    if truncated {
                        with_wrapped_tooltip(row_response, &[label]);
                    }
                }
            });
        });

    chosen
}

/// Fixed action ID for a built-in global hotkey row.
fn global_hotkey_action_id(id: &str) -> Option<i32> {
    match id {
        "toggle_overlay" => Some(HOTKEY_ACTION_TOGGLE_OVERLAY),
        "toggle_settings_window" => Some(HOTKEY_ACTION_TOGGLE_SETTINGS),
        "next_profile" => Some(HOTKEY_ACTION_NEXT_PROFILE),
        "quit" => Some(HOTKEY_ACTION_QUIT),
        _ => None,
    }
}

/// Next profile for the "Next profile" hotkey (cyclic, wraps around).
fn next_profile_index(active: Option<usize>, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match active {
        Some(index) if index + 1 < len => index + 1,
        _ => 0,
    })
}

fn is_modifier_key(key: egui::Key) -> bool {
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

fn key_code_from_egui(key: egui::Key) -> Option<hotkeys::KeyCode> {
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
fn captured_shortcut(key: egui::Key, modifiers: egui::Modifiers) -> Result<String, &'static str> {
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
fn take_capture_input(input: &mut egui::InputState, capture_rect: Option<Rect>) -> CaptureInput {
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
fn hotkey_row_error(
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
fn hotkey_section_header_height(first: bool) -> f32 {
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
fn snapped_hotkey_header_height(offset: f32) -> f32 {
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
fn hotkey_section(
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

fn hotkey_message_row(ui: &mut egui::Ui, text: &str) {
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
fn hotkey_note_row(ui: &mut egui::Ui, note: &str) {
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

fn hotkey_row(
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let wheel_rows =
            (HOTKEY_WHEEL_ROWS * HOTKEY_ROW_HEIGHT / notch) * notch / HOTKEY_ROW_HEIGHT;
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
    fn reorder_remaps_surviving_indices() {
        // [A, B, C] -> drag A (0) after C (insert at 2) -> [B, C, A].
        assert_eq!(remap_reordered_index(0, 0, 2), 2);
        assert_eq!(remap_reordered_index(1, 0, 2), 0);
        assert_eq!(remap_reordered_index(2, 0, 2), 1);

        // [A, B, C] -> drag C (2) before A (insert at 0) -> [C, A, B].
        assert_eq!(remap_reordered_index(0, 2, 0), 1);
        assert_eq!(remap_reordered_index(1, 2, 0), 2);
        assert_eq!(remap_reordered_index(2, 2, 0), 0);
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
            Err("Add Ctrl, Alt or Shift")
        );
        assert_eq!(
            captured_shortcut(egui::Key::Num1, egui::Modifiers::default()),
            Err("Add Ctrl, Alt or Shift")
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
            (CaptureInput::Invalid("Add Ctrl, Alt or Shift"), 0)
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
            (CaptureInput::Invalid("Add Ctrl, Alt or Shift"), 0)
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
            config.profiles.active = Some(1);
            config.profiles.profiles.push(ProfileConfig {
                id: 1,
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
            let platform: PlatformHandle = std::sync::Arc::new(
                cdo_platform::FakePlatform::with_foreground_process(foreground),
            );
            let ctx = egui::Context::default();
            let cc = eframe::CreationContext::_new_kittest(ctx);
            let app = OverlayApp::new_with_config(
                &cc,
                "test".to_owned(),
                FrameCap::new(None),
                platform,
                config,
                config_path.clone(),
                None,
            );
            (app, config_path)
        };

        let (app, path) = make_app("other.exe");
        assert!(
            app.hide_overlay,
            "non-matching foreground must hide overlay at startup"
        );
        assert_eq!(app.active_profile, Some(0));
        drop(app);
        let _ = std::fs::remove_file(path);

        let (app, path) = make_app("game.exe");
        assert!(
            !app.hide_overlay,
            "matching foreground must keep overlay visible"
        );
        assert_eq!(app.active_profile, Some(0));
        drop(app);
        let _ = std::fs::remove_file(path);
    }
}
