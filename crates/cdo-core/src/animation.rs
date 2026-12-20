//! Animated GIF and WebP decoding.
//!
//! Frames are produced by `image`'s GIF and WebP decoders, which composite
//! effects and return full-canvas RGBA frames. Decoding runs on the overlay
//! thread when an animated image is loaded; playback itself only re-uploads
//! pre-decoded frames to a GPU texture on a timer.
//! Limits keep memory bounded: at most [`MAX_ANIMATION_FRAMES`] frames and
//! [`MAX_ANIMATION_TOTAL_PIXELS`] decoded pixels in total.

use std::io::Cursor;
use std::path::Path;

use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, Frames, ImageDecoder, ImageFormat, Limits};

use crate::media::MediaError;

/// Maximum number of frames decoded for an animated image.
pub const MAX_ANIMATION_FRAMES: usize = 1000;
/// Total decoded RGBA pixels across all frames (48 MP ≈ 192 MiB of CPU RAM).
pub const MAX_ANIMATION_TOTAL_PIXELS: u64 = 48_000_000;
/// Minimum normalized frame delay in milliseconds.
pub const MIN_FRAME_DELAY_MS: u32 = 20;
/// Upper bound for a normalized frame delay in milliseconds.
pub const MAX_FRAME_DELAY_MS: u32 = 10_000;
const ZERO_DELAY_FALLBACK_MS: u32 = 100;
/// Delays at or below this value (0–1 centisecond) are treated as 100 ms for
/// GIF, matching browser behavior. GIF stores delays in centiseconds, and many
/// editors write 0 or 1 cs (0–10 ms) for "as fast as possible".
const SHORT_DELAY_THRESHOLD_MS: u32 = 10;

/// Longest side of frames decoded for the animated preview in Profile Settings.
pub const PREVIEW_MAX_SIDE: u32 = 256;
/// Limits for the animated preview only. Larger animations keep playing in
/// the overlay and simply show a static first frame in the settings preview.
pub const MAX_PREVIEW_ANIM_FRAMES: usize = 500;
/// Total downscaled RGBA pixels across all preview frames (24 MP ≈ 96 MiB).
pub const MAX_PREVIEW_ANIM_PIXELS: u64 = 24_000_000;

/// One decoded animation frame with its normalized display delay.
pub struct AnimationFrame {
    /// Full-canvas RGBA8 frame.
    pub rgba: image::RgbaImage,
    /// Normalized frame delay in milliseconds.
    pub delay_ms: u32,
}

/// Fully decoded animated image.
pub struct DecodedAnimation {
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Frames in playback order.
    pub frames: Vec<AnimationFrame>,
}

/// Downscaled frames for the animated preview in Profile Settings.
pub struct AnimationPreviewData {
    /// Canvas width of the downscaled preview in pixels.
    pub width: u32,
    /// Canvas height of the downscaled preview in pixels.
    pub height: u32,
    /// RGBA8 frames, `width * height * 4` bytes each.
    pub frames: Vec<Vec<u8>>,
    /// Normalized delay for each preview frame in milliseconds.
    pub delays_ms: Vec<u32>,
}

fn decoder_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(crate::media::MAX_DIMENSION);
    limits.max_image_height = Some(crate::media::MAX_DIMENSION);
    limits.max_alloc = Some(crate::media::MAX_DECODE_ALLOC);
    limits
}

fn raw_delay_ms(numer: u32, denom: u32) -> u32 {
    numer
        .saturating_add(denom / 2)
        .checked_div(denom)
        .unwrap_or(0)
}

fn normalize_delay_ms(numer: u32, denom: u32, gif_timing: bool) -> u32 {
    let raw_delay_ms = raw_delay_ms(numer, denom);
    if raw_delay_ms == 0 || (gif_timing && raw_delay_ms <= SHORT_DELAY_THRESHOLD_MS) {
        ZERO_DELAY_FALLBACK_MS
    } else {
        raw_delay_ms.clamp(MIN_FRAME_DELAY_MS, MAX_FRAME_DELAY_MS)
    }
}

enum FramesIter {
    Gif(Frames<'static>),
    WebP(Frames<'static>),
}

impl Iterator for FramesIter {
    type Item = image::ImageResult<image::Frame>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Gif(frames) => frames.next(),
            Self::WebP(frames) => frames.next(),
        }
    }
}

enum OpenedAnimation {
    Frames {
        format: ImageFormat,
        width: u32,
        height: u32,
        frames: FramesIter,
    },
    Single(image::RgbaImage),
    Static,
}

fn open_animation_bytes(
    bytes: Vec<u8>,
    decode_static: bool,
) -> Result<OpenedAnimation, MediaError> {
    let format =
        image::guess_format(&bytes).map_err(|error| MediaError::DetectFormat(error.to_string()))?;
    match format {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes))
                .map_err(|error| MediaError::AnimationDecode(error.to_string()))?;
            decoder
                .set_limits(decoder_limits())
                .map_err(|error| MediaError::AnimationDecode(error.to_string()))?;
            let (width, height) = decoder.dimensions();
            crate::media::validate_dimensions(width, height)?;
            let frames: Frames<'static> = decoder.into_frames();
            Ok(OpenedAnimation::Frames {
                format,
                width,
                height,
                frames: FramesIter::Gif(frames),
            })
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(Cursor::new(bytes))
                .map_err(|error| MediaError::AnimationDecode(error.to_string()))?;
            let (width, height) = decoder.dimensions();
            crate::media::validate_dimensions(width, height)?;
            if decoder.has_animation() {
                let frames: Frames<'static> = decoder.into_frames();
                Ok(OpenedAnimation::Frames {
                    format,
                    width,
                    height,
                    frames: FramesIter::WebP(frames),
                })
            } else if decode_static {
                let rgba = DynamicImage::from_decoder(decoder)
                    .map_err(|error| MediaError::Decode(error.to_string()))?
                    .into_rgba8();
                Ok(OpenedAnimation::Single(rgba))
            } else {
                Ok(OpenedAnimation::Static)
            }
        }
        other => Err(MediaError::UnsupportedFormat(
            crate::media::format_name(other).to_owned(),
        )),
    }
}

impl DecodedAnimation {
    /// True when the animation has more than one frame.
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
}

/// Decode every frame of an animated GIF or WebP image at `path`. Single-frame
/// animations are returned as one frame; callers can treat them as static.
pub fn decode_animation(path: &Path) -> Result<DecodedAnimation, MediaError> {
    let _ = crate::media::probe(path)?;
    let bytes = crate::media::read_limited(path)?;

    match open_animation_bytes(bytes, true)? {
        OpenedAnimation::Single(rgba) => {
            let width = rgba.width();
            let height = rgba.height();
            Ok(DecodedAnimation {
                width,
                height,
                frames: vec![AnimationFrame { rgba, delay_ms: 0 }],
            })
        }
        OpenedAnimation::Frames {
            format,
            width,
            height,
            frames,
        } => {
            let canvas_pixels = u64::from(width).saturating_mul(u64::from(height));
            let mut decoded = Vec::new();
            let mut total_pixels: u64 = 0;
            let mut frames_iter = frames;

            // Enforce the frame and pixel limits while streaming the decoder
            // so a malicious or huge animation cannot allocate all frames
            // before being rejected.
            loop {
                let Some(frame) = frames_iter.next() else {
                    break;
                };
                let frame =
                    frame.map_err(|error| MediaError::AnimationFrameDecode(error.to_string()))?;
                if decoded.len() >= MAX_ANIMATION_FRAMES {
                    return Err(MediaError::AnimationTooManyFrames {
                        count: decoded.len() + 1,
                        limit: MAX_ANIMATION_FRAMES,
                    });
                }
                total_pixels = total_pixels.saturating_add(canvas_pixels);
                if total_pixels > MAX_ANIMATION_TOTAL_PIXELS {
                    return Err(MediaError::AnimationTooLarge {
                        frames: decoded.len() + 1,
                        width,
                        height,
                        limit: MAX_ANIMATION_TOTAL_PIXELS / 1_000_000,
                    });
                }
                let (numer, denom) = frame.delay().numer_denom_ms();
                let delay_ms = normalize_delay_ms(numer, denom, format == ImageFormat::Gif);
                let rgba = frame.into_buffer();
                // The decoder composites disposal onto the logical canvas, so
                // every frame must have the canvas size; reject anything else
                // instead of uploading mismatched textures.
                if rgba.width() != width || rgba.height() != height {
                    return Err(MediaError::AnimationInconsistentDimensions);
                }
                decoded.push(AnimationFrame { rgba, delay_ms });
            }

            if decoded.is_empty() {
                return Err(MediaError::AnimationNoFrames);
            }
            Ok(DecodedAnimation {
                width,
                height,
                frames: decoded,
            })
        }
        OpenedAnimation::Static => Err(MediaError::AnimationNoFrames),
    }
}

/// Decode a downscaled animated preview. Returns `Ok(None)` for static images
/// and for animations that exceed the preview limits (the caller keeps the
/// static first frame); `Err` only for unreadable or corrupt files.
pub fn decode_animation_preview(
    path: &Path,
    max_side: u32,
) -> Result<Option<AnimationPreviewData>, MediaError> {
    decode_animation_preview_limited(
        path,
        max_side,
        MAX_PREVIEW_ANIM_FRAMES,
        MAX_PREVIEW_ANIM_PIXELS,
    )
}

fn decode_animation_preview_limited(
    path: &Path,
    max_side: u32,
    max_frames: usize,
    max_pixels: u64,
) -> Result<Option<AnimationPreviewData>, MediaError> {
    let _ = crate::media::probe(path)?;
    let bytes = crate::media::read_limited(path)?;
    let (format, source_width, source_height, frames_iter) =
        match open_animation_bytes(bytes, false)? {
            OpenedAnimation::Single(_) | OpenedAnimation::Static => return Ok(None),
            OpenedAnimation::Frames {
                format,
                width,
                height,
                frames,
            } => (format, width, height, frames),
        };
    let (width, height) =
        crate::media::preview_dimensions_to(source_width, source_height, max_side);
    let source_pixels = u64::from(source_width).saturating_mul(u64::from(source_height));
    let mut frames = Vec::new();
    let mut delays_ms = Vec::new();
    let mut total_pixels: u64 = 0;
    let mut total_source_pixels: u64 = 0;
    let mut frames_iter = frames_iter;

    loop {
        let Some(frame) = frames_iter.next() else {
            break;
        };
        if frames.len() >= max_frames {
            return Ok(None);
        }
        let frame = frame.map_err(|error| MediaError::AnimationFrameDecode(error.to_string()))?;
        total_source_pixels = total_source_pixels.saturating_add(source_pixels);
        if total_source_pixels > MAX_ANIMATION_TOTAL_PIXELS {
            return Ok(None);
        }
        total_pixels =
            total_pixels.saturating_add(u64::from(width).saturating_mul(u64::from(height)));
        if total_pixels > max_pixels {
            return Ok(None);
        }
        let (numer, denom) = frame.delay().numer_denom_ms();
        delays_ms.push(normalize_delay_ms(numer, denom, format == ImageFormat::Gif));
        let rgba = frame.into_buffer();
        if rgba.width() != source_width || rgba.height() != source_height {
            return Err(MediaError::AnimationInconsistentDimensions);
        }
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
    Ok(Some(AnimationPreviewData {
        width,
        height,
        frames,
        delays_ms,
    }))
}

/// True when the file header identifies an animation-capable format (GIF or
/// WebP) used by the overlay and preview loaders without decoding twice.
pub fn looks_like_animation(path: &Path) -> bool {
    image::ImageReader::open(path)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.format())
        .is_some_and(|format| matches!(format, ImageFormat::Gif | ImageFormat::WebP))
}
