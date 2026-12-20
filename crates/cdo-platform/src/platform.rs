//! The top-level platform service factory trait.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{
    HotkeyService, InstanceStart, MonitorInfo, MonitorWatcher, OverlayService, ProcessChoice,
    ProcessWatcher, TrayService, WindowWatcher,
};

/// Callback that wakes the UI thread after a service queues an event.
pub type Wake = Box<dyn Fn() + Send + Sync + 'static>;

/// Set of OS services used by the application. Implementations are safe and
/// contain all platform-specific code behind these traits.
pub trait Platform: Send + Sync + 'static {
    /// Show a blocking native error dialog.
    fn show_error(&self, message: &str);

    /// Native "pick an image file" dialog.
    fn choose_image_file(&self) -> Option<PathBuf>;

    /// Native "pick an executable" dialog for process binding.
    fn choose_executable_file(&self) -> Option<PathBuf>;

    /// Open the file manager with `path` selected.
    fn reveal_in_file_manager(&self, path: &Path);

    /// Readable OpenGL renderer name for logs; `gl_context` is a type-erased
    /// `eframe::glow::Context` so this crate stays independent of eframe.
    fn glow_renderer_name(&self, gl_context: &(dyn Any + 'static)) -> Option<String>;

    /// Enumerate currently detected monitors.
    fn list_monitors(&self) -> Vec<MonitorInfo>;

    /// Start the event-driven monitor-change watcher.
    fn start_monitor_watcher(&self, wake: Wake) -> Option<Box<dyn MonitorWatcher>>;

    /// Start the global hotkey listener thread.
    fn start_hotkey_service(&self, wake: Wake) -> Option<Box<dyn HotkeyService>>;

    /// Start the tray icon thread with the given initial menu theme.
    fn start_tray_service(&self, wake: Wake, dark_theme: bool) -> Option<Box<dyn TrayService>>;

    /// Start the hardware overlay backend.
    fn start_overlay(&self) -> Option<Box<dyn OverlayService>>;

    /// Start the event-driven foreground-process watcher.
    fn start_process_watcher(&self, wake: Wake) -> Option<Box<dyn ProcessWatcher>>;

    /// Start the temporary top-level window watcher for the process picker.
    fn start_window_watcher(&self, wake: Wake) -> Option<Box<dyn WindowWatcher>>;

    /// Snapshot visible top-level windows for the process picker.
    fn list_window_processes(&self) -> Vec<ProcessChoice>;

    /// Try to become the primary application instance.
    fn start_single_instance(&self) -> InstanceStart;
}

/// Shared handle passed to the UI/orchestration layer.
pub type PlatformHandle = Arc<dyn Platform>;
