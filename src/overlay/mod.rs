//! Click-through desktop overlay.
//!
//! This module is the platform-independent facade: it defines the request
//! type and selects the backend at compile time. A backend owns its window,
//! graphics device and threads behind the small safe [`Backend`] interface
//! (`start` + `update`), so porting the overlay to another OS means adding a
//! sibling module (for example Metal/CALayer on macOS) without touching the
//! UI, config or domain code.
//!
//! Windows backend: Direct3D 11 + DirectComposition. The UI thread only
//! publishes the newest [`OverlayRequest`]; the backend thread decodes each
//! image once into a GPU texture and renders it as a linearly-filtered quad,
//! so changing scale or offset is just one GPU draw call with no CPU pixel
//! work. A static overlay presents once and then stays idle.

use crate::geometry::RectI;

/// Description of what the overlay should show right now. Cheap to clone and
/// compare; the backend only redoes the work that actually changed.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayRequest {
    pub image: Option<std::path::PathBuf>,
    pub scale: f32,
    /// Target monitor rectangle in physical pixels.
    pub monitor: Option<RectI>,
    pub offset_x: i32,
    pub offset_y: i32,
    pub visible: bool,
    /// Bumped by the UI when the user re-picks an image file, so the backend
    /// reloads the texture even if the path string stayed the same.
    pub reload_token: u64,
}

/// RAII handle of the background overlay backend.
pub struct OverlayService {
    backend: backend::Backend,
}

impl OverlayService {
    /// Start the overlay backend. Returns `None` when it cannot be created
    /// (no window, no hardware graphics device, unsupported platform); the
    /// app then keeps working without an overlay.
    pub fn start() -> Option<Self> {
        backend::Backend::start().map(|backend| Self { backend })
    }

    /// Publish the newest desired overlay state. Non-blocking: stores the
    /// request and wakes the backend thread.
    pub fn update(&self, request: OverlayRequest) {
        self.backend.update(request);
    }
}

#[cfg(windows)]
#[path = "windows.rs"]
mod backend;

#[cfg(not(windows))]
#[path = "stub.rs"]
mod backend;
