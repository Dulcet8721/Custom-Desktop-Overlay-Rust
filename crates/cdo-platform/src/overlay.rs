//! Click-through overlay façade trait and request DTO.

use std::path::PathBuf;

use cdo_core::geometry::RectI;

/// Description of what the overlay should show right now.
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayRequest {
    /// Image file to display, or `None` to clear.
    pub image: Option<PathBuf>,
    /// Uniform scale factor.
    pub scale: f32,
    /// Target monitor rectangle in physical pixels.
    pub monitor: Option<RectI>,
    /// Horizontal offset from the monitor center in physical pixels.
    pub offset_x: i32,
    /// Vertical offset from the monitor center in physical pixels.
    pub offset_y: i32,
    /// Whether the overlay is visible.
    pub visible: bool,
    /// Bumped when the image file is re-picked, forcing a reload.
    pub reload_token: u64,
}

/// Handle of the background overlay backend.
pub trait OverlayService {
    /// Publish the newest desired overlay state. Non-blocking.
    fn update(&self, request: OverlayRequest);
}
