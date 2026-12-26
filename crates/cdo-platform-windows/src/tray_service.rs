#![allow(unsafe_code)]
//! System tray icon and native right-click menu.
//!
//! Windows owns a hidden top-level window on a dedicated thread (like the
//! hotkey listener) and registers a `Shell_NotifyIconW` icon for it. The icon
//! is the logo embedded from the original C++ project (`assets/logo.ico`).
//! The context menu is the stock Win32 popup menu, switched between the
//! system's dark and light menu theme to follow the settings window. Tray
//! clicks become [`TrayEvent`]s drained by the UI; non-Windows builds get a
//! stub.

pub use cdo_platform::TrayEvent;

pub struct TrayService {
    #[cfg(windows)]
    inner: win::ServiceHandle,
    #[cfg(not(windows))]
    _private: (),
}

impl TrayService {
    /// Start the tray window thread. `wake` is called from that thread after
    /// a tray event is queued. `dark_theme` selects the initial menu theme.
    pub fn start(wake: Box<dyn Fn() + Send + Sync>, dark_theme: bool) -> Option<Self> {
        #[cfg(windows)]
        {
            win::ServiceHandle::start(wake, dark_theme).map(|inner| Self { inner })
        }
        #[cfg(not(windows))]
        {
            let _ = (wake, dark_theme);
            None
        }
    }

    /// Drain pending tray events.
    pub fn drain(&self) -> Vec<TrayEvent> {
        #[cfg(windows)]
        {
            self.inner.drain()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// Keep the "Hide overlay" check mark in sync with the UI checkbox.
    pub fn set_hide_overlay(&self, hidden: bool) {
        #[cfg(windows)]
        self.inner.set_hide_overlay(hidden);
        #[cfg(not(windows))]
        let _ = hidden;
    }

    /// Switch the native menu between dark and light when the UI theme changes.
    pub fn set_dark_theme(&self, dark: bool) {
        #[cfg(windows)]
        self.inner.set_dark_theme(dark);
        #[cfg(not(windows))]
        let _ = dark;
    }
}

impl cdo_platform::TrayService for TrayService {
    fn drain(&self) -> Vec<TrayEvent> {
        TrayService::drain(self)
    }

    fn set_hide_overlay(&self, hidden: bool) {
        TrayService::set_hide_overlay(self, hidden);
    }

    fn set_dark_theme(&self, dark: bool) {
        TrayService::set_dark_theme(self, dark);
    }
}

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::mem::size_of;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use windows::Win32::Foundation::{
        FreeLibrary, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, EndMenu, GetCursorPos,
        GetMessageW, GetSystemMetrics, HICON, LR_DEFAULTCOLOR, MF_CHECKED, MF_SEPARATOR, MF_STRING,
        MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON,
        SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
        WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_POPUP,
    };
    use windows::core::{PCSTR, PCWSTR};

    use super::TrayEvent;
    use cdo_core::icon::logo_icon_entry;

    const WM_APP_TRAY: u32 = WM_APP + 1;
    const WM_APP_THEME: u32 = WM_APP + 2;
    const WM_APP_SHUTDOWN: u32 = WM_APP + 3;
    const TRAY_ICON_ID: u32 = 1;
    const ID_HIDE_OVERLAY: usize = 1;
    const ID_SETTINGS: usize = 2;
    const ID_NEXT_PROFILE: usize = 3;
    const ID_QUIT: usize = 4;
    const ICON_RESOURCE_VERSION: u32 = 0x0003_0000;
    const UXT_HE_SET_PREFERRED_APP_MODE: usize = 135;
    const UXT_HE_FLUSH_MENU_THEMES: usize = 136;
    const PREFERRED_APP_MODE_FORCE_DARK: i32 = 2;
    const PREFERRED_APP_MODE_FORCE_LIGHT: i32 = 3;

    type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemesFn = unsafe extern "system" fn();

    /// Switches the stock Win32 menu/popup theme between dark and light.
    struct MenuThemeApi {
        module: HMODULE,
        set_preferred_app_mode: Option<SetPreferredAppModeFn>,
        flush_menu_themes: Option<FlushMenuThemesFn>,
    }

    impl MenuThemeApi {
        fn load() -> Option<Self> {
            let name = wide_null("uxtheme.dll");
            // SAFETY: NUL-terminated DLL name; handle released in Drop.
            let module = unsafe { LoadLibraryW(PCWSTR::from_raw(name.as_ptr())) }.ok()?;
            let lookup = |ordinal: usize| -> Option<usize> {
                // SAFETY: ordinal lookup on the loaded uxtheme module.
                let proc = unsafe { GetProcAddress(module, PCSTR(ordinal as *const u8)) }?;
                let raw = proc as usize;
                (raw != 0).then_some(raw)
            };
            let set_preferred_app_mode = lookup(UXT_HE_SET_PREFERRED_APP_MODE).map(|raw| {
                // SAFETY: uxtheme ordinal 135 has this signature.
                unsafe { std::mem::transmute::<usize, SetPreferredAppModeFn>(raw) }
            });
            let flush_menu_themes = lookup(UXT_HE_FLUSH_MENU_THEMES).map(|raw| {
                // SAFETY: uxtheme ordinal 136 has this signature.
                unsafe { std::mem::transmute::<usize, FlushMenuThemesFn>(raw) }
            });
            if set_preferred_app_mode.is_none() || flush_menu_themes.is_none() {
                // SAFETY: release our extra module reference.
                unsafe {
                    let _ = FreeLibrary(module);
                }
                return None;
            }
            Some(Self {
                module,
                set_preferred_app_mode,
                flush_menu_themes,
            })
        }

        fn apply(&self, dark: bool) {
            if let Some(set_mode) = self.set_preferred_app_mode {
                // SAFETY: ordinal signature used by uxtheme.
                unsafe {
                    set_mode(if dark {
                        PREFERRED_APP_MODE_FORCE_DARK
                    } else {
                        PREFERRED_APP_MODE_FORCE_LIGHT
                    });
                }
            }
            if let Some(flush) = self.flush_menu_themes {
                // SAFETY: flush cached menu themes after the mode switch.
                unsafe {
                    flush();
                }
            }
        }
    }

    impl Drop for MenuThemeApi {
        fn drop(&mut self) {
            // SAFETY: balances LoadLibraryW in load.
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }

    struct Shared {
        hide_overlay: AtomicBool,
        dark_theme: AtomicBool,
        /// Set by `ServiceHandle::drop` (which posts `WM_APP_SHUTDOWN`).
        /// The message loop and `show_menu` check it instead of relying on a
        /// single message: a nested `TrackPopupMenu` loop consumes messages
        /// without the outer loop seeing them.
        shutdown: AtomicBool,
        wake: Arc<dyn Fn() + Send + Sync>,
    }

    struct ThreadState {
        shared: Arc<Shared>,
        events: Sender<TrayEvent>,
        taskbar_created: u32,
        nid: NOTIFYICONDATAW,
    }

    thread_local! {
        static TRAY_STATE: RefCell<Option<ThreadState>> = const { RefCell::new(None) };
        static MENU_THEME: RefCell<Option<MenuThemeApi>> = const { RefCell::new(None) };
    }

    pub(super) struct ServiceHandle {
        hwnd: HWND,
        shared: Arc<Shared>,
        rx: Receiver<TrayEvent>,
        thread: Option<JoinHandle<()>>,
    }

    // SAFETY: `hwnd` is only passed to thread-safe `PostMessageW` calls and is
    // joined before the owning thread exits in Drop.
    unsafe impl Send for ServiceHandle {}

    impl ServiceHandle {
        pub(super) fn start(wake: Box<dyn Fn() + Send + Sync>, dark_theme: bool) -> Option<Self> {
            let shared = Arc::new(Shared {
                hide_overlay: AtomicBool::new(false),
                dark_theme: AtomicBool::new(dark_theme),
                shutdown: AtomicBool::new(false),
                wake: Arc::from(wake),
            });
            let (event_tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let (ack_tx, ack_rx) = mpsc::channel::<()>();
            let thread_shared = Arc::clone(&shared);
            let thread = std::thread::Builder::new()
                .name("cdo-tray".to_owned())
                .spawn(move || run_thread(thread_shared, event_tx, ready_tx, ack_rx))
                .ok()?;

            match ready_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Some(hwnd)) => {
                    ack_tx.send(()).ok()?;
                    Some(Self {
                        hwnd: HWND(hwnd as *mut core::ffi::c_void),
                        shared,
                        rx,
                        thread: Some(thread),
                    })
                }
                _ => None,
            }
        }

        pub(super) fn drain(&self) -> Vec<TrayEvent> {
            self.rx.try_iter().collect()
        }

        pub(super) fn set_hide_overlay(&self, hidden: bool) {
            self.shared.hide_overlay.store(hidden, Ordering::Relaxed);
        }

        pub(super) fn set_dark_theme(&self, dark: bool) {
            if self.shared.dark_theme.swap(dark, Ordering::Relaxed) != dark {
                // SAFETY: PostMessageW is thread-safe and `hwnd` stays valid
                // until Drop posts WM_APP_SHUTDOWN and joins the owner thread.
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_APP_THEME, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    impl Drop for ServiceHandle {
        fn drop(&mut self) {
            // Publish the shutdown flag before waking the thread so the loop
            // exits even if the wake-up message is consumed by a modal popup
            // menu loop or arrives after the last check.
            self.shared.shutdown.store(true, Ordering::Release);
            // SAFETY: PostMessageW is thread-safe and `hwnd` belongs to the
            // thread we join below.
            unsafe {
                if PostMessageW(Some(self.hwnd), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0)).is_err() {
                    tracing::warn!("tray: could not post shutdown message");
                }
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn copy_wide<const N: usize>(dst: &mut [u16; N], text: &str) {
        dst.fill(0);
        for (slot, ch) in dst
            .iter_mut()
            .zip(text.encode_utf16())
            .take(N.saturating_sub(1))
        {
            *slot = ch;
        }
    }

    fn create_logo_icon() -> Option<HICON> {
        // SAFETY: SM_CXSMICON is a plain system metric query.
        let desired = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16) as u32;
        let entry = logo_icon_entry(desired)?;
        // SAFETY: the embedded `.ico` entry contains a self-describing icon
        // resource (DIB); CreateIconFromResourceEx copies it.
        match unsafe {
            CreateIconFromResourceEx(
                entry,
                true,
                ICON_RESOURCE_VERSION,
                desired as i32,
                desired as i32,
                LR_DEFAULTCOLOR,
            )
        } {
            Ok(icon) => Some(icon),
            Err(error) => {
                tracing::error!("tray: CreateIconFromResourceEx failed: {error}");
                None
            }
        }
    }

    fn notify_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        copy_wide(&mut nid.szTip, "Custom Desktop Overlay");
        nid
    }

    fn emit(event: TrayEvent) {
        let wake = TRAY_STATE.with(|cell| {
            let borrow = cell.borrow();
            let state = borrow.as_ref()?;
            let _ = state.events.send(event);
            Some(Arc::clone(&state.shared.wake))
        });
        if let Some(wake) = wake {
            wake();
        }
    }

    fn apply_theme(dark: bool) {
        MENU_THEME.with(|cell| {
            if let Some(api) = cell.borrow().as_ref() {
                api.apply(dark);
            }
        });
    }

    fn append_item(
        menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
        flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
        id: usize,
        label: &str,
    ) {
        let wide = wide_null(label);
        // SAFETY: `menu` is a valid popup menu and `wide` is NUL-terminated
        // and alive for the call; AppendMenuW copies the string.
        unsafe {
            let _ = AppendMenuW(menu, flags, id, PCWSTR::from_raw(wide.as_ptr()));
        }
    }

    fn show_menu(hwnd: HWND) {
        let (hidden, dark) = TRAY_STATE.with(|cell| {
            let borrow = cell.borrow();
            match borrow.as_ref() {
                Some(state) => (
                    state.shared.hide_overlay.load(Ordering::Relaxed),
                    state.shared.dark_theme.load(Ordering::Relaxed),
                ),
                None => (false, true),
            }
        });
        apply_theme(dark);

        // SAFETY: creates an empty popup menu owned by us; destroyed below.
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let hide_flags = if hidden {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        append_item(menu, hide_flags, ID_HIDE_OVERLAY, "Hide overlay");
        append_item(menu, MF_SEPARATOR, 0, "");
        append_item(menu, MF_STRING, ID_SETTINGS, "Settings");
        append_item(menu, MF_STRING, ID_NEXT_PROFILE, "Next profile");
        append_item(menu, MF_SEPARATOR, 0, "");
        append_item(menu, MF_STRING, ID_QUIT, "Quit");

        let mut point = POINT::default();
        // SAFETY: valid point out-pointer.
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            // SAFETY: menu is ours and not shown yet.
            unsafe {
                let _ = DestroyMenu(menu);
            }
            return;
        }
        // SAFETY: `hwnd` owns this thread's message queue and is valid until
        // Drop; foregrounding lets the popup dismiss when clicking elsewhere.
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        // SAFETY: menu and hwnd are valid; TPM_RETURNCMD returns the chosen
        // command id directly instead of posting WM_COMMAND.
        let command = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                point.x,
                point.y,
                None,
                hwnd,
                None,
            )
        };
        // SAFETY: `menu` was created on this thread and is no longer needed
        // after TrackPopupMenu returns.
        unsafe {
            let _ = DestroyMenu(menu);
        }
        if TRAY_STATE.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|state| state.shared.shutdown.load(Ordering::Acquire))
        }) {
            return;
        }
        // SAFETY: `hwnd` is our listener window; posting WM_NULL is the classic
        // tray-menu fix so the menu closes on the next outside click.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
        let event = match command.0 as usize {
            ID_HIDE_OVERLAY => Some(TrayEvent::ToggleOverlay),
            ID_SETTINGS => Some(TrayEvent::ToggleSettings),
            ID_NEXT_PROFILE => Some(TrayEvent::NextProfile),
            ID_QUIT => Some(TrayEvent::Quit),
            _ => None,
        };
        if let Some(event) = event {
            emit(event);
        }
    }

    fn run_thread(
        shared: Arc<Shared>,
        events: Sender<TrayEvent>,
        ready_tx: Sender<Option<isize>>,
        ack_rx: Receiver<()>,
    ) {
        let class_name = format!("CDO_TrayWindow-{}", std::process::id());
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
        // SAFETY: hidden top-level popup window on this thread; its only job
        // is to receive the Shell_NotifyIcon callback and broadcast messages.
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
                tracing::error!("tray: CreateWindowExW failed: {error}");
                let _ = ready_tx.send(None);
                return;
            }
        };

        let taskbar_created = {
            let name = wide_null("TaskbarCreated");
            // SAFETY: NUL-terminated message name.
            unsafe { RegisterWindowMessageW(PCWSTR::from_raw(name.as_ptr())) }
        };
        let Some(icon) = create_logo_icon() else {
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            let _ = ready_tx.send(None);
            return;
        };
        let nid = notify_data(hwnd, icon);
        MENU_THEME.with(|cell| *cell.borrow_mut() = MenuThemeApi::load());
        apply_theme(shared.dark_theme.load(Ordering::Relaxed));
        TRAY_STATE.with(|cell| {
            *cell.borrow_mut() = Some(ThreadState {
                shared: Arc::clone(&shared),
                events,
                taskbar_created,
                nid,
            });
        });

        // SAFETY: `nid` is a valid NOTIFYICONDATAW pointing at our hidden
        // window; the icon is added to the current user's taskbar.
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            tracing::error!("tray: Shell_NotifyIconW(NIM_ADD) failed");
            let state = TRAY_STATE.with(|cell| cell.borrow_mut().take());
            if let Some(state) = state {
                // SAFETY: icon was created by CreateIconFromResourceEx.
                unsafe {
                    let _ = DestroyIcon(state.nid.hIcon);
                }
            }
            MENU_THEME.with(|cell| {
                cell.borrow_mut().take();
            });
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            let _ = ready_tx.send(None);
            return;
        }
        if ready_tx.send(Some(hwnd.0 as isize)).is_err() || ack_rx.recv().is_err() {
            let state = TRAY_STATE.with(|cell| cell.borrow_mut().take());
            if let Some(state) = state {
                // SAFETY: icon was already added for this window.
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &state.nid);
                }
                // SAFETY: icon handle belongs to the tray state.
                unsafe {
                    let _ = DestroyIcon(state.nid.hIcon);
                }
            }
            MENU_THEME.with(|cell| {
                cell.borrow_mut().take();
            });
            // SAFETY: window is ours on this thread.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }

        let mut message = MSG::default();
        while !shared.shutdown.load(Ordering::Acquire) {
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
            // to the tray window procedure.
            unsafe {
                DispatchMessageW(&message);
            }
        }

        let state = TRAY_STATE.with(|cell| cell.borrow_mut().take());
        if let Some(state) = state {
            // SAFETY: `state.nid` describes the tray icon added for this window.
            if !unsafe { Shell_NotifyIconW(NIM_DELETE, &state.nid) }.as_bool() {
                tracing::warn!("tray: Shell_NotifyIconW(NIM_DELETE) failed");
            }
            // SAFETY: the icon handle belongs to the tray state and is no
            // longer used after the icon has been removed.
            unsafe {
                let _ = DestroyIcon(state.nid.hIcon);
            }
        }
        MENU_THEME.with(|cell| {
            cell.borrow_mut().take();
        });
        // SAFETY: window is ours on this thread and is destroyed only after
        // the icon referencing it has been removed.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match message {
                WM_APP_TRAY => {
                    let mouse_message = (lparam.0 as u32) & 0xFFFF;
                    match mouse_message {
                        WM_LBUTTONDBLCLK => emit(TrayEvent::ToggleSettings),
                        WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                        _ => {}
                    }
                    return LRESULT(0);
                }
                WM_APP_THEME => {
                    let dark = TRAY_STATE.with(|cell| {
                        cell.borrow()
                            .as_ref()
                            .is_some_and(|state| state.shared.dark_theme.load(Ordering::Relaxed))
                    });
                    apply_theme(dark);
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    // External close request (taskkill/Task Manager): let the
                    // main window save and exit instead of tearing down the
                    // tray icon independently.
                    crate::shutdown_service::report_external_close();
                    return LRESULT(0);
                }
                WM_APP_SHUTDOWN => {
                    // Stop the loop through the shared flag and dismiss an
                    // active popup menu if this message is dispatched inside
                    // TrackPopupMenu's nested loop. The outer loop removes the
                    // tray icon and destroys the window once the menu returns.
                    TRAY_STATE.with(|cell| {
                        if let Some(state) = cell.borrow().as_ref() {
                            state.shared.shutdown.store(true, Ordering::Release);
                        }
                    });
                    // SAFETY: ends the calling thread's active menu, if any.
                    let _ = unsafe { EndMenu() };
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

            if message != 0
                && let Some(nid) = TRAY_STATE.with(|cell| {
                    let borrow = cell.borrow();
                    let state = borrow.as_ref()?;
                    (message == state.taskbar_created).then_some(state.nid)
                })
            {
                // Explorer restarted: register the icon again.
                // SAFETY: nid points at our window and current icon.
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
                }
            }
            // SAFETY: default handling for all other messages.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }));
        match outcome {
            Ok(result) => result,
            Err(_) => {
                tracing::error!("tray: window procedure panicked");
                LRESULT(0)
            }
        }
    }
}
