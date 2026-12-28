//! Application event loop and platform service orchestration.
//!
//! All OS services, window visibility, config persistence triggers and event
//! polling live here. The portable settings state and egui views stay in
//! `cdo-ui`; the UI communicates interaction requests (dialogs, refresh,
//! reveal) through explicit request accessors.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cdo_core::config::{self, AppConfig};
use cdo_core::frame_cap::FrameCap;
use cdo_core::ids::ProfileId;
use cdo_core::media;
use cdo_core::profile_switch;
use cdo_platform::{
    HotkeyBinding, HotkeyEvent, HotkeyService, InstanceEvent, InstanceListener, MonitorWatcher,
    NativeWindowHandle, OverlayRequest, OverlayService, PlatformHandle, ProcessChoice,
    ProcessEvent, ProcessWatcher, ShutdownEvent, ShutdownService, TrayEvent, TrayService,
    WindowWatcher,
};
use cdo_ui::SettingsUi;
use eframe::egui;
use raw_window_handle::HasWindowHandle;

const MONITOR_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

enum ImageDialogOutcome {
    Chosen(PathBuf),
    Rejected { path: PathBuf, error: String },
}

struct ProcessDialog {
    profile_id: ProfileId,
    /// `true` for an explicit "Choose running process..." request that must
    /// open the picker; `false` for a background refresh of an open picker.
    opens_picker: bool,
    rx: Receiver<Vec<ProcessChoice>>,
}

struct SaverState {
    latest: AppConfig,
    saved: Option<AppConfig>,
}

/// Serializes config writes and remembers the latest in-memory snapshot so
/// the shutdown callback can persist it synchronously from the window
/// procedure while normal exits save the same way.
struct ConfigSaver {
    path: Option<PathBuf>,
    state: Mutex<SaverState>,
}

impl ConfigSaver {
    fn new(path: Option<PathBuf>, initial: AppConfig) -> Self {
        Self {
            path,
            state: Mutex::new(SaverState {
                latest: initial,
                saved: None,
            }),
        }
    }

    fn publish(&self, config: AppConfig) {
        match self.state.lock() {
            Ok(mut state) => state.latest = config,
            Err(_) => tracing::error!("config: saver state is poisoned"),
        }
    }

    fn save(&self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        let Ok(mut state) = self.state.lock() else {
            tracing::error!("config: saver state is poisoned");
            return;
        };
        if state.saved.as_ref() == Some(&state.latest) {
            return;
        }
        match config::save(path, &state.latest) {
            Ok(()) => state.saved = Some(state.latest.clone()),
            Err(error) => {
                tracing::error!(path = %path.display(), %error, "failed to save configuration");
            }
        }
    }
}

/// Portable orchestration wrapper around the settings UI state.
pub struct App {
    ui: SettingsUi,
    platform: PlatformHandle,
    config_saver: Arc<ConfigSaver>,
    shutdown_service: Option<Box<dyn ShutdownService>>,
    monitor_watcher: Option<Box<dyn MonitorWatcher>>,
    overlay: Option<Box<dyn OverlayService>>,
    overlay_applied: Option<OverlayRequest>,
    /// A foreground change should re-raise an already visible overlay even
    /// when the active profile request itself did not change.
    overlay_raise_pending: bool,
    image_dialog: Option<(ProfileId, Receiver<Option<ImageDialogOutcome>>)>,
    exe_dialog: Option<(ProfileId, Receiver<Option<PathBuf>>)>,
    process_dialog: Option<ProcessDialog>,
    process_picker_watcher: Option<Box<dyn WindowWatcher>>,
    process_picker_watcher_failed: bool,
    process_reload_pending: bool,
    tray_service: Option<Box<dyn TrayService>>,
    process_watcher: Option<Box<dyn ProcessWatcher>>,
    instance_listener: Option<Box<dyn InstanceListener>>,
    hotkey_service: Option<Box<dyn HotkeyService>>,
    hotkey_bindings_applied: Vec<HotkeyBinding>,
    quit_requested: bool,
    settings_visible: bool,
    previews_paused: bool,
    /// True while the settings window is DWM-cloaked until a painted frame
    /// is ready, preventing the blank/white flash when showing or starting.
    window_cloaked: bool,
    /// Set after a visible UI frame was painted; the cloak is released on the
    /// next logic pass so the compositor only presents finished content.
    painted_visible: bool,
    /// Keep painting one final frame on the hide transition instead of
    /// clearing the just-hidden window to the background color.
    hide_frame_pending: bool,
    /// Physical window position to apply through egui on platforms without
    /// native SetWindowPos support.
    pending_window_position: Option<(i32, i32)>,
    last_monitor_refresh: Instant,
    frame_cap: FrameCap,
    window_handle: Option<NativeWindowHandle>,
}

impl App {
    /// Production constructor with persisted config and single-instance hook.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_config(
        cc: &eframe::CreationContext<'_>,
        renderer: String,
        frame_cap: FrameCap,
        platform: PlatformHandle,
        config: AppConfig,
        config_path: PathBuf,
        startup_warning: Option<String>,
        instance_listener: Option<Box<dyn InstanceListener>>,
    ) -> Self {
        Self::build(
            cc,
            renderer,
            frame_cap,
            platform,
            config,
            Some(config_path),
            startup_warning,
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
        startup_warning: Option<String>,
        enable_overlay: bool,
        instance_listener: Option<Box<dyn InstanceListener>>,
    ) -> Self {
        tracing::info!("renderer: {renderer}");

        let window_handle = cc
            .window_handle()
            .ok()
            .map(|handle| NativeWindowHandle::new(handle.as_raw()));
        let mut pending_window_position = None;
        if let Some((x, y)) = config.window.position() {
            let handled =
                window_handle.is_some_and(|handle| platform.set_window_position(handle, x, y));
            if !handled {
                pending_window_position = Some((x, y));
            }
        }

        let monitors = platform.list_monitors();
        tracing::info!(count = monitors.len(), "monitors: detected");
        #[cfg(debug_assertions)]
        for monitor in &monitors {
            tracing::debug!(monitor = %monitor.label(), "monitor: detected");
        }

        let monitor_watcher = platform.start_monitor_watcher({
            let ctx = cc.egui_ctx.clone();
            Box::new(move || ctx.request_repaint())
        });
        if monitor_watcher.is_none() {
            tracing::warn!("monitors: display-change watcher unavailable; polling instead");
        }

        let dark_theme = config.general.theme != "light";
        let saver_path = config_path.clone();
        let mut ui = SettingsUi::new(cc, config, config_path, monitors);
        if let Some(warning) = startup_warning {
            ui.show_info_dialog(warning);
        }
        let config_saver = Arc::new(ConfigSaver::new(saver_path, ui.config_snapshot()));

        // Resolve the current foreground process once before the first overlay
        // request, so a process-bound profile with `hide_overlay` fallback does
        // not flash on screen at startup. An unknown foreground (common when
        // launched from the Startup folder before the shell sets a foreground
        // window) is passed as None and treated as a non-match so fallback
        // still hides/switches the overlay. This is a single initial read, not
        // polling: later changes come from the event-driven watcher.
        if enable_overlay {
            let initial_exe = platform.foreground_process();
            ui.apply_startup_foreground_process(initial_exe.as_deref());
        }
        // Refresh after the initial foreground rule may have switched the
        // active profile before any window messages are processed.
        config_saver.publish(ui.config_snapshot());

        // Install the shutdown handler after the initial foreground rule and
        // first snapshot are ready, and before starting the helper services.
        let shutdown_service = if let Some(handle) = window_handle {
            let wake_ctx = cc.egui_ctx.clone();
            let saver = Arc::clone(&config_saver);
            let service = platform.install_shutdown_service(
                handle,
                Box::new(move || wake_ctx.request_repaint()),
                Box::new(move || saver.save()),
            );
            if service.is_none() && enable_overlay {
                tracing::warn!("shutdown: could not install the session-end handler");
            }
            service
        } else {
            tracing::warn!("shutdown: main window handle unavailable; session-end saving disabled");
            None
        };

        let overlay = if enable_overlay {
            let overlay = platform.start_overlay();
            if overlay.is_none() {
                tracing::warn!("overlay: could not start the overlay window thread");
            }
            overlay
        } else {
            None
        };

        let hotkey_service = if enable_overlay {
            let wake_ctx = cc.egui_ctx.clone();
            let service =
                platform.start_hotkey_service(Box::new(move || wake_ctx.request_repaint()));
            if service.is_none() {
                tracing::warn!("hotkeys: could not start the global hotkey listener");
            }
            service
        } else {
            None
        };

        let tray_service = if enable_overlay {
            let wake_ctx = cc.egui_ctx.clone();
            let service = platform
                .start_tray_service(Box::new(move || wake_ctx.request_repaint()), dark_theme);
            if service.is_none() {
                tracing::warn!("tray: could not start the system tray icon");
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
                tracing::warn!("process watcher: could not start the foreground listener");
            }
            service
        } else {
            None
        };
        if let Some(watcher) = &process_watcher {
            // Close the race between the initial foreground read above and the
            // hook installation inside the watcher thread.
            watcher.refresh();
        }

        if let Some(listener) = &instance_listener {
            let wake_ctx = cc.egui_ctx.clone();
            listener.set_wake(Box::new(move || wake_ctx.request_repaint()));
        }

        // Normal launch starts hidden in the tray. If neither tray nor at
        // least one usable global hotkey can restore the window, show it
        // immediately so the app cannot become inaccessible.
        let can_restore_initially =
            tray_service.is_some() || (hotkey_service.is_some() && ui.has_restorable_hotkey());
        // A startup warning (for example a recovered configuration) is shown
        // as a modal dialog, so the settings window must be visible for it.
        let start_hidden = enable_overlay && can_restore_initially && !ui.has_dialogs();
        // Keep the window cloaked until a visible frame has actually been
        // painted; eframe applies Visible(true) before the first painted frame.
        if let Some(handle) = window_handle {
            platform.hide_window_before_first_frame(handle);
        }
        if start_hidden {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(true));
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            cc.egui_ctx.request_repaint();
        }

        Self {
            ui,
            platform,
            config_saver,
            shutdown_service,
            monitor_watcher,
            overlay,
            overlay_applied: None,
            overlay_raise_pending: false,
            image_dialog: None,
            exe_dialog: None,
            process_dialog: None,
            process_picker_watcher: None,
            process_picker_watcher_failed: false,
            process_reload_pending: false,
            tray_service,
            process_watcher,
            instance_listener,
            hotkey_service,
            hotkey_bindings_applied: Vec::new(),
            quit_requested: false,
            settings_visible: !start_hidden,
            previews_paused: start_hidden,
            window_cloaked: true,
            painted_visible: false,
            hide_frame_pending: false,
            pending_window_position,
            last_monitor_refresh: Instant::now(),
            frame_cap,
            window_handle,
        }
    }

    fn start_choose_image_for(&mut self, profile_id: ProfileId, ctx: &egui::Context) {
        if self.image_dialog.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-image-dialog".to_owned())
            .spawn(move || {
                let outcome = platform
                    .choose_image_file()
                    .map(|path| match media::probe(&path) {
                        Ok(_) => ImageDialogOutcome::Chosen(path),
                        Err(error) => ImageDialogOutcome::Rejected {
                            path,
                            error: error.to_string(),
                        },
                    });
                let _ = tx.send(outcome);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            tracing::error!("image dialog: could not start the dialog thread: {error}");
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
            Ok(outcome) => {
                self.image_dialog = None;
                match outcome {
                    Some(ImageDialogOutcome::Chosen(path)) => {
                        self.ui.apply_validated_image(profile_id, path);
                    }
                    Some(ImageDialogOutcome::Rejected { path, error }) => {
                        self.ui.show_image_error(profile_id, &path, &error);
                    }
                    None => {}
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.image_dialog = None;
            }
        }
    }

    fn start_browse_exe_for(&mut self, profile_id: ProfileId, ctx: &egui::Context) {
        if self.exe_dialog.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-exe-dialog".to_owned())
            .spawn(move || {
                let path = platform.choose_executable_file();
                let _ = tx.send(path);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            tracing::error!("exe dialog: could not start the dialog thread: {error}");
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
                        self.ui
                            .set_profile_process_by_id_from_exe(profile_id, Some(process));
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.exe_dialog = None;
            }
        }
    }

    fn start_process_list(
        &mut self,
        profile_id: ProfileId,
        opens_picker: bool,
        ctx: &egui::Context,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        let platform = Arc::clone(&self.platform);
        let spawned = std::thread::Builder::new()
            .name("cdo-process-list".to_owned())
            .spawn(move || {
                let choices = platform.list_window_processes();
                let _ = tx.send(choices);
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            tracing::error!("process list: could not start the worker thread: {error}");
            return;
        }
        self.process_dialog = Some(ProcessDialog {
            profile_id,
            opens_picker,
            rx,
        });
        self.process_reload_pending = false;
    }

    fn start_choose_process_for(&mut self, profile_id: ProfileId, ctx: &egui::Context) {
        // An in-flight background refresh can be replaced by an explicit open
        // request; another explicit open request is ignored while pending.
        if self
            .process_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.opens_picker)
        {
            return;
        }
        self.start_process_list(profile_id, true, ctx);
    }

    fn start_process_list_refresh(&mut self, ctx: &egui::Context) {
        let Some(profile_id) = self.ui.process_picker_profile() else {
            return;
        };
        if self.process_dialog.is_some() {
            return;
        }
        self.start_process_list(profile_id, false, ctx);
    }

    fn install_process_choices(
        &mut self,
        profile_id: ProfileId,
        choices: Vec<ProcessChoice>,
        ctx: &egui::Context,
    ) {
        self.ui.install_process_choices(profile_id, choices, ctx);
        self.ensure_process_picker_watcher(ctx);
    }

    fn ensure_process_picker_watcher(&mut self, ctx: &egui::Context) {
        if self.ui.process_picker_open()
            && self.process_picker_watcher.is_none()
            && !self.process_picker_watcher_failed
        {
            let wake_ctx = ctx.clone();
            self.process_picker_watcher = self
                .platform
                .start_window_watcher(Box::new(move || wake_ctx.request_repaint()));
            if self.process_picker_watcher.is_none() {
                tracing::warn!("process picker: window watcher unavailable");
                self.process_picker_watcher_failed = true;
            }
        }
    }

    fn poll_process_dialog(&mut self, ctx: &egui::Context) {
        if !self.settings_visible {
            self.process_dialog = None;
            self.process_reload_pending = false;
            return;
        }
        let Some(dialog) = self.process_dialog.as_ref() else {
            return;
        };
        let profile_id = dialog.profile_id;
        let opens_picker = dialog.opens_picker;
        match dialog.rx.try_recv() {
            Ok(choices) => {
                self.process_dialog = None;
                // The profile may have been removed while the list was built.
                if self.ui.profile_index(profile_id).is_none() {
                    if self.ui.process_picker_profile() == Some(profile_id) {
                        self.close_process_picker(ctx);
                    }
                    return;
                }
                let picker_still_open = self.ui.process_picker_open()
                    && self.ui.process_picker_profile() == Some(profile_id);
                if opens_picker || picker_still_open {
                    self.install_process_choices(profile_id, choices, ctx);
                    if self.process_reload_pending && self.process_dialog.is_none() {
                        self.start_process_list_refresh(ctx);
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.process_dialog = None;
            }
        }
    }

    fn poll_process_picker_window_events(&mut self, ctx: &egui::Context) {
        if !self.settings_visible {
            return;
        }
        let changed = self
            .process_picker_watcher
            .as_ref()
            .is_some_and(|watcher| watcher.changed());
        if !changed || !self.ui.process_picker_open() {
            return;
        }
        if self.process_dialog.is_some() {
            self.process_reload_pending = true;
        } else {
            self.start_process_list_refresh(ctx);
        }
    }

    fn close_process_picker(&mut self, _ctx: &egui::Context) {
        self.ui.close_process_picker();
        self.process_picker_watcher = None;
        self.process_picker_watcher_failed = false;
        self.process_dialog = None;
        self.process_reload_pending = false;
    }

    fn sync_process_picker_state(&mut self, ctx: &egui::Context) {
        if !self.settings_visible {
            self.ui.close_process_picker();
            self.process_picker_watcher = None;
            self.process_picker_watcher_failed = false;
            self.process_dialog = None;
            self.process_reload_pending = false;
            return;
        }
        if self.ui.process_picker_open() {
            self.ensure_process_picker_watcher(ctx);
        } else {
            self.process_picker_watcher = None;
            self.process_picker_watcher_failed = false;
            self.process_reload_pending = false;
            // Discard an in-flight background refresh of a modal that has since
            // been closed (an explicit open request is kept until it opens).
            if self
                .process_dialog
                .as_ref()
                .is_some_and(|dialog| !dialog.opens_picker)
            {
                self.process_dialog = None;
            }
        }
    }

    fn refresh_process_state(&self) {
        if let Some(watcher) = self.process_watcher.as_ref() {
            watcher.refresh();
        }
    }

    fn process_process_events(&mut self) {
        let Some(watcher) = self.process_watcher.as_ref() else {
            return;
        };
        let events = watcher.drain();
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                ProcessEvent::Foreground { exe } => {
                    self.ui.apply_foreground_process(&exe);
                    self.overlay_raise_pending = true;
                }
            }
        }
    }

    fn sync_overlay(&mut self) {
        if self.overlay.is_none() {
            self.overlay_raise_pending = false;
            return;
        }
        let request = self.ui.overlay_request();
        let raise = std::mem::take(&mut self.overlay_raise_pending);
        if !raise && self.overlay_applied.as_ref() == Some(&request) {
            return;
        }
        if let Some(overlay) = self.overlay.as_ref() {
            overlay.update(request.clone());
        }
        self.overlay_applied = Some(request);
    }

    fn refresh_monitors(&mut self) {
        self.last_monitor_refresh = Instant::now();
        let new = self.platform.list_monitors();
        self.ui.update_monitors(new);
    }

    fn sync_hotkeys(&mut self) {
        let bindings = if self.ui.hotkey_capture_active() {
            Vec::new()
        } else {
            self.ui.desired_hotkey_bindings()
        };
        if bindings == self.hotkey_bindings_applied {
            return;
        }
        let Some(service) = self.hotkey_service.as_ref() else {
            return;
        };
        service.set_bindings(bindings.clone());
        self.hotkey_bindings_applied = bindings;
        self.ui.clear_hotkey_registration_errors();
    }

    fn process_hotkey_events(&mut self, ctx: &egui::Context) {
        let events = match self.hotkey_service.as_ref() {
            Some(service) => service.drain(),
            None => return,
        };
        if events.is_empty() {
            return;
        }
        let capturing = self.ui.hotkey_capture_active();
        for event in events {
            match event {
                HotkeyEvent::Report(errors) => {
                    self.ui.set_hotkey_registration_errors(errors);
                }
                HotkeyEvent::Pressed { id, profile_id } => {
                    // While capturing, a press can only be a stale event from
                    // before the bindings were suspended.
                    if !capturing {
                        self.apply_hotkey_action(id, profile_id, ctx);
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
        // If the window is hidden without a tray icon and no hotkey can
        // restore it anymore (for example all registrations failed), bring
        // the settings window back instead of leaving the app unreachable.
        if self.hotkey_service.is_some()
            && self.tray_service.is_none()
            && !self.settings_visible
            && !self.ui.has_restorable_hotkey()
        {
            self.show_settings_window(ctx);
        }
    }

    fn apply_hotkey_action(
        &mut self,
        action_id: i32,
        profile_id: Option<u64>,
        ctx: &egui::Context,
    ) {
        match action_id {
            1 => self.ui.toggle_overlay_visibility(),
            2 => self.toggle_settings_window(ctx),
            3 => self.ui.next_profile(),
            4 => self.quit_app(ctx),
            other if other >= 100 => {
                let Some(profile_id) = profile_id else {
                    return;
                };
                if let Some(index) = self.ui.profile_index(ProfileId::new(profile_id)) {
                    self.ui.activate_profile_and_show(index);
                }
            }
            _ => {}
        }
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
                TrayEvent::ToggleOverlay => self.ui.toggle_overlay_visibility(),
                TrayEvent::NextProfile => self.ui.next_profile(),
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
                InstanceEvent::ShowSettings => {
                    self.show_settings_window(ctx);
                    // Same single-OK notice as the old CDO version; queued so
                    // it never replaces another still-open modal dialog.
                    self.ui.show_info_dialog(
                        "The program is already running. The settings window has been restored",
                    );
                }
            }
        }
    }

    /// Hide the settings window without exiting; the app keeps running in the
    /// background and the toggle-settings hotkey (or tray icon) restores it.
    fn hide_settings_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.settings_visible = false;
        self.painted_visible = false;
        // Paint one final frame while the window is still visible so the
        // native hide animation never shows a cleared/black frame.
        self.hide_frame_pending = true;
        self.close_process_picker(ctx);
        self.ui.cancel_hotkey_capture();
        self.ui.pause_previews();
        self.previews_paused = true;
        self.ui.finish_name_editing();
    }

    fn show_settings_window(&mut self, ctx: &egui::Context) {
        let was_visible = self.settings_visible;
        self.ui.resume_previews();
        self.previews_paused = false;
        if !was_visible {
            // Cloak before showing and release only after a frame has been
            // painted, avoiding a blank/white flash on activation.
            if let Some(handle) = self.window_handle {
                self.platform.hide_window_before_first_frame(handle);
            }
            self.window_cloaked = true;
            self.painted_visible = false;
            self.hide_frame_pending = false;
            self.settings_visible = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        // Also covers the "visible but in the background" case, like the old
        // implementation.
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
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

    fn persist_config(&self) {
        self.config_saver.publish(self.ui.config_snapshot());
        self.config_saver.save();
    }

    fn publish_config(&self) {
        self.config_saver.publish(self.ui.config_snapshot());
    }

    fn process_shutdown_events(&mut self, ctx: &egui::Context) {
        let events = match self.shutdown_service.as_ref() {
            Some(service) => service.drain(),
            None => return,
        };
        for event in events {
            match event {
                ShutdownEvent::SessionEnding => {
                    tracing::info!("system shutdown: closing application");
                    self.quit_app(ctx);
                }
                ShutdownEvent::ExternalClose => {
                    tracing::info!("external close request: closing application");
                    self.quit_app(ctx);
                }
            }
        }
    }

    fn quit_app(&mut self, ctx: &egui::Context) {
        self.quit_requested = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
    }

    fn handle_ui_requests(&mut self, ctx: &egui::Context) {
        if let Some(profile_id) = self.ui.take_pending_image_dialog() {
            self.start_choose_image_for(profile_id, ctx);
        }
        if let Some(profile_id) = self.ui.take_pending_exe_dialog() {
            self.start_browse_exe_for(profile_id, ctx);
        }
        if let Some(profile_id) = self.ui.take_pending_process_dialog() {
            self.start_choose_process_for(profile_id, ctx);
        }
        if let Some(path) = self.ui.take_pending_reveal_path() {
            self.platform.reveal_in_file_manager(&path);
        }
        if self.ui.take_process_refresh_request() {
            self.refresh_process_state();
        }
        self.sync_process_picker_state(ctx);
    }

    fn sync_tray_state(&self) {
        if let Some(tray) = self.tray_service.as_ref() {
            tray.set_hide_overlay(self.ui.hide_overlay_visible());
            tray.set_dark_theme(self.ui.theme_dark());
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        // Match the settings panel fill instead of eframe's translucent dark
        // default; visible during resize/hide transitions.
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.window_cloaked && self.painted_visible {
            if let Some(handle) = self.window_handle {
                self.platform.release_hidden_window(handle);
            }
            self.window_cloaked = false;
        }
        if self.window_cloaked && self.settings_visible {
            // Keep frames coming until the first visible pass has painted;
            // the cloak is released on the following logic pass.
            ctx.request_repaint_after(Duration::from_millis(1));
        }
        if let Some((x, y)) = self.pending_window_position.take() {
            let ppp = ctx.input(|input| input.pixels_per_point);
            if ppp > 0.0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                    x as f32 / ppp,
                    y as f32 / ppp,
                )));
            } else {
                self.pending_window_position = Some((x, y));
            }
        }
        // Pause preview animation whenever the settings window is hidden,
        // minimized, covered or unfocused. logic() also runs when eframe skips
        // the UI pass, so this catches Show Desktop/minimize without a jump.
        let should_pause_previews = !self.settings_visible
            || ctx.input(|input| {
                let viewport = input.viewport();
                viewport.minimized == Some(true)
                    || viewport.occluded == Some(true)
                    || viewport.focused == Some(false)
            });
        if should_pause_previews {
            if !self.previews_paused {
                self.ui.pause_previews();
                self.previews_paused = true;
            }
        } else if self.previews_paused {
            self.ui.resume_previews();
            self.previews_paused = false;
        }
        // Track the outer top-left in physical pixels so restoring works
        // across monitors with different DPI scales and egui zoom.
        if let Some((x, y)) = ctx.input(|input| {
            let rect = input.viewport().outer_rect?;
            let ppp = input.pixels_per_point;
            Some((rect.min.x * ppp, rect.min.y * ppp))
        }) {
            self.ui
                .set_window_position((x.round() as i32, y.round() as i32));
        }

        self.poll_image_dialog();
        self.poll_exe_dialog();
        self.poll_process_dialog(ctx);
        self.poll_process_picker_window_events(ctx);
        self.sync_process_picker_state(ctx);
        self.ui.poll_previews();
        if self.ui.take_process_refresh_request() {
            self.refresh_process_state();
        }

        // The title-bar close button and Alt+F4 hide the window instead of
        // exiting: the app exits only through Quit (hotkey or tray). A close
        // request from outside the window UI (Task Manager "End task",
        // `taskkill` without `/F`, OS shutdown) exits and saves instead.
        if ctx.input(|input| input.viewport().close_requested()) {
            let external_close = self
                .shutdown_service
                .as_ref()
                .is_some_and(|service| service.take_external_close());
            // If neither global hotkeys nor a tray icon are available, closing
            // must still exit or there would be no way to restore the app.
            let can_restore = self.tray_service.is_some()
                || (self.hotkey_service.is_some() && self.ui.has_restorable_hotkey());
            if self.quit_requested || external_close || !can_restore {
                if external_close && !self.quit_requested {
                    tracing::info!("external close request: saving configuration and exiting");
                }
                self.quit_requested = true;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_settings_window(ctx);
            }
        }

        // Tray/instance events are handled in `logic()` because it also runs
        // while the settings window is hidden (eframe's logic-only pass).
        self.process_instance_events(ctx);
        self.process_shutdown_events(ctx);
        self.process_tray_events(ctx);
        self.process_hotkey_events(ctx);
        self.process_process_events();
        if self.settings_visible && !self.ui.has_dialogs() && !self.ui.process_picker_open() {
            self.ui.process_hotkey_field_right_clicks(ctx);
            let (win_down, numpad_down) = if self.ui.hotkey_capture_active() {
                (
                    self.platform.win_modifier_down(),
                    self.platform.numpad_keys_down(),
                )
            } else {
                (false, 0)
            };
            self.ui.process_hotkey_capture(ctx, win_down, numpad_down);
        }

        let monitor_event = self
            .monitor_watcher
            .as_ref()
            .is_some_and(|watcher| watcher.changed());
        let fallback_due = self.monitor_watcher.is_none()
            && self.last_monitor_refresh.elapsed() >= MONITOR_REFRESH_INTERVAL;
        if self.monitor_watcher.is_none() {
            // Without a native display-change watcher, schedule the next poll
            // explicitly: the event loop is otherwise idle and would never
            // wake up to run it.
            ctx.request_repaint_after(MONITOR_REFRESH_INTERVAL);
        }
        #[cfg(debug_assertions)]
        if monitor_event {
            tracing::debug!("monitors: display-change event received");
        }
        if monitor_event || fallback_due {
            self.refresh_monitors();
        }

        self.sync_tray_state();
        self.sync_hotkeys();
        self.sync_overlay();

        let refresh_hz = ctx.input(|input| input.viewport().monitor_refresh_rate);
        #[cfg(debug_assertions)]
        let old_hz = self.frame_cap.hz();
        self.frame_cap.set_refresh(refresh_hz);
        #[cfg(debug_assertions)]
        if old_hz != self.frame_cap.hz() {
            tracing::debug!(
                old_hz,
                new_hz = self.frame_cap.hz(),
                ?refresh_hz,
                "frame cap changed"
            );
        }
        self.publish_config();
        if self.quit_requested {
            // Persist after every handler of this pass has updated the UI, so
            // no same-pass change is lost when the OS closes us right after.
            self.config_saver.save();
        }
        self.frame_cap.wait();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_config();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if !self.settings_visible && !self.hide_frame_pending {
            // On Windows eframe may still call ui() for a hidden window; skip
            // all settings layout/decoding work and keep hotkeys unsuspended.
            self.ui.cancel_hotkey_capture();
            return;
        }
        self.hide_frame_pending = false;
        self.ui.show(ui);
        if self.settings_visible {
            self.painted_visible = true;
        }
        let ctx = ui.ctx().clone();
        self.handle_ui_requests(&ctx);
        self.sync_hotkeys();
        self.sync_tray_state();
        self.publish_config();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.persist_config();
    }
}
