//! Image probing and preview/full decoding without any UI types.

use std::fs;
use std::io::{self, Cursor};
use std::path::Path;

use image::imageops::FilterType;
use image::{ImageFormat, ImageReader};

pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_DIMENSION: u32 = 16_384;
pub const MAX_PIXELS: u64 = 40_000_000;
pub const PREVIEW_MAX_SIDE: u32 = 512;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageInfo {
    pub width: u32,
    pub height: u32,
    pub format: &'static str,
    pub bytes: u64,
    /// Filled in for animated GIFs once the preview decoder has read the
    /// frames; `None` for static images and for GIFs that fall back to a
    /// static preview because they exceed the preview limits.
    pub animation: Option<AnimationInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationInfo {
    pub frames: u32,
    pub duration_ms: u64,
}

impl ImageInfo {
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

pub struct DecodedPreview {
    pub info: ImageInfo,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Short, human-readable text for the common file errors; anything else keeps
/// the technical details.
fn describe_io_error(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "file not found".to_owned(),
        io::ErrorKind::PermissionDenied => "access denied".to_owned(),
        _ => format!("cannot read file: {error}"),
    }
}

/// Read only the header: cheap enough to run before accepting a file.
pub fn probe(path: &Path) -> Result<ImageInfo, String> {
    let metadata = fs::metadata(path).map_err(|error| describe_io_error(&error))?;
    if !metadata.is_file() {
        return Err("path is not a file".to_owned());
    }
    if metadata.len() == 0 {
        return Err("file is empty".to_owned());
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(format!(
            "file is too large ({}), limit is {}",
            human_size(metadata.len()),
            human_size(MAX_FILE_BYTES)
        ));
    }

    let reader = ImageReader::open(path)
        .map_err(|error| describe_io_error(&error))?
        .with_guessed_format()
        .map_err(|error| format!("cannot detect image format: {error}"))?;
    let format = reader
        .format()
        .ok_or_else(|| "unknown image format".to_owned())?;
    validate_format(format)?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| format!("cannot read image dimensions: {error}"))?;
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
pub(crate) fn read_limited(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = fs::read(path).map_err(|error| describe_io_error(&error))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("file changed while it was being read".to_owned());
    }
    Ok(bytes)
}

fn decode_rgba8(path: &Path) -> Result<(ImageInfo, image::RgbaImage), String> {
    let info = probe(path)?;
    let bytes = read_limited(path)?;

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("cannot detect image format: {error}"))?;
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
        .map_err(|error| format!("cannot decode image: {error}"))?;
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
pub fn decode_preview(path: &Path) -> Result<DecodedPreview, String> {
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

pub fn decode_full(path: &Path) -> Result<image::RgbaImage, String> {
    Ok(decode_rgba8(path)?.1)
}

/// Image ready for the overlay backend: either one static RGBA frame or an
/// animated GIF with pre-decoded frames and per-frame delays.
pub enum OverlaySource {
    Static(image::RgbaImage),
    Animated(crate::gif::DecodedGif),
}

/// Decode `path` for the overlay. GIFs with more than one frame are returned
/// as an animation; static GIFs and other formats as one RGBA image.
pub fn load_overlay_source(path: &Path) -> Result<OverlaySource, String> {
    if crate::gif::looks_like_gif(path) {
        let gif = crate::gif::decode_gif(path)?;
        if gif.is_animated() {
            return Ok(OverlaySource::Animated(gif));
        }
        let mut gif = gif;
        let frame = gif
            .frames
            .pop()
            .ok_or_else(|| "GIF has no frames".to_owned())?;
        return Ok(OverlaySource::Static(frame.rgba));
    }
    decode_full(path).map(OverlaySource::Static)
}

pub fn preview_dimensions(width: u32, height: u32) -> (u32, u32) {
    preview_dimensions_to(width, height, PREVIEW_MAX_SIDE)
}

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

fn validate_format(format: ImageFormat) -> Result<(), String> {
    match format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif => Ok(()),
        other => Err(format!(
            "unsupported image format: {} (only PNG, JPEG and GIF are supported)",
            format_name(other)
        )),
    }
}

fn validate_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("image has zero size".to_owned());
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(format!(
            "image is too large: {width}×{height} (max side {MAX_DIMENSION})"
        ));
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > MAX_PIXELS {
        return Err(format!(
            "image is too large: {width}×{height} ({} megapixels, limit {})",
            pixels / 1_000_000,
            MAX_PIXELS / 1_000_000
        ));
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
        assert_eq!(probe(&path).unwrap_err(), "file not found");
        assert_eq!(decode_full(&path).err().as_deref(), Some("file not found"));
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
