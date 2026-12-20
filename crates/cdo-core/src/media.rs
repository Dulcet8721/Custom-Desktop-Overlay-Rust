//! Image probing and preview/full decoding without any UI types.

use std::fs;
use std::fs::File;
use std::io::{self, Cursor, Read};
use std::path::Path;

use image::imageops::FilterType;
use image::{ImageFormat, ImageReader};

/// Maximum accepted image file size in bytes (64 MiB).
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum accepted image dimension on either side in pixels.
pub const MAX_DIMENSION: u32 = 16_384;
/// Maximum accepted total pixel count.
pub const MAX_PIXELS: u64 = 40_000_000;
/// Longest side of a cached preview image in pixels.
pub const PREVIEW_MAX_SIDE: u32 = 512;

#[derive(Clone, Copy, Debug, PartialEq)]
/// Decoded image metadata.
pub struct ImageInfo {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Human-readable format name (`PNG`, `JPEG`, `GIF`, ...).
    pub format: &'static str,
    /// File size in bytes.
    pub bytes: u64,
    /// Filled in for animated GIFs once the preview decoder has read the
    /// frames; `None` for static images and for GIFs that fall back to a
    /// static preview because they exceed the preview limits.
    pub animation: Option<AnimationInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// Frame count and total duration of an animated preview.
pub struct AnimationInfo {
    /// Number of frames in the animation.
    pub frames: u32,
    /// Total animation duration in milliseconds.
    pub duration_ms: u64,
}

impl ImageInfo {
    /// Single-line metadata summary shown in the UI.
    pub fn metadata_label(&self) -> String {
        let mut label = format!(
            "{}×{} · {} · {}",
            self.width,
            self.height,
            self.format,
            human_size(self.bytes)
        );
        if let Some(animation) = self.animation {
            let seconds = animation.duration_ms as f64 / 1000.0;
            let fps = if animation.duration_ms > 0 {
                f64::from(animation.frames) * 1000.0 / animation.duration_ms as f64
            } else {
                0.0
            };
            label.push_str(&format!(" · {seconds:.1} s · {fps:.1} fps"));
        }
        label
    }
}

/// Decoded preview image scaled to fit the preview limit.
pub struct DecodedPreview {
    /// Metadata of the original image.
    pub info: ImageInfo,
    /// Preview width in pixels.
    pub width: u32,
    /// Preview height in pixels.
    pub height: u32,
    /// RGBA8 pixel data, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

/// Error returned when probing or decoding an image or GIF.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    /// The file does not exist.
    #[error("file not found")]
    NotFound,
    /// Reading the file was denied by the OS.
    #[error("access denied")]
    AccessDenied,
    /// Another I/O error while reading the file.
    #[error("cannot read file: {0}")]
    Io(String),
    /// The path exists but is not a regular file.
    #[error("path is not a file")]
    NotAFile,
    /// The file has zero bytes.
    #[error("file is empty")]
    EmptyFile,
    /// The file exceeds [`MAX_FILE_BYTES`].
    #[error("file is too large ({size}), limit is {limit}")]
    TooLarge {
        /// Human-readable actual size.
        size: String,
        /// Human-readable limit.
        limit: String,
    },
    /// The image container format could not be detected.
    #[error("cannot detect image format: {0}")]
    DetectFormat(String),
    /// The image format is not recognized.
    #[error("unknown image format")]
    UnknownFormat,
    /// The image format is not PNG, JPEG or GIF.
    #[error("unsupported image format: {0} (only PNG, JPEG and GIF are supported)")]
    UnsupportedFormat(String),
    /// Image dimensions could not be read from the header.
    #[error("cannot read image dimensions: {0}")]
    ReadDimensions(String),
    /// The file grew past the limit between probing and reading.
    #[error("file changed while it was being read")]
    FileChanged,
    /// The image decoder rejected the file.
    #[error("cannot decode image: {0}")]
    Decode(String),
    /// Width or height is zero.
    #[error("image has zero size")]
    ZeroSize,
    /// One side exceeds [`MAX_DIMENSION`].
    #[error("image is too large: {width}×{height} (max side {max})")]
    TooLargeSide {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
        /// Maximum allowed side length.
        max: u32,
    },
    /// Total pixel count exceeds [`MAX_PIXELS`].
    #[error("image is too large: {width}×{height} ({megapixels} megapixels, limit {limit})")]
    TooManyPixels {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
        /// Total pixels in megapixels (rounded down).
        megapixels: u64,
        /// Limit in megapixels.
        limit: u64,
    },
    /// The GIF container could not be decoded.
    #[error("cannot decode GIF: {0}")]
    GifDecode(String),
    /// A GIF frame could not be decoded.
    #[error("cannot decode GIF frames: {0}")]
    GifFrameDecode(String),
    /// The GIF contains no frames.
    #[error("GIF has no frames")]
    GifNoFrames,
    /// The GIF exceeds [`crate::gif::MAX_GIF_FRAMES`].
    #[error("GIF has too many frames ({count}), limit is {limit}")]
    GifTooManyFrames {
        /// Number of frames in the file.
        count: usize,
        /// Maximum number of frames.
        limit: usize,
    },
    /// The decoded GIF exceeds [`crate::gif::MAX_GIF_TOTAL_PIXELS`].
    #[error(
        "animated GIF is too large ({frames} frames of {width}×{height}), limit is {limit} megapixels total"
    )]
    GifTooLarge {
        /// Number of frames in the file.
        frames: usize,
        /// Canvas width in pixels.
        width: u32,
        /// Canvas height in pixels.
        height: u32,
        /// Limit in megapixels.
        limit: u64,
    },
    /// GIF frames have different canvas dimensions.
    #[error("GIF frames have inconsistent dimensions")]
    GifInconsistentDimensions,
}

/// Convert an I/O error to a short, human-readable media error.
fn map_io_error(error: io::Error) -> MediaError {
    match error.kind() {
        io::ErrorKind::NotFound => MediaError::NotFound,
        io::ErrorKind::PermissionDenied => MediaError::AccessDenied,
        _ => MediaError::Io(error.to_string()),
    }
}

/// Read only the header: cheap enough to run before accepting a file.
pub fn probe(path: &Path) -> Result<ImageInfo, MediaError> {
    let metadata = fs::metadata(path).map_err(map_io_error)?;
    if !metadata.is_file() {
        return Err(MediaError::NotAFile);
    }
    if metadata.len() == 0 {
        return Err(MediaError::EmptyFile);
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(MediaError::TooLarge {
            size: human_size(metadata.len()),
            limit: human_size(MAX_FILE_BYTES),
        });
    }

    let reader = ImageReader::open(path)
        .map_err(map_io_error)?
        .with_guessed_format()
        .map_err(|error| MediaError::DetectFormat(error.to_string()))?;
    let format = reader.format().ok_or(MediaError::UnknownFormat)?;
    validate_format(format)?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| MediaError::ReadDimensions(error.to_string()))?;
    validate_dimensions(width, height)?;

    Ok(ImageInfo {
        width,
        height,
        format: format_name(format),
        bytes: metadata.len(),
        animation: None,
    })
}

/// Read a whole image file into memory, enforcing the size limit. The handle
/// is closed right after the read, so the file can be renamed or replaced.
pub(crate) fn read_limited(path: &Path) -> Result<Vec<u8>, MediaError> {
    let file = File::open(path).map_err(map_io_error)?;
    let metadata = file.metadata().map_err(map_io_error)?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(MediaError::FileChanged);
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(map_io_error)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(MediaError::FileChanged);
    }
    Ok(bytes)
}

fn decode_rgba8(path: &Path) -> Result<(ImageInfo, image::RgbaImage), MediaError> {
    let info = probe(path)?;
    let bytes = read_limited(path)?;

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| MediaError::DetectFormat(error.to_string()))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(
        MAX_PIXELS
            .saturating_mul(4)
            .saturating_add(32 * 1024 * 1024),
    );
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|error| MediaError::Decode(error.to_string()))?;
    let width = decoded.width();
    let height = decoded.height();
    validate_dimensions(width, height)?;
    let rgba = decoded.into_rgba8();
    Ok((
        ImageInfo {
            width,
            height,
            format: info.format,
            bytes: info.bytes,
            animation: None,
        },
        rgba,
    ))
}

/// Decode the whole image into RGBA8 after validating format, size and
/// pixel limits. The file is read fully into memory and closed immediately,
/// so the image can be renamed or replaced on disk while the app is running.
pub fn decode_preview(path: &Path) -> Result<DecodedPreview, MediaError> {
    let (info, rgba) = decode_rgba8(path)?;
    let (width, height) = preview_dimensions(info.width, info.height);
    let rgba = if width == info.width && height == info.height {
        rgba
    } else {
        image::imageops::resize(&rgba, width, height, FilterType::Triangle)
    };
    Ok(DecodedPreview {
        info,
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Decode the whole image into an RGBA8 image after validating limits.
pub fn decode_full(path: &Path) -> Result<image::RgbaImage, MediaError> {
    Ok(decode_rgba8(path)?.1)
}

/// Image ready for the overlay backend: either one static RGBA frame or an
/// animated GIF with pre-decoded frames and per-frame delays.
pub enum OverlaySource {
    /// Single static RGBA frame.
    Static(image::RgbaImage),
    /// Pre-decoded animated GIF frames.
    Animated(crate::gif::DecodedGif),
}

/// Decode `path` for the overlay. GIFs with more than one frame are returned
/// as an animation; static GIFs and other formats as one RGBA image.
pub fn load_overlay_source(path: &Path) -> Result<OverlaySource, MediaError> {
    if crate::gif::looks_like_gif(path) {
        let gif = crate::gif::decode_gif(path)?;
        if gif.is_animated() {
            return Ok(OverlaySource::Animated(gif));
        }
        let mut gif = gif;
        let frame = gif.frames.pop().ok_or(MediaError::GifNoFrames)?;
        return Ok(OverlaySource::Static(frame.rgba));
    }
    decode_full(path).map(OverlaySource::Static)
}

/// Size of a preview preserving aspect ratio, limited to [`PREVIEW_MAX_SIDE`].
pub fn preview_dimensions(width: u32, height: u32) -> (u32, u32) {
    preview_dimensions_to(width, height, PREVIEW_MAX_SIDE)
}

/// Size of a preview preserving aspect ratio, limited to `max_side`.
pub fn preview_dimensions_to(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (width, height);
    }
    let longest = width.max(height);
    if longest <= max_side {
        return (width, height);
    }
    let scale = f64::from(max_side) / f64::from(longest);
    let scaled_width = (f64::from(width) * scale).round().max(1.0) as u32;
    let scaled_height = (f64::from(height) * scale).round().max(1.0) as u32;
    (scaled_width, scaled_height)
}

/// Format a byte count as a compact human-readable size.
pub fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn validate_format(format: ImageFormat) -> Result<(), MediaError> {
    match format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif => Ok(()),
        other => Err(MediaError::UnsupportedFormat(format_name(other).to_owned())),
    }
}

fn validate_dimensions(width: u32, height: u32) -> Result<(), MediaError> {
    if width == 0 || height == 0 {
        return Err(MediaError::ZeroSize);
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(MediaError::TooLargeSide {
            width,
            height,
            max: MAX_DIMENSION,
        });
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > MAX_PIXELS {
        return Err(MediaError::TooManyPixels {
            width,
            height,
            megapixels: pixels / 1_000_000,
            limit: MAX_PIXELS / 1_000_000,
        });
    }
    Ok(())
}

fn format_name(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Gif => "GIF",
        ImageFormat::WebP => "WebP",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::Ico => "ICO",
        _ => "image",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(label: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "cdo-image-{}-{label}-{stamp}.png",
            std::process::id()
        ))
    }

    #[test]
    fn preview_keeps_small_images_and_scales_large_ones() {
        assert_eq!(preview_dimensions(320, 200), (320, 200));
        assert_eq!(preview_dimensions(1920, 1080), (512, 288));
        assert_eq!(preview_dimensions(1080, 1920), (288, 512));
    }

    #[test]
    fn human_size_formats_units() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn probe_and_decode_a_png() {
        let path = temp_path("decode");
        RgbaImage::from_pixel(4, 2, Rgba([255, 0, 0, 255]))
            .save(&path)
            .expect("save test png");

        let info = probe(&path).expect("probe png");
        assert_eq!(info.width, 4);
        assert_eq!(info.height, 2);
        assert_eq!(info.format, "PNG");

        let decoded = decode_preview(&path).expect("decode png");
        assert_eq!((decoded.width, decoded.height), (4, 2));
        assert_eq!(decoded.rgba.len(), 4 * 2 * 4);
        assert_eq!(&decoded.rgba[..4], &[255, 0, 0, 255]);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_invalid_dimensions() {
        assert!(validate_dimensions(0, 10).is_err());
        assert!(validate_dimensions(9_000, 9_000).is_err());
        assert!(validate_dimensions(1_000, 1_000).is_ok());
    }

    #[test]
    fn metadata_label_appends_gif_duration_and_fps() {
        let info = ImageInfo {
            width: 100,
            height: 50,
            format: "GIF",
            bytes: 2048,
            animation: Some(AnimationInfo {
                frames: 30,
                duration_ms: 2500,
            }),
        };
        assert_eq!(
            info.metadata_label(),
            "100×50 · GIF · 2.0 KB · 2.5 s · 12.0 fps"
        );
        let still = ImageInfo {
            width: 10,
            height: 10,
            format: "PNG",
            bytes: 512,
            animation: None,
        };
        assert_eq!(still.metadata_label(), "10×10 · PNG · 512 B");
    }

    #[test]
    fn missing_file_reports_plain_error() {
        let path = temp_path("missing");
        let _ = fs::remove_file(&path);
        assert_eq!(probe(&path).unwrap_err().to_string(), "file not found");
        assert_eq!(
            decode_full(&path).err().map(|error| error.to_string()),
            Some("file not found".to_owned())
        );
    }

    #[test]
    fn decode_full_returns_rgba_pixels() {
        let path = temp_path("full");
        RgbaImage::from_pixel(3, 2, Rgba([200, 100, 50, 128]))
            .save(&path)
            .expect("save test png");
        let image = decode_full(&path).expect("decode full image");
        assert_eq!((image.width(), image.height()), (3, 2));
        assert_eq!(image.as_raw(), &[200, 100, 50, 128].repeat(6));
        let _ = fs::remove_file(path);
    }
}
