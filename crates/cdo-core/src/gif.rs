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
use image::ImageDecoder;
use image::ImageFormat;
use image::Limits;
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

fn gif_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(crate::media::MAX_DIMENSION);
    limits.max_image_height = Some(crate::media::MAX_DIMENSION);
    limits.max_alloc = Some(
        crate::media::MAX_PIXELS
            .saturating_mul(4)
            .saturating_add(32 * 1024 * 1024),
    );
    limits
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
    let _ = crate::media::probe(path)?;
    let bytes = crate::media::read_limited(path)?;

    let mut decoder = GifDecoder::new(Cursor::new(bytes))
        .map_err(|error| MediaError::GifDecode(error.to_string()))?;
    decoder
        .set_limits(gif_limits())
        .map_err(|error| MediaError::GifDecode(error.to_string()))?;
    let (width, height) = decoder.dimensions();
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
    let _ = crate::media::probe(path)?;
    let bytes = crate::media::read_limited(path)?;
    let mut decoder = GifDecoder::new(Cursor::new(bytes))
        .map_err(|error| MediaError::GifDecode(error.to_string()))?;
    decoder
        .set_limits(gif_limits())
        .map_err(|error| MediaError::GifDecode(error.to_string()))?;
    let (source_width, source_height) = decoder.dimensions();
    let (width, height) =
        crate::media::preview_dimensions_to(source_width, source_height, max_side);
    let source_pixels = u64::from(source_width).saturating_mul(u64::from(source_height));
    let mut frames = Vec::new();
    let mut delays_ms = Vec::new();
    let mut total_pixels: u64 = 0;
    let mut total_source_pixels: u64 = 0;
    let mut frames_iter = decoder.into_frames();

    loop {
        let Some(frame) = frames_iter.next() else {
            break;
        };
        if frames.len() >= max_frames {
            return Ok(None);
        }
        let frame = frame.map_err(|error| MediaError::GifFrameDecode(error.to_string()))?;
        total_source_pixels = total_source_pixels.saturating_add(source_pixels);
        if total_source_pixels > MAX_GIF_TOTAL_PIXELS {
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
