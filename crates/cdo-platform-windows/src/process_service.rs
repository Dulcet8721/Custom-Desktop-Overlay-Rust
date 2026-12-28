#![allow(unsafe_code)]
//! Event-driven foreground-process watcher and window-process picker.
//!
//! Windows delivers `EVENT_SYSTEM_FOREGROUND` through `SetWinEventHook`
//! (`WINEVENT_OUTOFCONTEXT`), so no timer polls the foreground window: the
//! hook thread stays blocked in its message loop until the system reports a
//! focus change, resolves the executable name immediately and sends one
//! [`ProcessEvent`] to the UI.
//!
//! [`WindowWatcher`] uses a second, temporary WinEventHook for window
//! create/destroy/show/hide events while the process picker is open, so the
//! picker updates from system events instead of polling. Non-Windows builds
//! get stubs.

pub use cdo_platform::{IconRgba, ProcessChoice, ProcessEvent};

pub struct ProcessWatcher {
    #[cfg(windows)]
    inner: win::ServiceHandle,
}

impl ProcessWatcher {
    /// Start the hidden WinEventHook thread. `wake` requests a UI repaint
    /// after a foreground event is queued.
    pub fn start(wake: Box<dyn Fn() + Send + Sync>) -> Option<Self> {
        #[cfg(windows)]
        {
            win::ServiceHandle::start(wake).map(|inner| Self { inner })
        }
        #[cfg(not(windows))]
        {
            let _ = wake;
            None
        }
    }

    /// Drain pending foreground events.
    pub fn drain(&self) -> Vec<ProcessEvent> {
        #[cfg(windows)]
        {
            self.inner.drain()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// Ask the hook thread to evaluate the current foreground process once
    /// (used after UI edits that affect switching; not a periodic poll).
    pub fn refresh(&self) {
        #[cfg(windows)]
        self.inner.refresh();
        #[cfg(not(windows))]
        {}
    }
}

/// Temporary window open/close/hide/show listener used while the process
/// picker is visible. Dropping it unhooks and stops the listener thread.
pub struct WindowWatcher {
    #[cfg(windows)]
    inner: win::WindowWatcherHandle,
}

impl WindowWatcher {
    pub fn start(wake: Box<dyn Fn() + Send + Sync>) -> Option<Self> {
        #[cfg(windows)]
        {
            win::WindowWatcherHandle::start(wake).map(|inner| Self { inner })
        }
        #[cfg(not(windows))]
        {
            let _ = wake;
            None
        }
    }

    /// Returns true when at least one relevant top-level window event arrived
    /// since the last call.
    pub fn changed(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.changed()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

/// Lower-case executable name of the current foreground window, ignoring
/// this process itself.
pub fn foreground_process() -> Option<String> {
    #[cfg(windows)]
    {
        win::foreground_process_name()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Enumerate visible top-level windows with a title and return one entry per
/// executable (first window title and executable icon kept), sorted by
/// executable name. Cloaked/tool/no-activate windows are filtered out.
pub fn list_window_processes() -> Vec<ProcessChoice> {
    #[cfg(windows)]
    {
        win::list_window_processes()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

impl cdo_platform::ProcessWatcher for ProcessWatcher {
    fn drain(&self) -> Vec<ProcessEvent> {
        ProcessWatcher::drain(self)
    }

    fn refresh(&self) {
        ProcessWatcher::refresh(self);
    }
}

impl cdo_platform::WindowWatcher for WindowWatcher {
    fn changed(&self) -> bool {
        WindowWatcher::changed(self)
    }
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::JoinHandle;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use windows::Win32::Foundation::{CloseHandle, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, HGDIOBJ, ReleaseDC,
    };
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW,
        EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW,
        EVENT_SYSTEM_FOREGROUND, EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor,
        GetForegroundWindow, GetIconInfo, GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, HICON, ICONINFO, IsWindowVisible, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, UnregisterClassW,
        WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT, WM_APP, WM_CLOSE, WM_DESTROY, WNDCLASSW,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::{BOOL, PCWSTR, PWSTR};

    use super::{IconRgba, ProcessChoice, ProcessEvent};
    use cdo_core::profile_switch::normalize_process_name;

    const WM_APP_REFRESH: u32 = WM_APP + 1;
    const WM_APP_SHUTDOWN: u32 = WM_APP + 2;

    struct Shared {
        wake: Arc<dyn Fn() + Send + Sync>,
    }

    struct ThreadState {
        shared: Arc<Shared>,
        events: Sender<ProcessEvent>,
    }

    thread_local! {
        static PROCESS_STATE: RefCell<Option<ThreadState>> = const { RefCell::new(None) };
    }

    pub(super) struct ServiceHandle {
        hwnd: HWND,
        rx: Receiver<ProcessEvent>,
        thread: Option<JoinHandle<()>>,
    }

    // SAFETY: `hwnd` is only passed to thread-safe `PostMessageW` calls and is
    // joined before the owning thread exits in Drop.
    unsafe impl Send for ServiceHandle {}

    impl ServiceHandle {
        pub(super) fn start(wake: Box<dyn Fn() + Send + Sync>) -> Option<Self> {
            let shared = Arc::new(Shared {
                wake: Arc::from(wake),
            });
            let (event_tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let (ack_tx, ack_rx) = mpsc::channel::<()>();
            let thread = std::thread::Builder::new()
                .name("cdo-process".to_owned())
                .spawn(move || run_thread(shared, event_tx, ready_tx, ack_rx))
                .ok()?;
            match ready_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Some(hwnd)) => {
                    ack_tx.send(()).ok()?;
                    Some(Self {
                        hwnd: HWND(hwnd as *mut c_void),
                        rx,
                        thread: Some(thread),
                    })
                }
                _ => None,
            }
        }

        pub(super) fn drain(&self) -> Vec<ProcessEvent> {
            self.rx.try_iter().collect()
        }

        pub(super) fn refresh(&self) {
            // SAFETY: PostMessageW is thread-safe and `hwnd` stays valid until
            // Drop posts WM_APP_SHUTDOWN and joins the owner thread.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
    }

    impl Drop for ServiceHandle {
        fn drop(&mut self) {
            // SAFETY: PostMessageW is thread-safe and `hwnd` belongs to the
            // thread joined below.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn process_info_by_pid(pid: u32) -> Option<(String, String)> {
        // SAFETY: plain query with a process id obtained from Windows.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buffer = vec![0u16; 2048];
        let mut len = buffer.len() as u32;
        // SAFETY: handle is valid until CloseHandle below; buffer and length
        // out-pointers are valid.
        let result = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut len,
            )
        };
        // SAFETY: closes the handle opened above exactly once.
        unsafe {
            let _ = CloseHandle(handle);
        }
        result.ok()?;
        let len = (len as usize).min(buffer.len());
        let path = String::from_utf16_lossy(&buffer[..len]);
        let exe = normalize_process_name(&path)?;
        Some((exe, path))
    }

    fn process_name_for_window(hwnd: HWND) -> Option<String> {
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        // SAFETY: valid window handle and out-pointer.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        // SAFETY: no preconditions.
        if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
            return None;
        }
        process_info_by_pid(pid).map(|(exe, _)| exe)
    }

    pub(super) fn foreground_process_name() -> Option<String> {
        // SAFETY: plain query of the current foreground window.
        let hwnd = unsafe { GetForegroundWindow() };
        process_name_for_window(hwnd)
    }

    /// Resolve the process from the window that generated the foreground
    /// event. `GetForegroundWindow` can still return the previous window (or
    /// null) while a slow-starting game is switching display mode, so the
    /// event's own hwnd is authoritative; fall back to the current foreground
    /// only when that window is already gone or belongs to this process.
    fn event_foreground_process_name(event_hwnd: HWND) -> Option<String> {
        if let Some(exe) = process_name_for_window(event_hwnd) {
            return Some(exe);
        }
        // SAFETY: plain query of the current foreground window.
        let current = unsafe { GetForegroundWindow() };
        if current.0 != event_hwnd.0 {
            process_name_for_window(current)
        } else {
            None
        }
    }

    fn emit_foreground_name(exe: Option<String>) {
        let Some(exe) = exe else {
            return;
        };
        let wake = PROCESS_STATE.with(|cell| {
            let borrow = cell.borrow();
            let state = borrow.as_ref()?;
            let _ = state.events.send(ProcessEvent::Foreground { exe });
            Some(Arc::clone(&state.shared.wake))
        });
        if let Some(wake) = wake {
            wake();
        }
    }

    fn emit_current_foreground() {
        emit_foreground_name(foreground_process_name());
    }

    unsafe extern "system" fn win_event_proc(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        let outcome = std::panic::catch_unwind(|| {
            if event == EVENT_SYSTEM_FOREGROUND && id_object == 0 && id_child == 0 {
                emit_foreground_name(event_foreground_process_name(hwnd));
            }
        });
        if outcome.is_err() {
            tracing::error!("process watcher: foreground hook callback panicked");
        }
    }

    fn run_thread(
        shared: Arc<Shared>,
        events: Sender<ProcessEvent>,
        ready_tx: Sender<Option<isize>>,
        ack_rx: Receiver<()>,
    ) {
        let class_name = format!("CDO_ProcessWatcher-{}", std::process::id());
        let class_wide = wide_null(&class_name);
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
        // SAFETY: hidden top-level popup on this thread; it only pumps the
        // WinEventHook queue and refresh messages.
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
                tracing::error!("process watcher: CreateWindowExW failed: {error}");
                let _ = ready_tx.send(None);
                return;
            }
        };

        // SAFETY: OUTOFCONTEXT delivers events to this thread's message loop;
        // own-process windows are filtered after resolving the foreground pid.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.0.is_null() {
            tracing::error!("process watcher: SetWinEventHook failed");
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            let _ = ready_tx.send(None);
            return;
        }

        PROCESS_STATE.with(|cell| {
            *cell.borrow_mut() = Some(ThreadState { shared, events });
        });
        if ready_tx.send(Some(hwnd.0 as isize)).is_err() || ack_rx.recv().is_err() {
            // SAFETY: hook was installed on this thread; remove before exit.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
            PROCESS_STATE.with(|cell| {
                cell.borrow_mut().take();
            });
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }

        let mut message = MSG::default();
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
            // to its target window procedure.
            unsafe {
                DispatchMessageW(&message);
            }
        }

        // SAFETY: hook was installed on this thread; remove it before exit.
        unsafe {
            let _ = UnhookWinEvent(hook);
        }
        PROCESS_STATE.with(|cell| {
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
                WM_APP_REFRESH => {
                    emit_current_foreground();
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    crate::shutdown_service::report_external_close();
                    return LRESULT(0);
                }
                WM_APP_SHUTDOWN => {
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
                tracing::error!("process watcher: window procedure panicked");
                LRESULT(0)
            }
        }
    }

    // ---------------------------------------------------------------------
    // Temporary window open/close listener for the process picker.
    // ---------------------------------------------------------------------

    pub(super) struct WindowWatcherHandle {
        hwnd: HWND,
        rx: Receiver<()>,
        thread: Option<JoinHandle<()>>,
    }

    // SAFETY: `hwnd` is only passed to thread-safe `PostMessageW` calls and is
    // joined before the owning thread exits in Drop.
    unsafe impl Send for WindowWatcherHandle {}

    struct WindowWatchState {
        events: Sender<()>,
        wake: Arc<dyn Fn() + Send + Sync>,
    }

    thread_local! {
        static WINDOW_WATCH_STATE: RefCell<Option<WindowWatchState>> = const { RefCell::new(None) };
    }

    impl WindowWatcherHandle {
        pub(super) fn start(wake: Box<dyn Fn() + Send + Sync>) -> Option<Self> {
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let (ack_tx, ack_rx) = mpsc::channel::<()>();
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::from(wake);
            let thread = std::thread::Builder::new()
                .name("cdo-window-events".to_owned())
                .spawn(move || run_window_watch_thread(tx, wake, ready_tx, ack_rx))
                .ok()?;
            match ready_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Some(hwnd)) => {
                    ack_tx.send(()).ok()?;
                    Some(Self {
                        hwnd: HWND(hwnd as *mut c_void),
                        rx,
                        thread: Some(thread),
                    })
                }
                _ => None,
            }
        }

        pub(super) fn changed(&self) -> bool {
            let mut changed = false;
            while self.rx.try_recv().is_ok() {
                changed = true;
            }
            changed
        }
    }

    impl Drop for WindowWatcherHandle {
        fn drop(&mut self) {
            // SAFETY: PostMessageW is thread-safe and `hwnd` belongs to the
            // thread joined below.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn emit_window_changed() {
        let state = WINDOW_WATCH_STATE.with(|cell| {
            let borrow = cell.borrow();
            let state = borrow.as_ref()?;
            let _ = state.events.send(());
            Some(Arc::clone(&state.wake))
        });
        if let Some(wake) = state {
            wake();
        }
    }

    unsafe extern "system" fn object_event_proc(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        let outcome = std::panic::catch_unwind(|| {
            if id_object != 0 || id_child != 0 || hwnd.0.is_null() {
                return;
            }
            if !matches!(
                event,
                EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE
            ) {
                return;
            }
            if event == EVENT_OBJECT_DESTROY {
                // Out-of-context destroy notifications can arrive after the
                // window is gone, so GetAncestor would return null; emit
                // directly instead of dropping the event.
                emit_window_changed();
                return;
            }
            // Only top-level window objects matter for the process list.
            // SAFETY: plain ancestor query on a valid window handle.
            let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
            if root == hwnd {
                emit_window_changed();
            }
        });
        if outcome.is_err() {
            tracing::error!("window watcher: object hook callback panicked");
        }
    }

    fn run_window_watch_thread(
        events: Sender<()>,
        wake: Arc<dyn Fn() + Send + Sync>,
        ready_tx: Sender<Option<isize>>,
        ack_rx: Receiver<()>,
    ) {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let class_name = format!("CDO_WindowWatcher-{}-{stamp}", std::process::id());
        let class_wide = wide_null(&class_name);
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
        // SAFETY: hidden top-level popup on this thread for the hook queue.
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
                tracing::error!("window watcher: CreateWindowExW failed: {error}");
                let _ = ready_tx.send(None);
                // SAFETY: class was registered on this thread above.
                unsafe {
                    let _ = UnregisterClassW(PCWSTR::from_raw(class_wide.as_ptr()), Some(instance));
                }
                return;
            }
        };

        // SAFETY: temporary OUTOFCONTEXT object hook; only top-level window
        // create/destroy/show/hide events pass the callback filter.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_CREATE,
                EVENT_OBJECT_HIDE,
                None,
                Some(object_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.0.is_null() {
            tracing::error!("window watcher: SetWinEventHook failed");
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            // SAFETY: class was registered on this thread above.
            unsafe {
                let _ = UnregisterClassW(PCWSTR::from_raw(class_wide.as_ptr()), Some(instance));
            }
            let _ = ready_tx.send(None);
            return;
        }
        WINDOW_WATCH_STATE.with(|cell| {
            *cell.borrow_mut() = Some(WindowWatchState { events, wake });
        });
        if ready_tx.send(Some(hwnd.0 as isize)).is_err() || ack_rx.recv().is_err() {
            // SAFETY: hook was installed on this thread; remove before exit.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
            WINDOW_WATCH_STATE.with(|cell| {
                cell.borrow_mut().take();
            });
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            // SAFETY: class was registered on this thread above.
            unsafe {
                let _ = UnregisterClassW(PCWSTR::from_raw(class_wide.as_ptr()), Some(instance));
            }
            return;
        }

        let mut message = MSG::default();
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
            // to its target window procedure.
            unsafe {
                DispatchMessageW(&message);
            }
        }
        // SAFETY: hook was installed on this thread; remove it before exit.
        unsafe {
            let _ = UnhookWinEvent(hook);
        }
        WINDOW_WATCH_STATE.with(|cell| {
            cell.borrow_mut().take();
        });
        // SAFETY: class was registered on this thread and its window is gone
        // (WM_APP_SHUTDOWN destroyed it before quitting the message loop).
        unsafe {
            let _ = UnregisterClassW(PCWSTR::from_raw(class_wide.as_ptr()), Some(instance));
        }
    }

    // ---------------------------------------------------------------------
    // Process listing with icons.
    // ---------------------------------------------------------------------

    struct RawWindow {
        exe: String,
        path: String,
        title: String,
    }

    struct EnumContext {
        own_pid: u32,
        windows: Vec<RawWindow>,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: lparam is the Context pointer provided by EnumWindows
            // for the duration of this call.
            let ctx = unsafe { &mut *(lparam.0 as *mut EnumContext) };
            // SAFETY: plain window queries.
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                return;
            }
            // SAFETY: plain window style query.
            let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            let hidden_style = (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
            if ex_style & hidden_style != 0 {
                return;
            }
            // Cloaked UWP/background windows (e.g. TextInputHost) are visible
            // in the window tree but cannot be focused by the user.
            let mut cloaked = 0u32;
            // SAFETY: valid window handle and out-pointer.
            let cloak_query = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED,
                    (&mut cloaked as *mut u32).cast::<c_void>(),
                    size_of::<u32>() as u32,
                )
            };
            if cloak_query.is_ok() && cloaked != 0 {
                return;
            }
            // SAFETY: plain text-length query.
            let title_len = unsafe { GetWindowTextLengthW(hwnd) };
            if title_len <= 0 {
                return;
            }
            let mut title_buf = vec![0u16; title_len as usize + 1];
            // SAFETY: buffer is valid for the given length.
            let copied = unsafe { GetWindowTextW(hwnd, &mut title_buf) };
            if copied <= 0 {
                return;
            }
            let title = String::from_utf16_lossy(&title_buf[..copied as usize]);
            let mut pid = 0u32;
            // SAFETY: valid window handle and out-pointer.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid == 0 || pid == ctx.own_pid {
                return;
            }
            if let Some((exe, path)) = process_info_by_pid(pid) {
                ctx.windows.push(RawWindow { exe, path, title });
            }
        }));
        if outcome.is_err() {
            tracing::error!("process list: EnumWindows callback panicked");
        }
        // Keep enumerating even after a bad window; the context stays valid.
        BOOL(1)
    }

    fn icon_to_rgba(icon: HICON) -> Option<IconRgba> {
        if icon.0.is_null() {
            return None;
        }
        let mut info = ICONINFO::default();
        // SAFETY: valid icon handle and out-structure.
        if unsafe { GetIconInfo(icon, &mut info) }.is_err() {
            return None;
        }
        let result = icon_info_to_rgba(&info);
        if !info.hbmColor.0.is_null() {
            // SAFETY: GetIconInfo created `hbmColor` for us; release it once.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
            }
        }
        if !info.hbmMask.0.is_null() {
            // SAFETY: GetIconInfo created `hbmMask` for us; release it once.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            }
        }
        result
    }

    fn icon_info_to_rgba(info: &ICONINFO) -> Option<IconRgba> {
        if info.hbmColor.0.is_null() {
            return None;
        }
        let mut bitmap = BITMAP::default();
        // SAFETY: valid bitmap handle and out-structure.
        let got = unsafe {
            GetObjectW(
                HGDIOBJ(info.hbmColor.0),
                size_of::<BITMAP>() as i32,
                Some((&mut bitmap as *mut BITMAP).cast::<c_void>()),
            )
        };
        if got == 0 {
            return None;
        }
        let width = bitmap.bmWidth;
        let height = bitmap.bmHeight;
        if width <= 0 || height <= 0 || width > 256 || height > 256 {
            return None;
        }
        let pixel_count = (width as usize) * (height as usize);
        let mut color = vec![0u8; pixel_count * 4];
        let mut mask = vec![0u8; pixel_count * 4];
        // SAFETY: returns a desktop DC released below.
        let hdc = unsafe { GetDC(None) };
        if hdc.0.is_null() {
            return None;
        }
        let result = (|| {
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = width;
            bmi.bmiHeader.biHeight = -height;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            // SAFETY: valid DC, bitmap, buffer and BITMAPINFO for the call.
            let rows = unsafe {
                GetDIBits(
                    hdc,
                    info.hbmColor,
                    0,
                    height as u32,
                    Some(color.as_mut_ptr().cast::<c_void>()),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            };
            if rows == 0 {
                return None;
            }
            let mut mask_bmi = bmi;
            let mask_rows = if !info.hbmMask.0.is_null() {
                // SAFETY: same valid DC and buffer sizes for the mask bitmap.
                unsafe {
                    GetDIBits(
                        hdc,
                        info.hbmMask,
                        0,
                        height as u32,
                        Some(mask.as_mut_ptr().cast::<c_void>()),
                        &mut mask_bmi,
                        DIB_RGB_COLORS,
                    )
                }
            } else {
                0
            };
            let (pixels, _) = color.as_chunks::<4>();
            let has_alpha = pixels.iter().any(|pixel| pixel[3] != 0);
            let (pixels_mut, _) = color.as_chunks_mut::<4>();
            for (index, pixel) in pixels_mut.iter_mut().enumerate() {
                pixel.swap(0, 2);
                if !has_alpha {
                    let transparent =
                        mask_rows > 0 && mask.get(index * 4).copied().unwrap_or(0) != 0;
                    pixel[3] = if transparent { 0 } else { 255 };
                }
            }
            Some(IconRgba {
                width: width as u32,
                height: height as u32,
                pixels: color,
            })
        })();
        // SAFETY: releases the DC acquired above.
        unsafe {
            let _ = ReleaseDC(None, hdc);
        }
        result
    }

    fn icon_for_exe(path: &str) -> Option<IconRgba> {
        let wide = wide_null(path);
        let mut info = SHFILEINFOW::default();
        // SAFETY: NUL-terminated path and valid SHFILEINFOW out-structure.
        let result = unsafe {
            SHGetFileInfoW(
                PCWSTR::from_raw(wide.as_ptr()),
                FILE_ATTRIBUTE_NORMAL,
                Some(&mut info),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            )
        };
        if result == 0 || info.hIcon.0.is_null() {
            return None;
        }
        let rgba = icon_to_rgba(info.hIcon);
        // SAFETY: SHGetFileInfoW returned an icon we own.
        unsafe {
            let _ = DestroyIcon(info.hIcon);
        }
        rgba
    }

    pub(super) fn list_window_processes() -> Vec<ProcessChoice> {
        let mut ctx = EnumContext {
            // SAFETY: no preconditions.
            own_pid: unsafe { GetCurrentProcessId() },
            windows: Vec::new(),
        };
        // SAFETY: callback and context pointer are valid for this call.
        let _ = unsafe {
            EnumWindows(
                Some(enum_windows_proc),
                LPARAM((&mut ctx as *mut EnumContext) as isize),
            )
        };
        let mut choices: Vec<ProcessChoice> = Vec::new();
        for window in ctx.windows {
            if choices.iter().any(|choice| choice.exe == window.exe) {
                continue;
            }
            let icon = icon_for_exe(&window.path);
            choices.push(ProcessChoice {
                exe: window.exe,
                title: window.title,
                icon,
            });
        }
        choices.sort_by(|a, b| a.exe.cmp(&b.exe));
        choices
    }
}
