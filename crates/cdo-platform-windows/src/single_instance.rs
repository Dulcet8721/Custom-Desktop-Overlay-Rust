#![allow(unsafe_code)]
//! Single-instance guard and activation bridge.
//!
//! The first instance owns a named mutex and a hidden listener window on a
//! dedicated thread. Later launches see the mutex, post a message to that
//! listener window and exit; the primary instance receives
//! [`InstanceEvent::ShowSettings`] and restores its settings window. On other
//! platforms `start` is a no-op that always returns a primary guard.

pub use cdo_platform::InstanceEvent;

pub enum InstanceStart {
    Primary {
        guard: InstanceGuard,
        listener: Option<InstanceListener>,
    },
    Existing,
}

pub struct InstanceGuard {
    #[cfg(windows)]
    #[allow(dead_code)] // Held for its Drop (closes the named mutex handle).
    mutex: Option<win::MutexHandle>,
}

pub struct InstanceListener {
    #[cfg(windows)]
    inner: win::ListenerHandle,
    #[cfg(not(windows))]
    _private: (),
}

impl InstanceListener {
    /// Set the callback that wakes the UI when a later launch signals us.
    pub fn set_wake(&self, wake: Box<dyn Fn() + Send + Sync>) {
        #[cfg(windows)]
        self.inner.set_wake(wake);
        #[cfg(not(windows))]
        let _ = wake;
    }

    /// Drain pending activation events.
    pub fn drain(&self) -> Vec<InstanceEvent> {
        #[cfg(windows)]
        {
            self.inner.drain()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }
}

pub fn start() -> InstanceStart {
    #[cfg(windows)]
    {
        win::start_named(win::MUTEX_NAME, win::LISTENER_CLASS)
    }
    #[cfg(not(windows))]
    {
        InstanceStart::Primary {
            guard: InstanceGuard {},
            listener: None,
        }
    }
}

/// Platform-trait entry point that erases the concrete mutex/listener handles.
pub fn start_for_platform() -> cdo_platform::InstanceStart {
    match start() {
        InstanceStart::Existing => cdo_platform::InstanceStart::Existing,
        InstanceStart::Primary { guard, listener } => cdo_platform::InstanceStart::Primary {
            guard: Box::new(guard),
            listener: listener
                .map(|listener| Box::new(listener) as Box<dyn cdo_platform::InstanceListener>),
        },
    }
}

impl cdo_platform::InstanceGuard for InstanceGuard {}

impl cdo_platform::InstanceListener for InstanceListener {
    fn set_wake(&self, wake: cdo_platform::Wake) {
        InstanceListener::set_wake(self, wake);
    }

    fn drain(&self) -> Vec<InstanceEvent> {
        InstanceListener::drain(self)
    }
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
        WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
        PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WM_APP,
        WM_CLOSE, WM_DESTROY, WNDCLASSW, WS_POPUP,
    };
    use windows::core::PCWSTR;

    use super::{InstanceEvent, InstanceGuard, InstanceListener, InstanceStart};

    pub(super) const MUTEX_NAME: &str = "Local\\CustomDesktopOverlayRustSingleInstance";
    pub(super) const LISTENER_CLASS: &str = "CDO_InstanceListener";
    const WM_APP_SHOW_SETTINGS: u32 = WM_APP + 1;

    struct Shared {
        wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        events: Mutex<Sender<InstanceEvent>>,
    }

    impl Shared {
        fn signal(&self) {
            if let Ok(events) = self.events.lock() {
                let _ = events.send(InstanceEvent::ShowSettings);
            }
            let wake = self.wake.lock().ok().and_then(|wake| wake.clone());
            if let Some(wake) = wake {
                wake();
            }
        }
    }

    thread_local! {
        static LISTENER: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
    }

    pub(super) struct MutexHandle(pub(super) HANDLE);

    impl Drop for MutexHandle {
        fn drop(&mut self) {
            // SAFETY: handle was returned by CreateMutexW and owned by us.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    pub(super) struct ListenerHandle {
        hwnd: isize,
        shared: Arc<Shared>,
        rx: Receiver<InstanceEvent>,
        thread: Option<JoinHandle<()>>,
    }

    impl ListenerHandle {
        fn start(class_name: &str) -> Option<Self> {
            let (event_tx, rx) = mpsc::channel();
            let shared = Arc::new(Shared {
                wake: Mutex::new(None),
                events: Mutex::new(event_tx),
            });
            let (ready_tx, ready_rx) = mpsc::channel();
            let thread_shared = Arc::clone(&shared);
            let class_name = class_name.to_owned();
            let thread = std::thread::Builder::new()
                .name("cdo-instance".to_owned())
                .spawn(move || run_thread(thread_shared, &class_name, ready_tx))
                .ok()?;

            match ready_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Some(hwnd)) => Some(Self {
                    hwnd,
                    shared,
                    rx,
                    thread: Some(thread),
                }),
                _ => None,
            }
        }

        pub(super) fn set_wake(&self, wake: Box<dyn Fn() + Send + Sync>) {
            if let Ok(mut slot) = self.shared.wake.lock() {
                *slot = Some(Arc::from(wake));
            }
        }

        pub(super) fn drain(&self) -> Vec<InstanceEvent> {
            self.rx.try_iter().collect()
        }
    }

    impl Drop for ListenerHandle {
        fn drop(&mut self) {
            // SAFETY: PostMessageW is thread-safe; the owner thread joins below.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.hwnd as *mut core::ffi::c_void)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn start_named(mutex_name: &str, class_name: &str) -> InstanceStart {
        let mutex_wide = wide_null(mutex_name);
        // SAFETY: NUL-terminated mutex name; the returned handle is owned by
        // MutexHandle and closed on drop.
        let created = unsafe { CreateMutexW(None, false, PCWSTR::from_raw(mutex_wide.as_ptr())) };
        let handle = match created {
            Ok(handle) => handle,
            Err(error) => {
                tracing::error!("single instance: CreateMutexW failed: {error}");
                return primary(None, class_name);
            }
        };
        // SAFETY: GetLastError is valid immediately after CreateMutexW.
        let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already_running {
            drop(MutexHandle(handle));
            signal_existing(class_name);
            InstanceStart::Existing
        } else {
            primary(Some(MutexHandle(handle)), class_name)
        }
    }

    fn primary(mutex: Option<MutexHandle>, class_name: &str) -> InstanceStart {
        let listener = ListenerHandle::start(class_name).map(|inner| InstanceListener { inner });
        if listener.is_none() {
            tracing::warn!("single instance: could not start the activation listener");
        }
        InstanceStart::Primary {
            guard: InstanceGuard { mutex },
            listener,
        }
    }

    fn signal_existing(class_name: &str) {
        let class_wide = wide_null(class_name);
        // The first instance creates its listener right after the mutex. A
        // launch racing that startup retries briefly before giving up.
        for _ in 0..20 {
            // SAFETY: NUL-terminated class name; returns Err/None when absent.
            let found =
                unsafe { FindWindowW(PCWSTR::from_raw(class_wide.as_ptr()), PCWSTR::null()) };
            if let Ok(hwnd) = found
                && !hwnd.0.is_null()
            {
                // SAFETY: best-effort cross-thread post to the primary's
                // listener window; failure means it is already shutting down.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_SETTINGS, WPARAM(0), LPARAM(0));
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn run_thread(shared: Arc<Shared>, class_name: &str, ready_tx: Sender<Option<isize>>) {
        let class_wide = wide_null(class_name);
        // SAFETY: valid module handle for this executable.
        let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
            let _ = ready_tx.send(None);
            return;
        };
        let instance = HINSTANCE(module.0);
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: PCWSTR::from_raw(class_wide.as_ptr()),
            ..Default::default()
        };
        // SAFETY: fully initialized class structure with a unique class name.
        if unsafe { RegisterClassW(&window_class) } == 0 {
            let _ = ready_tx.send(None);
            return;
        }
        // SAFETY: hidden top-level window on this thread; found by class name
        // from later launches with FindWindowW.
        let created = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(class_wide.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
        };
        let hwnd = match created {
            Ok(hwnd) => hwnd,
            Err(error) => {
                tracing::error!("single instance: CreateWindowExW failed: {error}");
                let _ = ready_tx.send(None);
                return;
            }
        };
        LISTENER.with(|cell| {
            *cell.borrow_mut() = Some(Arc::clone(&shared));
        });
        if ready_tx.send(Some(hwnd.0 as isize)).is_err() {
            LISTENER.with(|cell| {
                cell.borrow_mut().take();
            });
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }

        let mut message = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        loop {
            // SAFETY: standard message loop on the thread owning `hwnd`.
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if result.0 <= 0 {
                break;
            }
            // SAFETY: `message` was read from this thread's queue.
            unsafe {
                let _ = TranslateMessage(&message);
            }
            // SAFETY: `message` belongs to this thread's queue and is dispatched
            // to the listener window procedure.
            unsafe {
                DispatchMessageW(&message);
            }
        }
        LISTENER.with(|cell| {
            cell.borrow_mut().take();
        });
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match message {
                WM_APP_SHOW_SETTINGS => {
                    LISTENER.with(|cell| {
                        let shared = cell.borrow().clone();
                        if let Some(shared) = shared {
                            shared.signal();
                        }
                    });
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    // SAFETY: `hwnd` belongs to this thread.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
                WM_DESTROY => {
                    // SAFETY: ends the message loop on this thread.
                    unsafe {
                        PostQuitMessage(0);
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
            // SAFETY: default handling for all other messages.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }));
        match outcome {
            Ok(result) => result,
            Err(_) => {
                tracing::error!("single instance: window procedure panicked");
                LRESULT(0)
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn unique_names() -> (String, String) {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        (
            format!("Local\\CDO-Test-Mutex-{}-{stamp}", std::process::id()),
            format!("CDO_TestInstance_{}_{stamp}", std::process::id()),
        )
    }

    #[test]
    fn second_launch_signals_primary_listener_and_guard_releases_mutex() {
        let (mutex_name, class_name) = unique_names();
        let InstanceStart::Primary { guard, listener } = win::start_named(&mutex_name, &class_name)
        else {
            panic!("first launch should become primary");
        };
        let listener = listener.expect("listener window");

        assert!(matches!(
            win::start_named(&mutex_name, &class_name),
            InstanceStart::Existing
        ));

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut received = false;
        while Instant::now() < deadline {
            if listener.drain().contains(&InstanceEvent::ShowSettings) {
                received = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(received, "primary listener did not receive ShowSettings");

        drop(listener);
        drop(guard);

        // Once the guard is dropped the named mutex is gone, so a new launch
        // can become primary again. Use a fresh class name because the class
        // stays registered in this process.
        let (_, second_class) = unique_names();
        let start = win::start_named(&mutex_name, &second_class);
        assert!(matches!(start, InstanceStart::Primary { .. }));
    }
}
