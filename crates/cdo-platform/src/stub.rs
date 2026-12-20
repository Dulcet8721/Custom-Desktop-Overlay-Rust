//! Minimal stub platform for targets without a native backend.

use std::any::Any;
use std::path::{Path, PathBuf};

use crate::{InstanceGuard, InstanceStart, MonitorInfo, Platform, ProcessChoice};

/// Platform stub for production builds on targets without a native backend.
///
/// Desktop services (tray, global hotkeys, overlay, process/monitor watchers
/// and the single-instance listener) are unavailable and report `None`, so the
/// settings window opens immediately and closing it exits the process.
#[derive(Clone, Copy, Debug, Default)]
pub struct StubPlatform;

impl StubPlatform {
    /// Create the portable stub platform.
    pub const fn new() -> Self {
        Self
    }
}

struct StubGuard;
impl InstanceGuard for StubGuard {}

impl Platform for StubPlatform {
    fn show_error(&self, message: &str) {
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
        None
    }

    fn list_monitors(&self) -> Vec<MonitorInfo> {
        Vec::new()
    }

    fn start_monitor_watcher(&self, _wake: crate::Wake) -> Option<Box<dyn crate::MonitorWatcher>> {
        None
    }

    fn start_hotkey_service(&self, _wake: crate::Wake) -> Option<Box<dyn crate::HotkeyService>> {
        None
    }

    fn start_tray_service(
        &self,
        _wake: crate::Wake,
        _dark_theme: bool,
    ) -> Option<Box<dyn crate::TrayService>> {
        None
    }

    fn start_overlay(&self) -> Option<Box<dyn crate::OverlayService>> {
        None
    }

    fn start_process_watcher(&self, _wake: crate::Wake) -> Option<Box<dyn crate::ProcessWatcher>> {
        None
    }

    fn start_window_watcher(&self, _wake: crate::Wake) -> Option<Box<dyn crate::WindowWatcher>> {
        None
    }

    fn list_window_processes(&self) -> Vec<ProcessChoice> {
        Vec::new()
    }

    fn start_single_instance(&self) -> InstanceStart {
        InstanceStart::Primary {
            guard: Box::new(StubGuard),
            listener: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_reports_desktop_services_unavailable() {
        let platform = StubPlatform::new();
        assert!(platform.start_hotkey_service(Box::new(|| {})).is_none());
        assert!(platform.start_tray_service(Box::new(|| {}), true).is_none());
        assert!(platform.start_overlay().is_none());
        assert!(platform.start_process_watcher(Box::new(|| {})).is_none());
        assert!(platform.start_monitor_watcher(Box::new(|| {})).is_none());
        assert!(matches!(
            platform.start_single_instance(),
            InstanceStart::Primary { listener: None, .. }
        ));
    }
}
