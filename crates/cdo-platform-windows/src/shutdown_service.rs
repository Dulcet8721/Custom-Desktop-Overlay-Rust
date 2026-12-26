#![allow(unsafe_code)]
//! Windows session-end and external-close notifications.
//!
//! A window subclass on the main eframe window catches
//! `WM_QUERYENDSESSION`/`WM_ENDSESSION` even while the settings window is
//! hidden in the tray. The termination callback runs synchronously while the
//! OS waits for the shutdown response, so settings are persisted before the
//! process can be ended. The subclass also distinguishes a user close
//! (`WM_SYSCOMMAND SC_CLOSE` while our window is foreground) from an external
//! close (Task Manager "End task", `taskkill` without `/F`, or an OS-issued
//! `WM_CLOSE`).

pub use cdo_platform::ShutdownEvent;

/// Handle to the installed Windows shutdown/session-end handler.
pub struct ShutdownService {
    #[cfg(windows)]
    inner: win::ServiceHandle,
    #[cfg(not(windows))]
    _private: (),
}

impl ShutdownService {
    /// Install the shutdown handler on the main window. `on_termination` is
    /// called synchronously from the window procedure when Windows ends the
    /// session, before the shutdown response is returned.
    pub fn install(
        window: raw_window_handle::RawWindowHandle,
        wake: cdo_platform::Wake,
        on_termination: Box<dyn Fn() + Send + Sync>,
    ) -> Option<Self> {
        #[cfg(windows)]
        {
            win::ServiceHandle::install(window, wake, on_termination).map(|inner| Self { inner })
        }
        #[cfg(not(windows))]
        {
            let _ = (window, wake, on_termination);
            None
        }
    }

    /// Drain queued session-end events.
    pub fn drain(&self) -> Vec<ShutdownEvent> {
        #[cfg(windows)]
        {
            self.inner.drain()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// Return true once after an external close request was detected.
    pub fn take_external_close(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.take_external_close()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

impl cdo_platform::ShutdownService for ShutdownService {
    fn drain(&self) -> Vec<ShutdownEvent> {
        ShutdownService::drain(self)
    }

    fn take_external_close(&self) -> bool {
        ShutdownService::take_external_close(self)
    }
}

/// Report an external `WM_CLOSE` received by any of the process's helper
/// top-level windows (tray, overlay, watchers) and route it to the installed
/// shutdown handler.
pub(crate) fn report_external_close() {
    #[cfg(windows)]
    win::report_external_close();
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};

    use cdo_platform::{ShutdownEvent, Wake};
    use raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, SetProcessShutdownParameters,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        ENDSESSION_CLOSEAPP, ENDSESSION_CRITICAL, ENDSESSION_LOGOFF, EnumWindows,
        GetForegroundWindow, GetWindowThreadProcessId, SC_CLOSE, WM_CLOSE, WM_ENDSESSION,
        WM_QUERYENDSESSION, WM_SYSCOMMAND,
    };
    use windows::core::BOOL;

    const SUBCLASS_ID: usize = 0x4344_4F31;
    /// Highest shutdown priority documented for non-system processes.
    const SHUTDOWN_PRIORITY: u32 = 0x3FF;

    struct Shared {
        wake: Arc<dyn Fn() + Send + Sync>,
        on_termination: Arc<dyn Fn() + Send + Sync>,
        events: Mutex<Sender<ShutdownEvent>>,
        /// Set when the window received `WM_SYSCOMMAND SC_CLOSE`, which is
        /// how the title-bar close button, Alt+F4 and the system menu close
        /// the window. Cleared when the following `WM_CLOSE` arrives.
        sysmenu_close: AtomicBool,
        /// Set by a `WM_CLOSE` that was not initiated by the user close UI.
        external_close: AtomicBool,
    }

    impl Shared {
        fn terminate(&self) {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (self.on_termination)();
            }));
            if outcome.is_err() {
                tracing::error!("shutdown: termination callback panicked");
            }
        }

        fn report_external_close(&self) {
            if self.external_close.swap(true, Ordering::AcqRel) {
                return;
            }
            tracing::info!("shutdown: external WM_CLOSE received");
            // Persist immediately before another process can force
            // TerminateProcess after the close request.
            self.terminate();
            if let Ok(events) = self.events.lock() {
                let _ = events.send(ShutdownEvent::ExternalClose);
            }
            (self.wake)();
        }
    }

    struct Active {
        hwnds: Vec<isize>,
        shared: Arc<Shared>,
    }

    /// At most one eframe root window exists per process; the registry keeps
    /// the callback state alive for the subclass procedure without storing a
    /// raw pointer in the window.
    static SUBCLASS: Mutex<Option<Active>> = Mutex::new(None);

    pub(super) struct ServiceHandle {
        hwnds: Vec<isize>,
        shared: Arc<Shared>,
        rx: Receiver<ShutdownEvent>,
    }

    impl ServiceHandle {
        pub(super) fn install(
            window: RawWindowHandle,
            wake: Wake,
            on_termination: Box<dyn Fn() + Send + Sync>,
        ) -> Option<Self> {
            let RawWindowHandle::Win32(handle) = window else {
                tracing::warn!("shutdown: unsupported window handle");
                return None;
            };
            let hwnd = HWND(handle.hwnd.get() as *mut c_void);
            let hwnd_key = hwnd.0 as isize;

            // SAFETY: adjusts only this process's shutdown priority; 0x3FF is
            // the documented maximum for applications and flags is zero.
            if let Err(error) = unsafe { SetProcessShutdownParameters(SHUTDOWN_PRIORITY, 0) } {
                tracing::warn!("shutdown: SetProcessShutdownParameters failed: {error}");
            }

            let (event_tx, rx) = mpsc::channel();
            let shared = Arc::new(Shared {
                wake: Arc::from(wake),
                on_termination: Arc::from(on_termination),
                events: Mutex::new(event_tx),
                sysmenu_close: AtomicBool::new(false),
                external_close: AtomicBool::new(false),
            });

            // Also subclass the UI thread's other existing top-level windows
            // (notably winit's hidden event-target window). External close
            // tools pick windows in enumeration order and may target one of
            // them; without this the window would be destroyed instead of
            // routing the close request to the application. Helper windows
            // on their own threads report external closes from their window
            // procedures instead.
            let mut targets = top_level_windows_of_current_thread();
            if !targets.contains(&hwnd_key) {
                targets.push(hwnd_key);
            }
            {
                let Ok(mut active) = SUBCLASS.lock() else {
                    tracing::warn!("shutdown: window subclass registry is poisoned");
                    return None;
                };
                if active.is_some() {
                    tracing::warn!("shutdown: a shutdown handler is already installed");
                    return None;
                }
                *active = Some(Active {
                    hwnds: targets.clone(),
                    shared: Arc::clone(&shared),
                });
            }

            let mut installed_hwnds = Vec::with_capacity(targets.len());
            let mut main_installed = false;
            for target in targets {
                let target_hwnd = HWND(target as *mut c_void);
                // SAFETY: `target` is a live top-level window of this process
                // obtained from EnumWindows (or the eframe window handle);
                // `subclass_proc` has static lifetime and the callback state
                // is looked up in `SUBCLASS`, not in `dwRefData`.
                let installed =
                    unsafe { SetWindowSubclass(target_hwnd, Some(subclass_proc), SUBCLASS_ID, 0) };
                if installed.as_bool() {
                    if target == hwnd_key {
                        main_installed = true;
                    }
                    installed_hwnds.push(target);
                } else if target == hwnd_key {
                    tracing::warn!("shutdown: SetWindowSubclass failed on the main window");
                } else {
                    tracing::debug!(
                        hwnd = target,
                        "shutdown: could not subclass auxiliary window"
                    );
                }
            }
            if !main_installed {
                for target in &installed_hwnds {
                    let target_hwnd = HWND(*target as *mut c_void);
                    // SAFETY: removes the subclass installed in this loop.
                    unsafe {
                        let _ = RemoveWindowSubclass(target_hwnd, Some(subclass_proc), SUBCLASS_ID);
                    }
                }
                if let Ok(mut active) = SUBCLASS.lock() {
                    *active = None;
                }
                return None;
            }
            if let Ok(mut active) = SUBCLASS.lock()
                && let Some(entry) = active.as_mut()
                && Arc::ptr_eq(&entry.shared, &shared)
            {
                entry.hwnds.clone_from(&installed_hwnds);
            }

            Some(Self {
                hwnds: installed_hwnds,
                shared,
                rx,
            })
        }

        pub(super) fn drain(&self) -> Vec<ShutdownEvent> {
            self.rx.try_iter().collect()
        }

        pub(super) fn take_external_close(&self) -> bool {
            self.shared.external_close.swap(false, Ordering::AcqRel)
        }
    }

    impl Drop for ServiceHandle {
        fn drop(&mut self) {
            for &target in &self.hwnds {
                let hwnd = HWND(target as *mut c_void);
                // SAFETY: removes the exact subclass proc/id pair installed
                // above on the UI thread; failure just means the window is
                // already gone.
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
                }
            }
            if let Ok(mut active) = SUBCLASS.lock()
                && active
                    .as_ref()
                    .is_some_and(|entry| Arc::ptr_eq(&entry.shared, &self.shared))
            {
                *active = None;
            }
        }
    }

    fn top_level_windows_of_current_thread() -> Vec<isize> {
        let mut found: Vec<isize> = Vec::new();
        // SAFETY: EnumWindows invokes the callback synchronously and the
        // pointer to `found` remains valid for the duration of the call.
        let _ = unsafe {
            EnumWindows(
                Some(enum_current_thread_window),
                LPARAM((&mut found as *mut Vec<isize>) as isize),
            )
        };
        found
    }

    unsafe extern "system" fn enum_current_thread_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `hwnd` is a window handle supplied by EnumWindows; the
        // process-id out-pointer is not needed.
        let owner_thread = unsafe { GetWindowThreadProcessId(hwnd, None) };
        // SAFETY: GetCurrentThreadId has no preconditions.
        if owner_thread == unsafe { GetCurrentThreadId() } {
            // SAFETY: `lparam` points to the `found` vector owned by
            // top_level_windows_of_current_thread for the duration of
            // EnumWindows.
            let found = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
            found.push(hwnd.0 as isize);
        }
        BOOL(1)
    }

    fn shared_for_any() -> Option<Arc<Shared>> {
        let active = SUBCLASS.lock().ok()?;
        active.as_ref().map(|entry| Arc::clone(&entry.shared))
    }

    fn current_shared(hwnd: HWND) -> Option<Arc<Shared>> {
        let active = SUBCLASS.lock().ok()?;
        let entry = active.as_ref()?;
        entry
            .hwnds
            .contains(&(hwnd.0 as isize))
            .then(|| Arc::clone(&entry.shared))
    }

    pub(super) fn report_external_close() {
        if let Some(shared) = shared_for_any() {
            shared.report_external_close();
        }
    }

    /// True when the foreground window belongs to this process, which is the
    /// case for a user clicking the title-bar close button, pressing Alt+F4
    /// or using the system menu. Task Manager sends `WM_SYSCOMMAND SC_CLOSE`
    /// while its own window is foreground; a background window must not be
    /// mistaken for the user close UI.
    fn foreground_is_our_process() -> bool {
        // SAFETY: plain query of the current foreground window.
        let foreground = unsafe { GetForegroundWindow() };
        if foreground.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        // SAFETY: valid window handle and out-pointer.
        unsafe {
            GetWindowThreadProcessId(foreground, Some(&mut pid));
        }
        // SAFETY: GetCurrentProcessId has no preconditions.
        pid != 0 && pid == unsafe { GetCurrentProcessId() }
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uidsubclass: usize,
        _dwrefdata: usize,
    ) -> LRESULT {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(shared) = current_shared(hwnd) else {
                // SAFETY: forwards an unhandled message to the next window
                // procedure on this live window.
                return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
            };
            match message {
                WM_QUERYENDSESSION => {
                    shared.terminate();
                    let flags = lparam.0 as u32;
                    tracing::info!(
                        flags,
                        close_app = flags & ENDSESSION_CLOSEAPP != 0,
                        critical = flags & ENDSESSION_CRITICAL != 0,
                        logoff = flags & ENDSESSION_LOGOFF != 0,
                        "shutdown: WM_QUERYENDSESSION received; settings saved"
                    );
                    LRESULT(1)
                }
                WM_ENDSESSION => {
                    if wparam.0 != 0 {
                        shared.terminate();
                        let flags = lparam.0 as u32;
                        tracing::info!(
                            flags,
                            close_app = flags & ENDSESSION_CLOSEAPP != 0,
                            critical = flags & ENDSESSION_CRITICAL != 0,
                            logoff = flags & ENDSESSION_LOGOFF != 0,
                            "shutdown: WM_ENDSESSION confirmed; closing"
                        );
                        if let Ok(events) = shared.events.lock() {
                            let _ = events.send(ShutdownEvent::SessionEnding);
                        }
                        (shared.wake)();
                    }
                    LRESULT(0)
                }
                WM_SYSCOMMAND => {
                    if wparam.0 & 0xFFF0 == SC_CLOSE as usize {
                        if foreground_is_our_process() {
                            shared.sysmenu_close.store(true, Ordering::Release);
                        } else {
                            // Task Manager's "End task" sends SC_CLOSE to the
                            // selected window while Task Manager is
                            // foreground. Treat it as an external close and
                            // swallow it so no WM_CLOSE is generated and the
                            // app saves + exits instead of hiding to tray.
                            shared.report_external_close();
                            return LRESULT(0);
                        }
                    }
                    // SAFETY: forwards the system command to the next window
                    // procedure on this live window.
                    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
                }
                WM_CLOSE => {
                    if shared.sysmenu_close.swap(false, Ordering::AcqRel) {
                        // User close (title-bar X / Alt+F4 / system menu):
                        // forward to winit so the app hides to the tray.
                        // SAFETY: forwards the close request to the next window
                        // procedure on this live window.
                        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
                    } else {
                        // External close: remember it, persist immediately and
                        // swallow the message so neither winit's own window
                        // nor its internal event-target window is destroyed;
                        // the queue event closes the app through its normal
                        // exit path.
                        shared.report_external_close();
                        LRESULT(0)
                    }
                }
                _ => {
                    // SAFETY: forwards an unhandled message to the next window
                    // procedure on this live window.
                    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
                }
            }
        }));
        match outcome {
            Ok(result) => result,
            Err(_) => {
                tracing::error!("shutdown: window procedure panicked");
                if message == WM_QUERYENDSESSION {
                    LRESULT(1)
                } else {
                    LRESULT(0)
                }
            }
        }
    }
}
