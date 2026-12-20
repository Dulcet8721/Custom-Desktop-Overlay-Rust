//! Image probing, preview decoding and the small preview cache.
//!
//! Decoding runs on worker threads. Results are uploaded as egui textures on
//! the UI thread by `PreviewCache::poll`. A generation counter makes sure a
//! result for a replaced image is ignored.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui;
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

#[derive(Clone)]
pub struct PreviewEntry {
    texture: egui::TextureHandle,
    info: ImageInfo,
}

impl PreviewEntry {
    pub fn texture(&self) -> &egui::TextureHandle {
        &self.texture
    }

    pub fn info(&self) -> ImageInfo {
        self.info
    }
}

pub struct DecodedPreview {
    pub info: ImageInfo,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct DecodeJob {
    path: PathBuf,
    generation: u64,
    want_animation: bool,
}

struct PreviewPayload {
    preview: DecodedPreview,
    animation: Option<crate::gif::GifPreviewData>,
}

struct DecodeResult {
    path: PathBuf,
    generation: u64,
    want_animation: bool,
    result: Result<PreviewPayload, String>,
}

/// Animated GIF preview for Profile Settings: downscaled RGBA frames and the
/// single egui texture that is updated with the current frame.
struct GifPreview {
    width: u32,
    height: u32,
    frames: Vec<Vec<u8>>,
    delays_ms: Vec<u32>,
    texture: egui::TextureHandle,
    current_frame: usize,
    start: Instant,
}

/// At most this many previews are kept; the least recently used entry is
/// evicted first (its GPU texture and animated frames are released).
const MAX_CACHED_PREVIEWS: usize = 10;

fn decode_preview_payload(path: &Path, want_animation: bool) -> Result<PreviewPayload, String> {
    let preview = decode_preview(path)?;
    let animation = if want_animation && crate::gif::looks_like_gif(path) {
        crate::gif::decode_gif_preview(path, crate::gif::PREVIEW_MAX_SIDE)
            .ok()
            .flatten()
    } else {
        None
    };
    Ok(PreviewPayload { preview, animation })
}

/// One worker thread decodes previews on demand, one job at a time. Requests
/// are deduplicated per path and only made for previews that are actually
/// visible (the profile list rows on screen and the Profile Settings preview),
/// so large profile lists do not decode everything up front. The cache keeps
/// at most [`MAX_CACHED_PREVIEWS`] entries with LRU eviction.
pub struct PreviewCache {
    ctx: egui::Context,
    jobs: Option<Sender<DecodeJob>>,
    rx: Receiver<DecodeResult>,
    textures: HashMap<PathBuf, PreviewEntry>,
    /// Single-slot cache: only the GIF open in Profile Settings keeps its
    /// downscaled frames; switching profiles releases the previous frames.
    animations: HashMap<PathBuf, GifPreview>,
    /// Paths already checked for an animated preview (static GIFs and GIFs
    /// over the preview limits) so they are not decoded again every frame.
    animation_checked: HashSet<PathBuf>,
    errors: HashMap<PathBuf, String>,
    pending: HashMap<PathBuf, u64>,
    next_generation: u64,
    access_clock: Cell<u64>,
    access: RefCell<HashMap<PathBuf, u64>>,
}

impl PreviewCache {
    pub fn new(ctx: egui::Context) -> Self {
        let (result_tx, rx) = mpsc::channel();
        let (jobs_tx, jobs_rx) = mpsc::channel::<DecodeJob>();
        let worker_ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("cdo-image-decoder".to_owned())
            .spawn(move || {
                while let Ok(job) = jobs_rx.recv() {
                    let result = decode_preview_payload(&job.path, job.want_animation);
                    let _ = result_tx.send(DecodeResult {
                        path: job.path,
                        generation: job.generation,
                        want_animation: job.want_animation,
                        result,
                    });
                    worker_ctx.request_repaint();
                }
            });
        let jobs = match worker {
            Ok(_) => Some(jobs_tx),
            Err(error) => {
                eprintln!("images: could not start the preview decoder: {error}");
                None
            }
        };

        Self {
            ctx,
            jobs,
            rx,
            textures: HashMap::new(),
            animations: HashMap::new(),
            animation_checked: HashSet::new(),
            errors: HashMap::new(),
            pending: HashMap::new(),
            next_generation: 0,
            access_clock: Cell::new(0),
            access: RefCell::new(HashMap::new()),
        }
    }

    /// Queue a background decode unless this path is already cached, failed
    /// before or is being decoded. Called every frame for visible previews;
    /// failed paths are not retried until the user re-picks the image.
    pub fn request(&mut self, path: PathBuf) {
        if self.textures.contains_key(&path)
            || self.pending.contains_key(&path)
            || self.errors.contains_key(&path)
        {
            return;
        }
        self.queue(path, false);
    }

    /// Request a preview with downscaled GIF frames for Profile Settings.
    /// Unlike [`Self::request`] this also works when the static preview is
    /// already cached, and is remembered for static GIFs / oversized GIFs so
    /// their animation is not decoded again every frame.
    pub fn request_animated(&mut self, path: PathBuf) {
        if self.animations.contains_key(&path)
            || self.animation_checked.contains(&path)
            || self.pending.contains_key(&path)
            || self.errors.contains_key(&path)
        {
            return;
        }
        self.queue(path, true);
    }

    fn queue(&mut self, path: PathBuf, want_animation: bool) {
        self.next_generation = self.next_generation.saturating_add(1);
        let generation = self.next_generation;
        let Some(jobs) = &self.jobs else {
            self.errors
                .insert(path, "could not start the image decoder".to_owned());
            return;
        };
        self.pending.insert(path.clone(), generation);
        if jobs
            .send(DecodeJob {
                path: path.clone(),
                generation,
                want_animation,
            })
            .is_err()
        {
            self.pending.remove(&path);
            self.errors
                .insert(path, "image decoder is not running".to_owned());
        }
    }

    /// Drop the cached/queued state for a path and decode it again. This is
    /// used when the user picks the same file after it changed on disk.
    pub fn reload(&mut self, path: PathBuf) {
        self.textures.remove(&path);
        self.animations.remove(&path);
        self.animation_checked.remove(&path);
        self.errors.remove(&path);
        self.pending.remove(&path);
        self.access.borrow_mut().remove(&path);
        self.request(path);
    }

    /// Release every cached preview (textures, animated frames, errors and
    /// pending markers). In-flight results are ignored. Used when previews
    /// are switched off in General.
    pub fn clear(&mut self) {
        if self.textures.is_empty()
            && self.animations.is_empty()
            && self.animation_checked.is_empty()
            && self.errors.is_empty()
            && self.pending.is_empty()
        {
            return;
        }
        self.textures.clear();
        self.animations.clear();
        self.animation_checked.clear();
        self.errors.clear();
        self.pending.clear();
        self.access.borrow_mut().clear();
    }

    /// Upload finished decodes. Call once per frame on the UI thread.
    pub fn poll(&mut self) {
        while let Ok(result) = self.rx.try_recv() {
            if self.pending.get(&result.path).copied() != Some(result.generation) {
                continue;
            }
            self.pending.remove(&result.path);

            match result.result {
                Ok(payload) => {
                    let DecodedPreview {
                        mut info,
                        width,
                        height,
                        rgba,
                    } = payload.preview;
                    if let Some(animation) = &payload.animation {
                        info.animation = Some(AnimationInfo {
                            frames: animation.delays_ms.len() as u32,
                            duration_ms: animation
                                .delays_ms
                                .iter()
                                .map(|&delay| u64::from(delay))
                                .sum(),
                        });
                    }
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [width as usize, height as usize],
                        &rgba,
                    );
                    let texture = self.ctx.load_texture(
                        format!("image-preview/{}", result.path.display()),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.errors.remove(&result.path);
                    self.touch(&result.path);
                    self.textures
                        .insert(result.path.clone(), PreviewEntry { texture, info });
                    let had_animation = payload.animation.is_some();
                    if let Some(animation) = payload.animation {
                        // Single-slot cache: frames of a previous GIF are freed.
                        self.animations.clear();
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [animation.width as usize, animation.height as usize],
                            &animation.frames[0],
                        );
                        let texture = self.ctx.load_texture(
                            format!("image-preview-gif/{}", result.path.display()),
                            image,
                            egui::TextureOptions::LINEAR,
                        );
                        self.animations.insert(
                            result.path.clone(),
                            GifPreview {
                                width: animation.width,
                                height: animation.height,
                                frames: animation.frames,
                                delays_ms: animation.delays_ms,
                                texture,
                                current_frame: 0,
                                start: Instant::now(),
                            },
                        );
                    }
                    if result.want_animation && !had_animation {
                        // Static GIF or over the preview limits: remember it
                        // so the animation is not requested again every frame.
                        self.animation_checked.insert(result.path.clone());
                    }
                    self.evict_oldest(&result.path);
                }
                Err(error) => {
                    eprintln!("image: {}: {error}", result.path.display());
                    self.errors.insert(result.path, error);
                }
            }
        }
    }

    /// Drop cached previews and errors for paths that are no longer used by
    /// any profile, freeing their GPU textures and animated frames.
    pub fn retain(&mut self, keep: &HashSet<PathBuf>) {
        self.textures.retain(|path, _| keep.contains(path));
        self.animations.retain(|path, _| keep.contains(path));
        self.animation_checked.retain(|path| keep.contains(path));
        self.errors.retain(|path, _| keep.contains(path));
        self.pending.retain(|path, _| keep.contains(path));
        self.access
            .borrow_mut()
            .retain(|path, _| keep.contains(path));
    }

    pub fn entry(&self, path: &Path) -> Option<PreviewEntry> {
        let entry = self.textures.get(path)?;
        self.touch(path);
        Some(entry.clone())
    }

    pub fn error(&self, path: &Path) -> Option<String> {
        self.errors.get(path).cloned()
    }

    pub fn is_pending(&self, path: &Path) -> bool {
        self.pending.contains_key(path)
    }

    /// Texture of the animated GIF preview with the frame for the current
    /// time already uploaded, plus how long until the next frame is due.
    /// Returns `None` when the path has no animated preview (static image,
    /// GIF too large for animated preview, or previews disabled).
    pub fn animation_texture(&mut self, path: &Path) -> Option<(egui::TextureHandle, Duration)> {
        let animation = self.animations.get_mut(path)?;
        let total: u32 = animation.delays_ms.iter().sum();
        if total == 0 || animation.frames.is_empty() {
            return None;
        }
        let elapsed = (animation.start.elapsed().as_millis() as u64 % u64::from(total)) as u32;
        let mut frame = 0usize;
        let mut frame_start = 0u32;
        for (index, delay) in animation.delays_ms.iter().copied().enumerate() {
            if elapsed < frame_start.saturating_add(delay) {
                frame = index;
                break;
            }
            frame_start = frame_start.saturating_add(delay);
        }
        let frame = frame.min(animation.frames.len() - 1);
        let frame_end = frame_start.saturating_add(animation.delays_ms[frame]);
        let next_ms = frame_end.saturating_sub(elapsed).max(1);
        if frame != animation.current_frame {
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [animation.width as usize, animation.height as usize],
                &animation.frames[frame],
            );
            animation.texture.set(image, egui::TextureOptions::LINEAR);
            animation.current_frame = frame;
        }
        Some((
            animation.texture.clone(),
            Duration::from_millis(u64::from(next_ms)),
        ))
    }

    fn touch(&self, path: &Path) {
        let stamp = self.access_clock.get().wrapping_add(1);
        self.access_clock.set(stamp);
        self.access.borrow_mut().insert(path.to_path_buf(), stamp);
    }

    fn evict_oldest(&mut self, protect: &Path) {
        while self.textures.len() > MAX_CACHED_PREVIEWS {
            let oldest = {
                let access = self.access.borrow();
                access
                    .iter()
                    .filter(|(path, _)| path.as_path() != protect)
                    .min_by_key(|(_, stamp)| **stamp)
                    .map(|(path, _)| path.clone())
            };
            let Some(oldest) = oldest else {
                break;
            };
            self.textures.remove(&oldest);
            self.animations.remove(&oldest);
            self.access.borrow_mut().remove(&oldest);
        }
    }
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

/// Decode the whole image into RGBA8 after validating format, size and
/// pixel limits. The file is read fully into memory and closed immediately,
/// so the image can be renamed or replaced on disk while the app is running.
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
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|error| format!("cannot decode image: {error}"))?;
    validate_dimensions(image.width(), image.height())?;

    Ok((info, image.to_rgba8()))
}

pub fn decode_preview(path: &Path) -> Result<DecodedPreview, String> {
    let (info, rgba) = decode_rgba8(path)?;
    let (width, height) = preview_dimensions(info.width, info.height);
    let rgba = if (width, height) != rgba.dimensions() {
        image::imageops::resize(&rgba, width, height, FilterType::Triangle).into_raw()
    } else {
        rgba.into_raw()
    };

    Ok(DecodedPreview {
        info,
        width,
        height,
        rgba,
    })
}

/// Decode the whole image into RGBA8. Used by the overlay backend, which
/// uploads it once as a GPU texture and does all scaling in the shader.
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

/// Fit `width x height` into `max_side` on the longest side, keeping aspect.
pub fn preview_dimensions_to(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_side {
        return (width.max(1), height.max(1));
    }

    let scale = max_side as f32 / longest as f32;
    (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    )
}

pub fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let bytes = bytes as f64;
    if bytes >= MB {
        format!("{:.1} MB", bytes / MB)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes / KB)
    } else {
        format!("{bytes:.0} B")
    }
}

fn validate_format(format: ImageFormat) -> Result<(), String> {
    match format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif => Ok(()),
        other => Err(format!(
            "unsupported format: {} (PNG, JPEG and GIF only)",
            format_name(other)
        )),
    }
}

fn validate_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("image has zero width or height".to_owned());
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(format!(
            "image is too large ({}×{}), maximum side is {} px",
            width, height, MAX_DIMENSION
        ));
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!(
            "image is too large ({}×{}), maximum is {} megapixels",
            width,
            height,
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
