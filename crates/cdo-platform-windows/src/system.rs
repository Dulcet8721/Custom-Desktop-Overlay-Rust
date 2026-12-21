#![allow(unsafe_code)]
//! Platform-specific helpers behind a small safe API.
//!
//! Everything OS-dependent that is not a window or monitor lives here, so the
//! rest of the app only calls these functions and can be compiled on other
//! platforms with the stubs below.

use std::path::{Path, PathBuf};

#[cfg(windows)]
pub fn show_error(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let title: Vec<u16> = "Custom Desktop Overlay\0".encode_utf16().collect();
    let text: Vec<u16> = format!("{message}\0").encode_utf16().collect();
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that live for the
    // whole call; no parent window is needed for a standalone error box.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
pub fn show_error(message: &str) {
    tracing::warn!("{message}");
}

/// True when either Windows/Super key is physically held.
pub fn win_modifier_down() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LWIN, VK_RWIN};
        let down = |vk: i32| -> bool {
            // SAFETY: GetAsyncKeyState is a simple key-state query with no
            // pointer preconditions; the high bit means the key is down.
            (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
        };
        down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32)
    }

    #[cfg(not(windows))]
    {
        false
    }
}

/// Bitmask of currently pressed numpad keys (see Platform::numpad_keys_down).
pub fn numpad_keys_down() -> u16 {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_ADD, VK_DECIMAL, VK_DIVIDE, VK_MULTIPLY, VK_NUMPAD0, VK_NUMPAD1,
            VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4, VK_NUMPAD5, VK_NUMPAD6, VK_NUMPAD7, VK_NUMPAD8,
            VK_NUMPAD9, VK_SUBTRACT,
        };
        let keys = [
            VK_NUMPAD0,
            VK_NUMPAD1,
            VK_NUMPAD2,
            VK_NUMPAD3,
            VK_NUMPAD4,
            VK_NUMPAD5,
            VK_NUMPAD6,
            VK_NUMPAD7,
            VK_NUMPAD8,
            VK_NUMPAD9,
            VK_ADD,
            VK_SUBTRACT,
            VK_MULTIPLY,
            VK_DIVIDE,
            VK_DECIMAL,
        ];
        let mut mask = 0u16;
        for (bit, key) in keys.into_iter().enumerate() {
            // SAFETY: GetAsyncKeyState is a simple key-state query.
            if (unsafe { GetAsyncKeyState(key.0 as i32) } as u16 & 0x8000) != 0 {
                mask |= 1 << bit;
            }
        }
        mask
    }

    #[cfg(not(windows))]
    {
        0
    }
}

/// Move a native window to physical screen coordinates.
pub fn set_window_position(window: raw_window_handle::RawWindowHandle, x: i32, y: i32) -> bool {
    let raw_window_handle::RawWindowHandle::Win32(handle) = window else {
        return false;
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };
    let hwnd = HWND(handle.hwnd.get() as *mut std::ffi::c_void);
    // SAFETY: hwnd came from winit's live window and SetWindowPos only moves it.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    }
    .is_ok()
}

/// Readable GL_RENDERER name for logs. Kept in the platform module so the
/// single OpenGL FFI call of the application stays at the platform boundary.
pub fn opengl_renderer_name(gl: &glow::Context) -> Option<String> {
    use glow::HasContext;

    // SAFETY: `get_parameter_string` only reads the GL_RENDERER string owned
    // by the current context; eframe creates the context on this thread before
    // calling the app creator, so the context is current here.
    Some(unsafe { gl.get_parameter_string(glow::RENDERER) })
}

/// Native "pick an image file" dialog.
pub fn choose_image_file() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new()
            .set_title("Choose overlay image")
            .add_filter(
                "Images (PNG, JPEG, GIF, WebP, BMP, TIFF, ICO)",
                &[
                    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico",
                ],
            )
            .pick_file()
    }

    #[cfg(not(windows))]
    {
        None
    }
}

/// Native "pick an executable" dialog for Process binding.
pub fn choose_executable_file() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new()
            .set_title("Choose executable")
            .add_filter("Executables", &["exe"])
            .pick_file()
    }

    #[cfg(not(windows))]
    {
        None
    }
}

/// Windows implementation of keeping the freshly created settings window
/// invisible before its first explicit show: cloak it in DWM so eframe's
/// first-frame `set_visible(true)` is never composited or shown in the shell.
pub fn hide_window_before_first_frame(window: raw_window_handle::RawWindowHandle) {
    set_dwm_cloak(window, true);
}

/// Undo [`hide_window_before_first_frame`] before the first explicit show.
pub fn release_hidden_window(window: raw_window_handle::RawWindowHandle) {
    set_dwm_cloak(window, false);
}

fn set_dwm_cloak(window: raw_window_handle::RawWindowHandle, cloaked: bool) {
    use raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};

    let RawWindowHandle::Win32(handle) = window else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut std::ffi::c_void);
    let value: i32 = i32::from(cloaked);
    // SAFETY: `hwnd` came from the live eframe window via raw-window-handle;
    // `value` is a valid BOOL-sized attribute for DWMWA_CLOAK and stays alive
    // for the duration of the call.
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&raw const value).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    if let Err(error) = result {
        tracing::warn!("window cloak: {error}");
    }
}

/// Open the file manager with `path` selected.
pub fn reveal_in_file_manager(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // raw_arg keeps explorer's `/select,"path with spaces"` syntax:
        // `.arg` would quote the whole argument and break the /select switch.
        let argument = format!("/select,\"{}\"", path.display());
        if let Err(error) = std::process::Command::new("explorer")
            .raw_arg(argument)
            .spawn()
        {
            tracing::warn!("failed to open {}: {error}", path.display());
        }
    }

    #[cfg(not(windows))]
    {
        let _ = path;
    }
}
