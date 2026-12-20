#![allow(unsafe_code)]
//! Real monitor enumeration.
//!
//! The stable identifier is the GDI device name (`\\.\DISPLAY1`). The visible
//! name comes from the monitor device string when Windows provides one. The
//! list is sorted primary-first, then left-to-right, so a given physical setup
//! gets a stable 0-based order for the config.

pub use cdo_platform::MonitorInfo;

pub fn list() -> Vec<MonitorInfo> {
    #[cfg(windows)]
    {
        // SAFETY: the callback only writes into the Vec passed through LPARAM,
        // which stays alive for the duration of EnumDisplayMonitors.
        unsafe { win::list() }
    }

    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Listens for the OS display-change signal instead of polling.
///
/// A hidden top-level window on a dedicated thread receives `WM_DISPLAYCHANGE`,
/// `WM_SETTINGCHANGE` (work area) and `WM_DPICHANGED`. The app wakes up and
/// re-enumerates monitors only when one of those arrives.
pub struct MonitorWatcher {
    rx: std::sync::mpsc::Receiver<()>,
    #[cfg(windows)]
    _shutdown: Option<win::Shutdown>,
}

impl MonitorWatcher {
    /// `wake` is called from the watcher thread after a display event.
    pub fn start(wake: cdo_platform::Wake) -> Option<Self> {
        #[cfg(windows)]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let shutdown = win::start(tx, wake)?;
            Some(Self {
                rx,
                _shutdown: Some(shutdown),
            })
        }

        #[cfg(not(windows))]
        {
            let _ = wake;
            None
        }
    }

    /// Drain pending events; returns true if the monitor list must be refreshed.
    pub fn changed(&self) -> bool {
        let mut changed = false;
        while self.rx.try_recv().is_ok() {
            changed = true;
        }
        changed
    }
}

impl cdo_platform::MonitorWatcher for MonitorWatcher {
    fn changed(&self) -> bool {
        MonitorWatcher::changed(self)
    }
}

#[cfg(windows)]
fn fallback_name(id: &str, index: usize) -> String {
    id.rsplit("DISPLAY")
        .next()
        .and_then(|number| number.parse::<u32>().ok())
        .map(|number| format!("Display {number}"))
        .unwrap_or_else(|| format!("Display {}", index + 1))
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::mem::size_of;
    use std::sync::mpsc::{self, Sender};
    use std::time::Duration;

    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, RECT, S_OK};
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplayMonitors,
        EnumDisplaySettingsW, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        MONITORINFOF_PRIMARY, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SPI_SETWORKAREA,
        TranslateMessage, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_SETTINGCHANGE,
        WNDCLASSW, WS_POPUP,
    };

    use cdo_core::ids::MonitorId;

    use super::{MonitorInfo, fallback_name};

    const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 0x0000_0001;

    struct WatcherContext {
        tx: Sender<()>,
        wake: Box<dyn Fn() + Send + Sync>,
    }

    thread_local! {
        static WATCHER_CONTEXT: RefCell<Option<WatcherContext>> = const { RefCell::new(None) };
    }

    pub struct Shutdown {
        hwnd: HWND,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Shutdown {
        fn drop(&mut self) {
            // SAFETY: `hwnd` belongs to the watcher thread; WM_CLOSE asks the
            // message loop to destroy it and quit.
            unsafe {
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    pub fn start(tx: Sender<()>, wake: Box<dyn Fn() + Send + Sync>) -> Option<Shutdown> {
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("cdo-monitor-events".to_owned())
            .spawn(move || run_message_loop(tx, wake, ready_tx))
            .ok()?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Some(hwnd)) => Some(Shutdown {
                hwnd: hwnd as HWND,
                thread: Some(thread),
            }),
            _ => None,
        }
    }

    fn run_message_loop(
        tx: Sender<()>,
        wake: Box<dyn Fn() + Send + Sync>,
        ready_tx: Sender<Option<usize>>,
    ) {
        let class_name = format!("CDO_MonitorWatcher-{}", std::process::id());
        let class_wide = wide_null(&class_name);
        // SAFETY: standard Win32 window-class setup; the strings live for the
        // whole duration of the message loop.
        let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: hinstance,
            lpszClassName: class_wide.as_ptr(),
            ..Default::default()
        };
        // SAFETY: `window_class` is fully initialized above.
        if unsafe { RegisterClassW(&window_class) } == 0 {
            let _ = ready_tx.send(None);
            return;
        }

        // SAFETY: class name and module handle are valid; the window is a
        // hidden top-level popup so it receives display-change notifications.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_wide.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            let _ = ready_tx.send(None);
            return;
        }

        WATCHER_CONTEXT.with(|slot| {
            *slot.borrow_mut() = Some(WatcherContext { tx, wake });
        });
        if ready_tx.send(Some(hwnd as usize)).is_err() {
            WATCHER_CONTEXT.with(|slot| {
                slot.borrow_mut().take();
            });
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }

        let mut message = MSG::default();
        // SAFETY: standard Win32 message loop on the thread that owns `hwnd`.
        while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
            // SAFETY: `message` was filled by GetMessageW on this thread.
            unsafe {
                TranslateMessage(&message);
            }
            // SAFETY: `message` belongs to this thread's queue and is dispatched
            // to the window procedure that owns it.
            unsafe {
                DispatchMessageW(&message);
            }
        }

        WATCHER_CONTEXT.with(|slot| {
            slot.borrow_mut().take();
        });
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match message {
                WM_DISPLAYCHANGE | WM_DPICHANGED => notify(),
                WM_SETTINGCHANGE if wparam == SPI_SETWORKAREA as usize => notify(),
                WM_CLOSE => {
                    // SAFETY: `hwnd` is the watcher window.
                    unsafe {
                        DestroyWindow(hwnd);
                    }
                    return 0;
                }
                WM_DESTROY => {
                    // SAFETY: ends the message loop on this thread.
                    unsafe {
                        PostQuitMessage(0);
                    }
                    return 0;
                }
                _ => {}
            }

            // SAFETY: default handling for all other messages.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }));
        match outcome {
            Ok(result) => result,
            Err(_) => {
                tracing::error!("monitors: window procedure panicked");
                0
            }
        }
    }

    fn notify() {
        WATCHER_CONTEXT.with(|slot| {
            if let Ok(context) = slot.try_borrow()
                && let Some(context) = context.as_ref()
            {
                let _ = context.tx.send(());
                (context.wake)();
            }
        });
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub unsafe fn list() -> Vec<MonitorInfo> {
        let mut monitors: Vec<MonitorInfo> = Vec::new();
        // SAFETY: `monitor_callback` writes to `monitors` through the pointer
        // below; it is not moved or dropped while enumeration runs.
        unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(monitor_callback),
                &mut monitors as *mut Vec<MonitorInfo> as LPARAM,
            );
        }
        monitors.sort_by(|a, b| {
            b.primary
                .cmp(&a.primary)
                .then(a.x.cmp(&b.x))
                .then(a.y.cmp(&b.y))
                .then(a.id.cmp(&b.id))
        });

        let friendly_names = display_names();
        for monitor in &mut monitors {
            if let Some(name) = friendly_names.get(monitor.id.as_str()) {
                monitor.name = name.clone();
            }
        }
        for (index, monitor) in monitors.iter_mut().enumerate() {
            if monitor.name.is_empty() {
                monitor.name = fallback_name(monitor.id.as_str(), index);
            }
        }
        monitors
    }

    /// EDID-derived monitor names from DisplayConfig. This is what Windows
    /// shows in Display Settings; without it GDI often reports a generic name.
    fn display_names() -> HashMap<String, String> {
        let mut names = HashMap::new();
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        // SAFETY: standard DisplayConfig query; pointers are valid for the call.
        let status = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if status != ERROR_SUCCESS || path_count == 0 {
            return names;
        }

        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![
            windows_sys::Win32::Devices::Display::DISPLAYCONFIG_MODE_INFO::default(
            );
            mode_count as usize
        ];
        // SAFETY: the arrays match the sizes reported above.
        let status = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return names;
        }

        for path in paths.iter().take(path_count as usize) {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            source.header.adapterId = path.sourceInfo.adapterId;
            source.header.id = path.sourceInfo.id;
            // SAFETY: header describes the source-name request.
            if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != 0 {
                continue;
            }

            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            target.header.adapterId = path.targetInfo.adapterId;
            target.header.id = path.targetInfo.id;
            // SAFETY: header describes the target-name request.
            if unsafe { DisplayConfigGetDeviceInfo(&mut target.header) } != 0 {
                continue;
            }

            let gdi_name = wide_to_string(&source.viewGdiDeviceName);
            let friendly = wide_to_string(&target.monitorFriendlyDeviceName);
            if !gdi_name.is_empty() && !friendly.is_empty() {
                names.insert(gdi_name, friendly.trim().to_owned());
            }
        }

        names
    }

    unsafe extern "system" fn monitor_callback(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _clip: *mut RECT,
        data: LPARAM,
    ) -> windows_sys::core::BOOL {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `data` points to the Vec created in `list`.
            let monitors = unsafe { &mut *(data as *mut Vec<MonitorInfo>) };

            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            // SAFETY: the pointer is valid and `cbSize` describes MONITORINFOEXW.
            if unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo) } == 0 {
                return 1;
            }

            let rect = info.monitorInfo.rcMonitor;
            let device_name = wide_to_string(&info.szDevice);
            let name = friendly_name(&info.szDevice).unwrap_or_default();
            let refresh_hz = refresh_rate(&info.szDevice);
            let dpi = monitor_dpi(hmonitor);

            monitors.push(MonitorInfo {
                id: MonitorId::new(device_name),
                name,
                width: rect.right.saturating_sub(rect.left),
                height: rect.bottom.saturating_sub(rect.top),
                refresh_hz,
                dpi,
                x: rect.left,
                y: rect.top,
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            });

            1
        }));
        match outcome {
            Ok(result) => result,
            Err(_) => {
                tracing::error!("monitors: monitor enumeration callback panicked");
                1
            }
        }
    }

    fn friendly_name(device: &[u16]) -> Option<String> {
        let mut display = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: `device` is a NUL-terminated device name from MONITORINFOEXW.
        let ok = unsafe {
            EnumDisplayDevicesW(
                device.as_ptr(),
                0,
                &mut display,
                EDD_GET_DEVICE_INTERFACE_NAME,
            )
        };
        if ok == 0 {
            return None;
        }

        let name = wide_to_string(&display.DeviceString);
        if name.is_empty() || name.eq_ignore_ascii_case("Generic PnP Monitor") {
            None
        } else {
            Some(name)
        }
    }

    fn refresh_rate(device: &[u16]) -> u32 {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: `device` is NUL-terminated and `mode.dmSize` is initialized.
        let ok = unsafe { EnumDisplaySettingsW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) };
        if ok == 0 { 0 } else { mode.dmDisplayFrequency }
    }

    fn monitor_dpi(hmonitor: HMONITOR) -> u32 {
        let mut x = 96u32;
        let mut y = 96u32;
        // SAFETY: `hmonitor` is valid for the duration of the callback.
        let result = unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
        if result == S_OK { x.max(96) } else { 96 }
    }

    fn wide_to_string(value: &[u16]) -> String {
        let end = value
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(value.len());
        String::from_utf16_lossy(&value[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(id: &str, x: i32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id: cdo_core::ids::MonitorId::new(id),
            name: id.to_owned(),
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            dpi: 96,
            x,
            y: 0,
            primary,
        }
    }

    #[test]
    fn label_includes_resolution_and_refresh() {
        let info = monitor("\\\\.\\DISPLAY1", 0, true);
        assert_eq!(info.label(), "\\\\.\\DISPLAY1 (1920×1080 · 60 Hz)");
    }

    #[cfg(windows)]
    #[test]
    fn fallback_name_uses_windows_display_number() {
        assert_eq!(fallback_name(r"\\.\DISPLAY2", 0), "Display 2");
        assert_eq!(fallback_name("unknown", 1), "Display 2");
    }
}
