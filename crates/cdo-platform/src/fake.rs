//! Portable fake platform used by tests and non-OS builds.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::{
    HotkeyEvent, HotkeyService, InstanceEvent, InstanceGuard, InstanceListener, InstanceStart,
    MonitorInfo, MonitorWatcher, OverlayRequest, OverlayService, Platform, ProcessChoice,
    ProcessEvent, ProcessWatcher, TrayEvent, TrayService, Wake, WindowWatcher,
};

/// In-memory platform implementation that never calls the OS.
#[derive(Default)]
pub struct FakePlatform {
    /// Number of error dialogs shown, for assertions in tests.
    pub errors: AtomicUsize,
    /// Optional executable name returned by [`Platform::foreground_process`].
    pub foreground: Option<String>,
}

impl FakePlatform {
    /// Create a fresh fake platform.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fake platform whose initial foreground process is `exe`.
    pub fn with_foreground_process(exe: impl Into<String>) -> Self {
        Self {
            errors: AtomicUsize::new(0),
            foreground: Some(exe.into()),
        }
    }

    /// Arc-wrapped handle for the application constructor.
    pub fn handle() -> Arc<dyn Platform> {
        Arc::new(Self::new())
    }
}

struct FakeMonitorWatcher(AtomicBool);
impl MonitorWatcher for FakeMonitorWatcher {
    fn changed(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }
}

struct FakeHotkeys;
impl HotkeyService for FakeHotkeys {
    fn set_bindings(&self, _bindings: Vec<crate::HotkeyBinding>) {}
    fn drain(&self) -> Vec<HotkeyEvent> {
        Vec::new()
    }
}

struct FakeTray;
impl TrayService for FakeTray {
    fn drain(&self) -> Vec<TrayEvent> {
        Vec::new()
    }
    fn set_hide_overlay(&self, _hidden: bool) {}
    fn set_dark_theme(&self, _dark: bool) {}
}

struct FakeOverlay;
impl OverlayService for FakeOverlay {
    fn update(&self, _request: OverlayRequest) {}
}

struct FakeProcessWatcher;
impl ProcessWatcher for FakeProcessWatcher {
    fn drain(&self) -> Vec<ProcessEvent> {
        Vec::new()
    }
    fn refresh(&self) {}
}

struct FakeWindowWatcher(AtomicBool);
impl WindowWatcher for FakeWindowWatcher {
    fn changed(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }
}

struct FakeGuard;
impl InstanceGuard for FakeGuard {}

struct FakeListener;
impl InstanceListener for FakeListener {
    fn set_wake(&self, _wake: Wake) {}
    fn drain(&self) -> Vec<InstanceEvent> {
        Vec::new()
    }
}

impl Platform for FakePlatform {
    fn show_error(&self, message: &str) {
        self.errors.fetch_add(1, Ordering::SeqCst);
        tracing::warn!("{message}");
    }

    fn choose_image_file(&self) -> Option<PathBuf> {
        None
    }

    fn choose_executable_file(&self) -> Option<PathBuf> {
        None
    }

    fn reveal_in_file_manager(&self, _path: &Path) {}

    fn hide_window_before_first_frame(&self, _window: crate::NativeWindowHandle) {}

    fn release_hidden_window(&self, _window: crate::NativeWindowHandle) {}

    fn opengl_renderer_name(&self, _gl_context: &(dyn Any + 'static)) -> Option<String> {
        None
    }

    fn foreground_process(&self) -> Option<String> {
        self.foreground.clone()
    }

    fn list_monitors(&self) -> Vec<MonitorInfo> {
        Vec::new()
    }

    fn start_monitor_watcher(&self, _wake: Wake) -> Option<Box<dyn MonitorWatcher>> {
        Some(Box::new(FakeMonitorWatcher(AtomicBool::new(false))))
    }

    fn start_hotkey_service(&self, _wake: Wake) -> Option<Box<dyn HotkeyService>> {
        Some(Box::new(FakeHotkeys))
    }

    fn start_tray_service(&self, _wake: Wake, _dark_theme: bool) -> Option<Box<dyn TrayService>> {
        Some(Box::new(FakeTray))
    }

    fn start_overlay(&self) -> Option<Box<dyn OverlayService>> {
        Some(Box::new(FakeOverlay))
    }

    fn start_process_watcher(&self, _wake: Wake) -> Option<Box<dyn ProcessWatcher>> {
        Some(Box::new(FakeProcessWatcher))
    }

    fn start_window_watcher(&self, _wake: Wake) -> Option<Box<dyn WindowWatcher>> {
        Some(Box::new(FakeWindowWatcher(AtomicBool::new(false))))
    }

    fn list_window_processes(&self) -> Vec<ProcessChoice> {
        Vec::new()
    }

    fn start_single_instance(&self) -> InstanceStart {
        InstanceStart::Primary {
            guard: Box::new(FakeGuard),
            listener: Some(Box::new(FakeListener)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_platform_satisfies_trait_object() {
        let platform = FakePlatform::handle();
        assert!(platform.list_monitors().is_empty());
        assert!(platform.choose_image_file().is_none());
        assert!(matches!(
            platform.start_single_instance(),
            InstanceStart::Primary { .. }
        ));
        assert!(platform.start_overlay().is_some());
    }
}
