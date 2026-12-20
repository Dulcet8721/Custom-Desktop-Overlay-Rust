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
    (
        (width as f32 * scale).round().max(0.0) as i32,
        (height as f32 * scale).round().max(0.0) as i32,
    )
}

/// Top-left corner of the scaled image on the monitor: centered plus offset.
/// The overlay itself works with already scaled bitmaps via
/// [`overlay_origin_for_size`]; this variant is kept for callers that only
/// know the source image size.
#[allow(dead_code)]
pub fn overlay_origin(
    monitor: RectI,
    image_width: u32,
    image_height: u32,
    scale: f32,
    offset_x: i32,
    offset_y: i32,
) -> (i32, i32) {
    let (width, height) = scaled_size(image_width, image_height, scale);
    overlay_origin_for_size(monitor, width, height, offset_x, offset_y)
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
    (
        monitor
            .x
            .saturating_add((monitor.width.saturating_sub(width)) / 2)
            .saturating_add(offset_x),
        monitor
            .y
            .saturating_add((monitor.height.saturating_sub(height)) / 2)
            .saturating_add(offset_y),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_rounding_and_limits() {
        assert_eq!(scaled_size(1920, 1080, 0.5), (960, 540));
        assert_eq!(scaled_size(1920, 1080, 1.0), (1920, 1080));
        assert_eq!(scaled_size(1920, 1080, 0.0), (0, 0));
        assert_eq!(scaled_size(1920, 1080, 3.0), (3840, 2160));
        assert_eq!(scaled_size(1920, 1080, f32::NAN), (1920, 1080));
        // Nearest-pixel rounding is kept for the new overlay; the GPU quad
        // origin is then snapped to integer pixels so odd sizes never blur.
        assert_eq!(scaled_size(8, 8, 0.99), (8, 8));
        assert_eq!(scaled_size(8, 8, 0.6), (5, 5));
        assert_eq!(scaled_size(8, 8, 0.3), (2, 2));
    }

    #[test]
    fn overlay_is_centered_then_offset() {
        let monitor = RectI {
            x: 100,
            y: 50,
            width: 1920,
            height: 1080,
        };
        assert_eq!(overlay_origin(monitor, 800, 600, 1.0, 0, 0), (660, 290));
        assert_eq!(overlay_origin(monitor, 800, 600, 1.0, 10, -20), (670, 270));
        assert_eq!(
            overlay_origin_for_size(monitor, 400, 300, 10, -20),
            (870, 420)
        );
    }

    #[test]
    fn offset_is_clamped_to_half_monitor() {
        assert_eq!(clamp_offset(2000, 1920), 960);
        assert_eq!(clamp_offset(-2000, 1920), -960);
        assert_eq!(clamp_offset(100, 1920), 100);
    }

    #[test]
    fn fit_preserves_aspect_ratio() {
        let (width, height) = fit_size(1920, 1080, (300.0, 150.0));
        assert!((width - 266.6667).abs() < 0.01);
        assert_eq!(height, 150.0);

        let (width, height) = fit_size(1000, 1000, (300.0, 150.0));
        assert_eq!((width, height), (150.0, 150.0));

        assert_eq!(fit_size(0, 100, (300.0, 150.0)), (0.0, 0.0));
    }
}
