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
    eprintln!("{message}");
}

/// Readable GL_RENDERER name for logs. Kept in the platform module so the
/// single OpenGL FFI call of the application stays at the platform boundary.
pub fn glow_renderer_name(gl: &eframe::glow::Context) -> Option<String> {
    use eframe::glow::HasContext;

    // SAFETY: `get_parameter_string` only reads the GL_RENDERER string owned
    // by the current context; eframe creates the context on this thread before
    // calling the app creator, so the context is current here.
    Some(unsafe { gl.get_parameter_string(eframe::glow::RENDERER) })
}

/// Native "pick an image file" dialog.
pub fn choose_image_file() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new()
            .set_title("Choose overlay image")
            .add_filter("Images (PNG, JPEG, GIF)", &["png", "jpg", "jpeg", "gif"])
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

/// Open the file manager with `path` selected.
pub fn reveal_in_file_manager(path: &Path) {
    #[cfg(windows)]
    {
        let argument = format!("/select,{}", path.display());
        if let Err(error) = std::process::Command::new("explorer").arg(argument).spawn() {
            eprintln!("failed to open {}: {error}", path.display());
        }
    }

    #[cfg(not(windows))]
    {
        let _ = path;
    }
}
