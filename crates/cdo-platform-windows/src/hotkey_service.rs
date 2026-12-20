#![allow(unsafe_code)]
//! Global hotkey registration.
//!
//! Windows `RegisterHotKey` works per thread and delivers `WM_HOTKEY` to the
//! registering window, so a dedicated hidden window thread owns all
//! registrations. The UI only replaces the desired binding list and drains
//! pressed actions / registration errors; non-Windows builds get a stub whose
//! `start` returns `None` and the UI keeps working with capture + config.

pub use cdo_platform::{HotkeyBinding, HotkeyEvent, RegistrationError};

pub struct HotkeyService {
    #[cfg(windows)]
    inner: win::ServiceHandle,
}

impl HotkeyService {
    /// Start the hidden hotkey window thread. `wake` is called from that
    /// thread after a hotkey press or a registration report is queued.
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

    /// Replace the set of registered hotkeys. Non-blocking.
    pub fn set_bindings(&self, bindings: Vec<HotkeyBinding>) {
        #[cfg(windows)]
        self.inner.set_bindings(bindings);
        #[cfg(not(windows))]
        let _ = bindings;
    }

    /// Drain pending hotkey events (presses and registration reports).
    pub fn drain(&self) -> Vec<HotkeyEvent> {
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

impl cdo_platform::HotkeyService for HotkeyService {
    fn set_bindings(&self, bindings: Vec<HotkeyBinding>) {
        HotkeyService::set_bindings(self, bindings);
    }

    fn drain(&self) -> Vec<HotkeyEvent> {
        HotkeyService::drain(self)
    }
}

#[cfg(windows)]
mod win {
    use std::cell::Cell;
    use std::collections::HashSet;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
        UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GA_ROOT,
        GetAncestor, GetClassNameW, GetForegroundWindow, GetMessageW, GetSystemMetrics,
        GetWindowThreadProcessId, HC_ACTION, MSLLHOOKSTRUCT, PostMessageW, PostQuitMessage,
        RegisterClassW, SM_CXDRAG, SM_CYDRAG, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, WH_MOUSE_LL, WM_APP, WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WNDCLASSW, WS_POPUP, WindowFromPoint,
    };
    use windows::core::PCWSTR;

    use super::{HotkeyBinding, HotkeyEvent, RegistrationError};
    use cdo_core::hotkeys::{self, ParsedHotkey};

    const WM_APP_BINDINGS: u32 = WM_APP + 1;
    const WM_APP_TASKBAR_CLICK: u32 = WM_APP + 2;
    const WM_APP_SHUTDOWN: u32 = WM_APP + 3;

    struct Shared {
        pending: Mutex<Option<Vec<HotkeyBinding>>>,
    }

    pub(super) struct ServiceHandle {
        hwnd: HWND,
        shared: Arc<Shared>,
        rx: Receiver<HotkeyEvent>,
        thread: Option<JoinHandle<()>>,
    }

    // SAFETY: `hwnd` is only passed to the thread-safe `PostMessageW`; it is
    // never dereferenced on the UI thread and stays valid until Drop joins
    // the owning thread.
    unsafe impl Send for ServiceHandle {}

    impl ServiceHandle {
        pub(super) fn start(wake: Box<dyn Fn() + Send + Sync>) -> Option<Self> {
            let shared = Arc::new(Shared {
                pending: Mutex::new(None),
            });
            let (event_tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::from(wake);
            let thread_shared = Arc::clone(&shared);
            let thread_wake = Arc::clone(&wake);
            let thread = std::thread::Builder::new()
                .name("cdo-hotkeys".to_owned())
                .spawn(move || run_thread(thread_shared, event_tx, ready_tx, thread_wake))
                .ok()?;

            match ready_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Some(hwnd)) => Some(Self {
                    hwnd: HWND(hwnd as *mut core::ffi::c_void),
                    shared,
                    rx,
                    thread: Some(thread),
                }),
                _ => None,
            }
        }

        pub(super) fn set_bindings(&self, bindings: Vec<HotkeyBinding>) {
            if let Ok(mut pending) = self.shared.pending.lock() {
                *pending = Some(bindings);
            }
            // SAFETY: PostMessageW is thread-safe and `hwnd` stays valid
            // until Drop posts WM_CLOSE and joins the owner thread.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_BINDINGS, WPARAM(0), LPARAM(0));
            }
        }

        pub(super) fn drain(&self) -> Vec<HotkeyEvent> {
            self.rx.try_iter().collect()
        }
    }

    impl Drop for ServiceHandle {
        fn drop(&mut self) {
            // SAFETY: asks the owner thread to destroy its hidden window and
            // quit; all registrations are removed on that thread.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Thread-owned state for the low-level mouse hook. The hook callback has no
    /// user-data parameter, so it reads the hidden window handle and the pressed
    /// taskbar point from this thread-local (hook messages are delivered to the
    /// thread that installed the hook).
    struct TaskbarWatchState {
        hwnd: Cell<isize>,
        press: Cell<Option<(i32, i32)>>,
    }

    thread_local! {
        static TASKBAR_WATCH: TaskbarWatchState = const {
            TaskbarWatchState {
                hwnd: Cell::new(0),
                press: Cell::new(None),
            }
        };
    }

    fn foreground_is_ours() -> bool {
        // SAFETY: plain query of the current foreground window.
        let foreground = unsafe { GetForegroundWindow() };
        if foreground.0.is_null() {
            return false;
        }
        let mut process_id = 0u32;
        // SAFETY: valid window handle and out-pointer.
        unsafe {
            GetWindowThreadProcessId(foreground, Some(&mut process_id));
        }
        // SAFETY: no preconditions.
        process_id == unsafe { GetCurrentProcessId() }
    }

    fn is_taskbar_point(point: POINT) -> bool {
        // SAFETY: plain query; the returned window is only inspected for its class.
        let hwnd = unsafe { WindowFromPoint(point) };
        if hwnd.0.is_null() {
            return false;
        }
        // SAFETY: valid window handle.
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if root.0.is_null() {
            return false;
        }
        let mut buffer = [0u16; 64];
        // SAFETY: buffer is valid for its length.
        let len = unsafe { GetClassNameW(root, &mut buffer) };
        if len <= 0 {
            return false;
        }
        let class_name = String::from_utf16_lossy(&buffer[..len as usize]);
        class_name == "Shell_TrayWnd" || class_name == "Shell_SecondaryTrayWnd"
    }

    /// Check via UI Automation that the taskbar element under `point` belongs to
    /// this executable (the button's AutomationId is `Appid: <exe path>`).
    fn own_taskbar_button_at(uia: &IUIAutomation, point: POINT, app_id: &str) -> bool {
        // SAFETY: COM is initialized on this thread and `uia` is a valid interface.
        let Ok(point_element) = (unsafe { uia.ElementFromPoint(point) }) else {
            return false;
        };
        let mut current = point_element.clone();
        // SAFETY: valid interface pointer.
        let Ok(walker) = (unsafe { uia.ControlViewWalker() }) else {
            return false;
        };
        for _ in 0..5 {
            // SAFETY: valid UIA element; returned BSTR is owned by us.
            if let Ok(id) = unsafe { current.CurrentAutomationId() }
                && id.to_string().eq_ignore_ascii_case(app_id)
            {
                return true;
            }
            // SAFETY: valid walker and element references.
            match unsafe { walker.GetParentElement(&current) } {
                Ok(parent) => current = parent,
                Err(_) => break,
            }
        }
        // Windows 11 may return the whole taskbar frame from ElementFromPoint.
        // Walk its raw-view subtree for the button covering the point and
        // compare AutomationIds there; bounded so a surprise tree cannot
        // stall the hook. This only runs for clicks inside the taskbar strip
        // while our process owns the foreground window.
        // SAFETY: valid interface pointer.
        let Ok(raw) = (unsafe { uia.RawViewWalker() }) else {
            return false;
        };
        let mut stack = vec![point_element];
        let mut visited = 0usize;
        while let Some(element) = stack.pop() {
            visited += 1;
            if visited > 400 {
                break;
            }
            // SAFETY: valid UIA element; returned BSTR is owned by us.
            if let Ok(id) = unsafe { element.CurrentAutomationId() }
                && id.to_string().eq_ignore_ascii_case(app_id)
                // SAFETY: valid UIA element.
                && let Ok(rect) = unsafe { element.CurrentBoundingRectangle() }
                && point.x >= rect.left
                && point.x < rect.right
                && point.y >= rect.top
                && point.y < rect.bottom
            {
                return true;
            }
            // SAFETY: valid raw walker and element references.
            let mut child = unsafe { raw.GetFirstChildElement(&element) }.ok();
            while let Some(c) = child {
                // SAFETY: valid raw walker and element references.
                let next = unsafe { raw.GetNextSiblingElement(&c) }.ok();
                stack.push(c);
                child = next;
            }
        }
        false
    }

    unsafe extern "system" fn taskbar_mouse_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if code == HC_ACTION as i32 {
                let message = wparam.0 as u32;
                if message == WM_LBUTTONDOWN || message == WM_LBUTTONUP {
                    // SAFETY: for HC_ACTION a low-level mouse hook receives MSLLHOOKSTRUCT.
                    let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
                    if message == WM_LBUTTONDOWN {
                        let armed = foreground_is_ours() && is_taskbar_point(info.pt);
                        TASKBAR_WATCH.with(|watch| {
                            watch.press.set(armed.then_some((info.pt.x, info.pt.y)));
                        });
                    } else {
                        let press = TASKBAR_WATCH.with(|watch| watch.press.take());
                        if let Some((x, y)) = press {
                            // SAFETY: GetSystemMetrics has no pointer preconditions and
                            // reads the system-wide horizontal drag threshold.
                            let max_dx = unsafe { GetSystemMetrics(SM_CXDRAG) };
                            // SAFETY: GetSystemMetrics has no pointer preconditions and
                            // reads the system-wide vertical drag threshold.
                            let max_dy = unsafe { GetSystemMetrics(SM_CYDRAG) };
                            if (info.pt.x - x).abs() <= max_dx && (info.pt.y - y).abs() <= max_dy {
                                TASKBAR_WATCH.with(|watch| {
                                    let hwnd = watch.hwnd.get();
                                    if hwnd != 0 {
                                        let packed = (info.pt.x as u32 as u64)
                                            | ((info.pt.y as u32 as u64) << 32);
                                        // SAFETY: hidden window lives on this thread until the hook is removed.
                                        unsafe {
                                            let _ = PostMessageW(
                                                Some(HWND(hwnd as *mut core::ffi::c_void)),
                                                WM_APP_TASKBAR_CLICK,
                                                WPARAM(0),
                                                LPARAM(packed as isize),
                                            );
                                        }
                                    }
                                });
                            }
                        }
                    }
                }
            }
        }));
        if outcome.is_err() {
            tracing::error!("hotkeys: taskbar mouse hook panicked");
        }
        // SAFETY: chain the hook to the next handler.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    fn run_thread(
        shared: Arc<Shared>,
        event_tx: Sender<HotkeyEvent>,
        ready_tx: Sender<Option<isize>>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        let class_name = format!("CDO_HotkeyWindow-{}", std::process::id());
        let class_wide = wide_null(&class_name);
        // SAFETY: valid module handle for this executable.
        let module = match unsafe { GetModuleHandleW(None) } {
            Ok(module) => module,
            Err(_) => {
                let _ = ready_tx.send(None);
                return;
            }
        };
        let instance = HINSTANCE(module.0);
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: PCWSTR::from_raw(class_wide.as_ptr()),
            ..Default::default()
        };
        // SAFETY: fully initialized class structure; unique class name.
        if unsafe { RegisterClassW(&window_class) } == 0 {
            let _ = ready_tx.send(None);
            return;
        }
        // SAFETY: hidden popup window on this thread; used only as the
        // message target for RegisterHotKey/WM_HOTKEY.
        let created = unsafe {
            CreateWindowExW(
                Default::default(),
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
                tracing::error!("hotkeys: CreateWindowExW failed: {error}");
                let _ = ready_tx.send(None);
                return;
            }
        };
        if ready_tx.send(Some(hwnd.0 as isize)).is_err() {
            // SAFETY: window is ours on this thread; the receiver dropped after
            // the startup timeout, so clean up and exit without entering the loop.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }

        TASKBAR_WATCH.with(|watch| watch.hwnd.set(hwnd.0 as isize));
        // SAFETY: module/instance and callback are valid for the lifetime of
        // this thread; the hook is removed below before the thread exits.
        let mouse_hook = match unsafe {
            SetWindowsHookExW(WH_MOUSE_LL, Some(taskbar_mouse_hook), Some(instance), 0)
        } {
            Ok(hook) => Some(hook),
            Err(error) => {
                tracing::warn!("hotkeys: could not install taskbar click hook: {error}");
                None
            }
        };

        // SAFETY: initializes COM on this thread for UI Automation queries.
        let com_initialized =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().is_ok() };
        let mut uia: Option<IUIAutomation> = None;
        let app_id = std::env::current_exe()
            .map(|path| format!("Appid: {}", path.display()))
            .unwrap_or_default();

        let mut registered: HashSet<i32> = HashSet::new();
        let mut message = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        loop {
            // SAFETY: standard message loop on the thread owning `hwnd`.
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if result.0 <= 0 {
                break;
            }
            match message.message {
                WM_APP_BINDINGS => {
                    let bindings = shared
                        .pending
                        .lock()
                        .ok()
                        .and_then(|mut pending| pending.take())
                        .unwrap_or_default();
                    apply_bindings(hwnd, &bindings, &mut registered, &event_tx);
                    wake();
                }
                WM_HOTKEY => {
                    let _ = event_tx.send(HotkeyEvent::Pressed(message.wParam.0 as i32));
                    wake();
                }
                WM_APP_TASKBAR_CLICK => {
                    let point = POINT {
                        x: message.lParam.0 as i32,
                        y: (message.lParam.0 >> 32) as i32,
                    };
                    if uia.is_none() && com_initialized {
                        // SAFETY: COM is initialized on this thread.
                        uia =
                            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
                                .ok();
                    }
                    if let Some(uia) = uia.as_ref()
                        && !app_id.is_empty()
                        && own_taskbar_button_at(uia, point, &app_id)
                    {
                        let _ = event_tx.send(HotkeyEvent::TaskbarClick);
                        wake();
                    }
                }
                WM_APP_SHUTDOWN => break,
                _ => {
                    // SAFETY: `message` was read from this thread's queue, so
                    // TranslateMessage may translate it in place.
                    unsafe {
                        let _ = TranslateMessage(&message);
                    }
                    // SAFETY: `message` belongs to this thread and is dispatched
                    // to the window procedure that owns it.
                    unsafe {
                        DispatchMessageW(&message);
                    }
                }
            }
        }

        // SAFETY: remove all registrations on the registering thread while
        // the hidden window still exists.
        unsafe {
            for id in registered.drain() {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
        }
        if let Some(hook) = mouse_hook {
            // SAFETY: hook was installed on this thread.
            unsafe {
                let _ = UnhookWindowsHookEx(hook);
            }
        }
        // Release the COM interface before CoUninitialize.
        drop(uia);
        if com_initialized {
            // SAFETY: balances CoInitializeEx on this thread.
            unsafe {
                CoUninitialize();
            }
        }
        TASKBAR_WATCH.with(|watch| {
            watch.hwnd.set(0);
            watch.press.set(None);
        });
        // SAFETY: window is ours on this thread and no longer needed.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    fn apply_bindings(
        hwnd: HWND,
        bindings: &[HotkeyBinding],
        registered: &mut HashSet<i32>,
        event_tx: &Sender<HotkeyEvent>,
    ) {
        // SAFETY: called on the thread that owns `hwnd`.
        unsafe {
            for id in registered.drain() {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
        }

        let mut errors = Vec::new();
        for binding in bindings {
            if !binding.enabled {
                continue;
            }
            let Some(parsed) = hotkeys::parse(&binding.key) else {
                errors.push(RegistrationError {
                    id: binding.id,
                    key: binding.key.clone(),
                    message: "invalid shortcut".to_owned(),
                });
                continue;
            };
            let modifiers = modifier_flags(parsed) | MOD_NOREPEAT;
            let vk = parsed.key.windows_vk();
            // SAFETY: `hwnd` belongs to this thread; the id is unique within
            // this thread's registrations and the key code was validated.
            match unsafe { RegisterHotKey(Some(hwnd), binding.id, modifiers, vk) } {
                Ok(()) => {
                    registered.insert(binding.id);
                }
                Err(_) => errors.push(RegistrationError {
                    id: binding.id,
                    key: binding.key.clone(),
                    message: "already in use by another application".to_owned(),
                }),
            }
        }
        let _ = event_tx.send(HotkeyEvent::Report(errors));
    }

    fn modifier_flags(parsed: ParsedHotkey) -> HOT_KEY_MODIFIERS {
        let mut flags = HOT_KEY_MODIFIERS(0);
        if parsed.ctrl {
            flags |= MOD_CONTROL;
        }
        if parsed.alt {
            flags |= MOD_ALT;
        }
        if parsed.shift {
            flags |= MOD_SHIFT;
        }
        if parsed.win {
            flags |= MOD_WIN;
        }
        flags
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match message {
                WM_CLOSE => {
                    // Ask the message loop to clean up registrations, COM and
                    // the hook before the window is destroyed.
                    // SAFETY: `hwnd` belongs to this thread and stays alive
                    // until the cleanup at the end of the loop.
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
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
                tracing::error!("hotkeys: window procedure panicked");
                LRESULT(0)
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn registers_valid_binding_and_reports_invalid_one() {
        let Some(service) = HotkeyService::start(Box::new(|| {})) else {
            panic!("could not start the hotkey listener thread");
        };
        service.set_bindings(vec![
            HotkeyBinding {
                id: 1,
                key: "Ctrl+Alt+Shift+F23".to_owned(),
                enabled: true,
            },
            HotkeyBinding {
                id: 2,
                key: "Alt+".to_owned(),
                enabled: true,
            },
            HotkeyBinding {
                id: 3,
                key: "Ctrl+Alt+Shift+F22".to_owned(),
                enabled: false,
            },
            // Physical digit/punctuation keys (including VK_OEM_3 for the
            // backquote/ё key) must register through the same parser/VK map.
            HotkeyBinding {
                id: 4,
                key: "Ctrl+Alt+Shift+;".to_owned(),
                enabled: true,
            },
            HotkeyBinding {
                id: 5,
                key: "Ctrl+Alt+Shift+`".to_owned(),
                enabled: true,
            },
            HotkeyBinding {
                id: 6,
                key: "Ctrl+Alt+Shift+1".to_owned(),
                enabled: true,
            },
            HotkeyBinding {
                id: 7,
                key: "Ctrl+Alt+Shift+Left".to_owned(),
                enabled: true,
            },
        ]);

        let deadline = Instant::now() + Duration::from_secs(3);
        let report = loop {
            if let Some(report) = service.drain().into_iter().find_map(|event| match event {
                HotkeyEvent::Report(errors) => Some(errors),
                HotkeyEvent::Pressed(_) | HotkeyEvent::TaskbarClick => None,
            }) {
                break report;
            }
            assert!(Instant::now() < deadline, "no registration report received");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(
            report.len(),
            1,
            "unexpected registration errors: {report:?}"
        );
        assert_eq!(report[0].id, 2);
        assert_eq!(report[0].message, "invalid shortcut");
    }
}
