//! Windows implementation of the safe [`cdo_platform::Platform`] services.
//!
//! This is the only crate allowed to contain `unsafe`, and `unsafe` is
//! enabled per wrapper module rather than crate-wide. All public APIs are
//! safe Rust types and traits.
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]
#![warn(clippy::multiple_unsafe_ops_per_block)]
#![warn(missing_docs)]

mod hotkey_service;
mod monitors;
mod overlay;
mod process_service;
mod shutdown_service;
mod single_instance;
mod system;
mod tray_service;

use std::any::Any;
use std::path::{Path, PathBuf};

use cdo_platform::{
    HotkeyService, InstanceStart, MonitorInfo, MonitorWatcher, OverlayRequest, OverlayService,
    Platform, ProcessChoice, ProcessWatcher, TrayService, Wake, WindowWatcher,
};

/// Safe Windows platform service factory.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsPlatform;

impl WindowsPlatform {
    /// Create the Windows platform implementation.
    pub fn new() -> Self {
        Self
    }
}

struct WindowsOverlay {
    backend: overlay::Backend,
}

impl OverlayService for WindowsOverlay {
    fn update(&self, request: OverlayRequest) {
        self.backend.update(request);
    }
}

impl Platform for WindowsPlatform {
    fn choose_image_file(&self) -> Option<PathBuf> {
        system::choose_image_file()
    }

    fn choose_executable_file(&self) -> Option<PathBuf> {
        system::choose_executable_file()
    }

    fn reveal_in_file_manager(&self, path: &Path) {
        system::reveal_in_file_manager(path);
    }

    fn hide_window_before_first_frame(&self, window: cdo_platform::NativeWindowHandle) {
        system::hide_window_before_first_frame(window.raw());
    }

    fn release_hidden_window(&self, window: cdo_platform::NativeWindowHandle) {
        system::release_hidden_window(window.raw());
    }

    fn opengl_renderer_name(&self, gl_context: &(dyn Any + 'static)) -> Option<String> {
        let gl = gl_context.downcast_ref::<glow::Context>()?;
        system::opengl_renderer_name(gl)
    }

    fn foreground_process(&self) -> Option<String> {
        process_service::foreground_process()
    }

    fn win_modifier_down(&self) -> bool {
        system::win_modifier_down()
    }

    fn numpad_keys_down(&self) -> u16 {
        system::numpad_keys_down()
    }

    fn set_window_position(
        &self,
        window: cdo_platform::NativeWindowHandle,
        x: i32,
        y: i32,
    ) -> bool {
        system::set_window_position(window.raw(), x, y)
    }

    fn list_monitors(&self) -> Vec<MonitorInfo> {
        monitors::list()
    }

    fn start_monitor_watcher(&self, wake: Wake) -> Option<Box<dyn MonitorWatcher>> {
        monitors::MonitorWatcher::start(wake)
            .map(|watcher| Box::new(watcher) as Box<dyn MonitorWatcher>)
    }

    fn start_hotkey_service(&self, wake: Wake) -> Option<Box<dyn HotkeyService>> {
        hotkey_service::HotkeyService::start(wake)
            .map(|service| Box::new(service) as Box<dyn HotkeyService>)
    }

    fn start_tray_service(&self, wake: Wake, dark_theme: bool) -> Option<Box<dyn TrayService>> {
        tray_service::TrayService::start(wake, dark_theme)
            .map(|service| Box::new(service) as Box<dyn TrayService>)
    }

    fn start_overlay(&self) -> Option<Box<dyn OverlayService>> {
        overlay::Backend::start()
            .map(|backend| Box::new(WindowsOverlay { backend }) as Box<dyn OverlayService>)
    }

    fn start_process_watcher(&self, wake: Wake) -> Option<Box<dyn ProcessWatcher>> {
        process_service::ProcessWatcher::start(wake)
            .map(|watcher| Box::new(watcher) as Box<dyn ProcessWatcher>)
    }

    fn install_shutdown_service(
        &self,
        window: cdo_platform::NativeWindowHandle,
        wake: Wake,
        on_termination: Box<dyn Fn() + Send + Sync>,
    ) -> Option<Box<dyn cdo_platform::ShutdownService>> {
        shutdown_service::ShutdownService::install(window.raw(), wake, on_termination)
            .map(|service| Box::new(service) as Box<dyn cdo_platform::ShutdownService>)
    }

    fn start_window_watcher(&self, wake: Wake) -> Option<Box<dyn WindowWatcher>> {
        process_service::WindowWatcher::start(wake)
            .map(|watcher| Box::new(watcher) as Box<dyn WindowWatcher>)
    }

    fn list_window_processes(&self) -> Vec<ProcessChoice> {
        process_service::list_window_processes()
    }

    fn start_single_instance(&self) -> InstanceStart {
        single_instance::start_for_platform()
    }
}
