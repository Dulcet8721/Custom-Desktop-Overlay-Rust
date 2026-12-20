//! Animated GIF decoding.
//!
//! Frames are produced by `image`'s GIF decoder, which already applies the
//! disposal methods (0–3) and returns full-canvas RGBA frames. Decoding runs
//! on the overlay thread when an animated image is loaded; playback itself
//! only re-uploads pre-decoded frames to a GPU texture on a timer.
//! Limits keep memory bounded: at most [`MAX_GIF_FRAMES`] frames and
//! [`MAX_GIF_TOTAL_PIXELS`] decoded pixels in total.

use std::io::Cursor;
use std::path::Path;

use image::AnimationDecoder;
use image::ImageFormat;
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;

use crate::media::MediaError;

/// Maximum number of frames decoded for an animated GIF.
pub const MAX_GIF_FRAMES: usize = 1000;
/// Total decoded RGBA pixels across all frames (48 MP ≈ 192 MiB of CPU RAM).
pub const MAX_GIF_TOTAL_PIXELS: u64 = 48_000_000;
/// Browser-compatible timing: GIF stores delays in centiseconds, and many
/// editors write 0 or 1 cs (0–10 ms) for "as fast as possible". Browsers play
/// such frames at 100 ms and never faster than 20 ms per frame; without this
/// normalization a 0-delay GIF plays at 100 fps instead of ~10 fps.
pub const MIN_FRAME_DELAY_MS: u32 = 20;
/// Upper bound for a normalized frame delay in milliseconds.
pub const MAX_FRAME_DELAY_MS: u32 = 10_000;
const ZERO_DELAY_FALLBACK_MS: u32 = 100;
/// Delays at or below this value (0–1 centisecond) are treated as 100 ms.
const SHORT_DELAY_THRESHOLD_MS: u32 = 10;

/// Longest side of frames decoded for the animated preview in Profile Settings.
pub const PREVIEW_MAX_SIDE: u32 = 256;
/// Limits for the animated preview only. Larger GIFs keep playing in the
/// overlay and simply show a static first frame in the settings preview.
pub const MAX_PREVIEW_ANIM_FRAMES: usize = 500;
/// Total downscaled RGBA pixels across all preview frames (24 MP ≈ 96 MiB).
pub const MAX_PREVIEW_ANIM_PIXELS: u64 = 24_000_000;

/// One decoded GIF frame with its normalized display delay.
pub struct GifFrame {
    /// Full-canvas RGBA8 frame.
    pub rgba: image::RgbaImage,
    /// Normalized frame delay in milliseconds.
    pub delay_ms: u32,
}

/// Fully decoded animated GIF.
pub struct DecodedGif {
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Frames in playback order.
    pub frames: Vec<GifFrame>,
}

/// Downscaled frames for the animated preview in Profile Settings.
pub struct GifPreviewData {
    /// Canvas width of the downscaled preview in pixels.
    pub width: u32,
    /// Canvas height of the downscaled preview in pixels.
    pub height: u32,
    /// RGBA8 frames, `width * height * 4` bytes each.
    pub frames: Vec<Vec<u8>>,
    /// Normalized delay for each preview frame in milliseconds.
    pub delays_ms: Vec<u32>,
}

fn normalize_delay_ms(numer: u32, denom: u32) -> u32 {
    let raw_delay_ms = numer
        .saturating_add(denom / 2)
        .checked_div(denom)
        .unwrap_or(0);
    if raw_delay_ms <= SHORT_DELAY_THRESHOLD_MS {
        ZERO_DELAY_FALLBACK_MS
    } else {
        raw_delay_ms.clamp(MIN_FRAME_DELAY_MS, MAX_FRAME_DELAY_MS)
    }
}

impl DecodedGif {
    /// True when the GIF has more than one frame.
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
}

/// Decode every frame of the GIF at `path`. Single-frame GIFs are returned as
/// one frame; callers can treat them as static images.
pub fn decode_gif(path: &Path) -> Result<DecodedGif, MediaError> {
    let info = crate::media::probe(path)?;
    let bytes = crate::media::read_limited(path)?;

    let decoder = GifDecoder::new(Cursor::new(bytes))
        .map_err(|error| MediaError::GifDecode(error.to_string()))?;
    let (width, height) = (info.width, info.height);
    let mut frames = Vec::new();
    let mut total_pixels: u64 = 0;

    // Enforce the frame and pixel limits while streaming the decoder so a
    // malicious or huge GIF cannot allocate all frames before being rejected.
    for frame in decoder.into_frames() {
        let frame = frame.map_err(|error| MediaError::GifFrameDecode(error.to_string()))?;
        if frames.len() >= MAX_GIF_FRAMES {
            return Err(MediaError::GifTooManyFrames {
                count: frames.len() + 1,
                limit: MAX_GIF_FRAMES,
            });
        }
        total_pixels =
            total_pixels.saturating_add(u64::from(width).saturating_mul(u64::from(height)));
        if total_pixels > MAX_GIF_TOTAL_PIXELS {
            return Err(MediaError::GifTooLarge {
                frames: frames.len() + 1,
                width,
                height,
                limit: MAX_GIF_TOTAL_PIXELS / 1_000_000,
            });
        }
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay_ms = normalize_delay_ms(numer, denom);
        let rgba = frame.into_buffer();
        // The decoder composites disposal onto the logical canvas, so every
        // frame must have the canvas size; reject anything else instead of
        // uploading mismatched textures.
        if rgba.width() != width || rgba.height() != height {
            return Err(MediaError::GifInconsistentDimensions);
        }
        frames.push(GifFrame { rgba, delay_ms });
    }

    if frames.is_empty() {
        return Err(MediaError::GifNoFrames);
    }

    Ok(DecodedGif {
        width,
        height,
        frames,
    })
}

/// Decode a downscaled animated preview. Returns `Ok(None)` for static GIFs
/// and for GIFs that exceed the preview animation limits (the caller keeps
/// the static first frame); `Err` only for unreadable or corrupt files.
pub fn decode_gif_preview(
    path: &Path,
    max_side: u32,
) -> Result<Option<GifPreviewData>, MediaError> {
    decode_gif_preview_limited(
        path,
        max_side,
        MAX_PREVIEW_ANIM_FRAMES,
        MAX_PREVIEW_ANIM_PIXELS,
    )
}

fn decode_gif_preview_limited(
    path: &Path,
    max_side: u32,
    max_frames: usize,
    max_pixels: u64,
) -> Result<Option<GifPreviewData>, MediaError> {
    let info = crate::media::probe(path)?;
    let bytes = crate::media::read_limited(path)?;
    let decoder = GifDecoder::new(Cursor::new(bytes))
        .map_err(|error| MediaError::GifDecode(error.to_string()))?;
    let (width, height) = crate::media::preview_dimensions_to(info.width, info.height, max_side);
    let mut frames = Vec::new();
    let mut delays_ms = Vec::new();
    let mut total_pixels: u64 = 0;

    for frame in decoder.into_frames() {
        let frame = match frame {
            Ok(frame) => frame,
            Err(error) => return Err(MediaError::GifFrameDecode(error.to_string())),
        };
        if frames.len() >= max_frames {
            return Ok(None);
        }
        total_pixels =
            total_pixels.saturating_add(u64::from(width).saturating_mul(u64::from(height)));
        if total_pixels > max_pixels {
            return Ok(None);
        }
        let (numer, denom) = frame.delay().numer_denom_ms();
        delays_ms.push(normalize_delay_ms(numer, denom));
        let rgba = frame.into_buffer();
        let scaled = if (width, height) != rgba.dimensions() {
            image::imageops::resize(&rgba, width, height, FilterType::Triangle)
        } else {
            rgba
        };
        frames.push(scaled.into_raw());
    }

    if frames.len() <= 1 {
        return Ok(None);
    }
    Ok(Some(GifPreviewData {
        width,
        height,
        frames,
        delays_ms,
    }))
}

/// True when the file header identifies a GIF (used by the overlay loader to
/// pick the animated decoder without decoding twice).
pub fn looks_like_gif(path: &Path) -> bool {
    image::ImageReader::open(path)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.format())
        == Some(ImageFormat::Gif)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use image::codecs::gif::GifEncoder;
    use std::fs;
    use std::fs::File;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_gif(label: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "cdo-gif-{}-{label}-{stamp}.gif",
            std::process::id()
        ))
    }

    fn write_gif(path: &Path, frames: &[(Rgba<u8>, u32)]) {
        let file = File::create(path).expect("create gif");
        let mut encoder = GifEncoder::new(file);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .ok();
        for (color, delay_ms) in frames {
            let image = image::RgbaImage::from_pixel(4, 4, *color);
            let frame = image::Frame::from_parts(
                image,
                0,
                0,
                image::Delay::from_numer_denom_ms(*delay_ms, 1),
            );
            encoder.encode_frame(frame).expect("encode gif frame");
        }
    }

    #[test]
    fn decodes_all_frames_with_delays() {
        let path = temp_gif("frames");
        write_gif(
            &path,
            &[
                (Rgba([255, 0, 0, 255]), 40),
                (Rgba([0, 255, 0, 255]), 80),
                (Rgba([0, 0, 255, 255]), 120),
            ],
        );
        let gif = decode_gif(&path).expect("decode gif");
        assert_eq!((gif.width, gif.height), (4, 4));
        assert_eq!(gif.frames.len(), 3);
        assert!(gif.is_animated());
        assert!((30..=50).contains(&gif.frames[0].delay_ms));
        assert!((70..=90).contains(&gif.frames[1].delay_ms));
        assert!((110..=130).contains(&gif.frames[2].delay_ms));
        assert_eq!(&gif.frames[0].rgba.as_raw()[..4], &[255, 0, 0, 255]);
        assert_eq!(&gif.frames[1].rgba.as_raw()[..4], &[0, 255, 0, 255]);
        assert_eq!(&gif.frames[2].rgba.as_raw()[..4], &[0, 0, 255, 255]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn zero_delay_frames_use_browser_fallback() {
        let path = temp_gif("zero-delay");
        write_gif(
            &path,
            &[
                (Rgba([255, 0, 0, 255]), 0),
                (Rgba([0, 255, 0, 255]), 0),
                (Rgba([0, 0, 255, 255]), 20),
            ],
        );
        let gif = decode_gif(&path).expect("decode zero-delay gif");
        assert_eq!(gif.frames.len(), 3);
        // 0 cs (0 ms) -> 100 ms like browsers; 2 cs (20 ms) stays 20 ms.
        assert_eq!(gif.frames[0].delay_ms, 100);
        assert_eq!(gif.frames[1].delay_ms, 100);
        assert_eq!(gif.frames[2].delay_ms, 20);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn single_frame_gif_is_not_animated() {
        let path = temp_gif("single");
        write_gif(&path, &[(Rgba([10, 20, 30, 255]), 100)]);
        let gif = decode_gif(&path).expect("decode single-frame gif");
        assert_eq!(gif.frames.len(), 1);
        assert!(!gif.is_animated());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn animated_preview_is_downscaled_and_limited() {
        let path = temp_gif("anim-preview");
        write_gif(
            &path,
            &[
                (Rgba([255, 0, 0, 255]), 40),
                (Rgba([0, 255, 0, 255]), 40),
                (Rgba([0, 0, 255, 255]), 40),
            ],
        );
        let preview = decode_gif_preview(&path, 2)
            .expect("decode preview")
            .expect("animated preview");
        assert_eq!((preview.width, preview.height), (2, 2));
        assert_eq!(preview.frames.len(), 3);
        assert_eq!(preview.delays_ms, vec![40, 40, 40]);
        assert_eq!(preview.frames[0].len(), 2 * 2 * 4);

        // Absurdly large animations fall back to the static first frame.
        assert!(
            decode_gif_preview_limited(&path, 2, 2, 1_000_000)
                .unwrap()
                .is_none()
        );
        assert!(
            decode_gif_preview_limited(&path, 2, 100, 8)
                .unwrap()
                .is_none()
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn static_gif_has_no_animated_preview() {
        let path = temp_gif("static-preview");
        write_gif(&path, &[(Rgba([1, 2, 3, 255]), 100)]);
        assert!(decode_gif_preview(&path, 256).unwrap().is_none());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn gif_preview_uses_first_frame() {
        let path = temp_gif("preview");
        write_gif(
            &path,
            &[(Rgba([200, 100, 50, 255]), 50), (Rgba([0, 0, 0, 255]), 50)],
        );
        let info = crate::media::probe(&path).expect("probe gif");
        assert_eq!(info.format, "GIF");
        let preview = crate::media::decode_preview(&path).expect("preview gif");
        assert_eq!((preview.width, preview.height), (4, 4));
        assert_eq!(&preview.rgba[..4], &[200, 100, 50, 255]);
        assert!(looks_like_gif(&path));
        let _ = fs::remove_file(path);
    }
}
