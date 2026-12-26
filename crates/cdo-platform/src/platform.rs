//! The top-level platform service factory trait.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{
    HotkeyService, InstanceStart, MonitorInfo, MonitorWatcher, OverlayService, ProcessChoice,
    ProcessWatcher, ShutdownService, TrayService, WindowWatcher,
};

/// Callback that wakes the UI thread after a service queues an event.
pub type Wake = Box<dyn Fn() + Send + Sync + 'static>;

/// Opaque, copyable native window handle used only for window-shell
/// integration during hidden-in-tray startup. The platform layer converts it
/// to its own OS type internally.
#[derive(Clone, Copy, Debug)]
pub struct NativeWindowHandle(raw_window_handle::RawWindowHandle);

impl NativeWindowHandle {
    /// Wrap a window-system handle obtained through `raw-window-handle`.
    pub fn new(raw: raw_window_handle::RawWindowHandle) -> Self {
        Self(raw)
    }

    /// Unwrap the portable raw handle for an OS-specific implementation.
    pub fn raw(self) -> raw_window_handle::RawWindowHandle {
        self.0
    }
}

/// Set of OS services used by the application. Implementations are safe and
/// contain all platform-specific code behind these traits.
pub trait Platform: Send + Sync + 'static {
    /// Native "pick an image file" dialog.
    fn choose_image_file(&self) -> Option<PathBuf>;

    /// Native "pick an executable" dialog for process binding.
    fn choose_executable_file(&self) -> Option<PathBuf>;

    /// Open the file manager with `path` selected.
    fn reveal_in_file_manager(&self, path: &Path);

    /// Keep a freshly created window invisible up to its first explicit show,
    /// even if the GUI toolkit paints/shows a first frame during startup
    /// (eframe does). Windows uses DWM cloaking, macOS can hide or zero alpha,
    /// X11 can unmap; portable backends may treat this as a no-op when the
    /// toolkit already keeps a `visible(false)` window unmapped.
    fn hide_window_before_first_frame(&self, window: crate::NativeWindowHandle);

    /// Undo [`Self::hide_window_before_first_frame`] right before the window
    /// is shown for the first time. Must be safe to call more than once.
    fn release_hidden_window(&self, window: crate::NativeWindowHandle);

    /// Readable OpenGL renderer name for logs; `gl_context` is a type-erased
    /// `eframe::glow::Context` so this crate stays independent of eframe.
    fn opengl_renderer_name(&self, gl_context: &(dyn Any + 'static)) -> Option<String>;

    /// Read the executable name of the current foreground window once.
    /// Used at startup to resolve process-bound profiles/fallback before the
    /// overlay is shown for the first time; not a polling loop.
    fn foreground_process(&self) -> Option<String>;

    /// True while the Windows/Super modifier key is physically held.
    fn win_modifier_down(&self) -> bool {
        false
    }

    /// Bitmask of physically held numpad keys: bits 0..=9 = digits,
    /// 10 = add, 11 = subtract, 12 = multiply, 13 = divide, 14 = decimal.
    fn numpad_keys_down(&self) -> u16 {
        0
    }

    /// Move an existing native window to physical screen coordinates.
    /// Returns true when handled natively; false lets the UI apply a portable
    /// egui `OuterPosition` command on its first frame.
    fn set_window_position(&self, _window: NativeWindowHandle, _x: i32, _y: i32) -> bool {
        false
    }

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

    /// Install the OS shutdown/session-end handler on the main window.
    ///
    /// `on_termination` is called synchronously while the OS waits for the
    /// shutdown response, so it must persist the latest application state
    /// immediately. The request to close the window from another process
    /// (not the user's title-bar close button or Alt+F4) is reported through
    /// [`ShutdownService::take_external_close`].
    fn install_shutdown_service(
        &self,
        _window: NativeWindowHandle,
        _wake: Wake,
        _on_termination: Box<dyn Fn() + Send + Sync>,
    ) -> Option<Box<dyn ShutdownService>> {
        None
    }

    /// Start the temporary top-level window watcher for the process picker.
    fn start_window_watcher(&self, wake: Wake) -> Option<Box<dyn WindowWatcher>>;

    /// Snapshot visible top-level windows for the process picker.
    fn list_window_processes(&self) -> Vec<ProcessChoice>;

    /// Try to become the primary application instance.
    fn start_single_instance(&self) -> InstanceStart;
}

/// Shared handle passed to the UI/orchestration layer.
pub type PlatformHandle = Arc<dyn Platform>;
