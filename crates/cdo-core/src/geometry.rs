//! Pure geometry used by the settings UI now and by the overlay later.
//!
//! Overlay placement is always: scale the source image, center it inside the
//! monitor rectangle, then add the profile offset. Keeping this math free of
//! Win32/egui types makes it easy to test.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// Integer rectangle in physical pixels (monitor or window bounds).
pub struct RectI {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
}

/// Size of the overlay after applying the user scale, in physical pixels.
pub fn scaled_size(width: u32, height: u32, scale: f32) -> (i32, i32) {
    let scale = if scale.is_finite() {
        scale.clamp(0.0, 2.0)
    } else {
        1.0
    };
    if width == 0 || height == 0 || scale <= 0.0 {
        return (0, 0);
    }
    (
        ((width as f32 * scale).round() as i32).max(1),
        ((height as f32 * scale).round() as i32).max(1),
    )
}

/// Top-left corner for an already scaled bitmap of `width x height` pixels:
/// centered on the monitor plus the profile offset.
pub fn overlay_origin_for_size(
    monitor: RectI,
    width: i32,
    height: i32,
    offset_x: i32,
    offset_y: i32,
) -> (i32, i32) {
    let origin_x = i64::from(monitor.x)
        + (i64::from(monitor.width) - i64::from(width)) / 2
        + i64::from(offset_x);
    let origin_y = i64::from(monitor.y)
        + (i64::from(monitor.height) - i64::from(height)) / 2
        + i64::from(offset_y);
    (
        origin_x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        origin_y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    )
}

/// Clamp an offset to the monitor extent used by the placement sliders.
pub fn clamp_offset(offset: i32, monitor_extent: i32) -> i32 {
    let half = monitor_extent / 2;
    offset.clamp(-half, half.max(0))
}

/// Fit `source_width x source_height` inside `bounds` without distortion.
/// Returns a size that never exceeds the bounds.
pub fn fit_size(source_width: u32, source_height: u32, bounds: (f32, f32)) -> (f32, f32) {
    if source_width == 0
        || source_height == 0
        || !bounds.0.is_finite()
        || !bounds.1.is_finite()
        || bounds.0 <= 0.0
        || bounds.1 <= 0.0
    {
        return (0.0, 0.0);
    }

    let aspect = source_width as f32 / source_height as f32;
    let by_width = (bounds.0, bounds.0 / aspect);
    if by_width.1 <= bounds.1 {
        by_width
    } else {
        (bounds.1 * aspect, bounds.1)
    }
}
