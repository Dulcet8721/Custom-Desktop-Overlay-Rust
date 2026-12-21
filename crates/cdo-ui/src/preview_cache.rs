//! egui preview cache: background decoding, LRU eviction and GIF preview
//! playback. Owned by the UI thread and backed by portable codecs from
//! `cdo_core::media` / `cdo_core::animation`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use cdo_core::animation;
use cdo_core::media::{self, AnimationInfo, DecodedPreview, ImageInfo};
use eframe::egui;

pub use cdo_core::media::human_size;

#[derive(Clone)]
/// Cached static preview texture and metadata for one image path.
pub struct PreviewEntry {
    texture: egui::TextureHandle,
    info: ImageInfo,
}

impl PreviewEntry {
    /// Texture uploaded for the preview.
    pub fn texture(&self) -> &egui::TextureHandle {
        &self.texture
    }

    /// Metadata of the original image.
    pub fn info(&self) -> ImageInfo {
        self.info
    }
}

struct DecodeJob {
    path: PathBuf,
    generation: u64,
    epoch: u64,
    want_animation: bool,
}

struct PreviewPayload {
    preview: DecodedPreview,
    animation: Option<animation::AnimationPreviewData>,
    animation_error: Option<String>,
}

struct DecodeResult {
    path: PathBuf,
    generation: u64,
    want_animation: bool,
    result: Result<PreviewPayload, media::MediaError>,
}

/// Animated GIF/WebP preview for Profile Settings: downscaled RGBA frames and
/// the single egui texture that is updated with the current frame.
struct GifPreview {
    width: u32,
    height: u32,
    frames: Vec<Vec<u8>>,
    delays_ms: Vec<u32>,
    texture: egui::TextureHandle,
    current_frame: usize,
    /// Playback time accumulated only while the settings window is focused;
    /// unfocused frames leave it unchanged, pausing the animation.
    elapsed: Duration,
    last_tick: Instant,
    paused: bool,
}

/// At most this many previews are kept; the least recently used entry is
/// evicted first (its GPU texture and animated frames are released).
const MAX_CACHED_PREVIEWS: usize = 10;
/// Failed preview decodes are retried after this interval so a restored or
/// mounted file recovers without re-picking it manually.
const ERROR_RETRY_INTERVAL: Duration = Duration::from_secs(5);

fn decode_preview_payload(
    path: &Path,
    want_animation: bool,
) -> Result<PreviewPayload, media::MediaError> {
    let preview = media::decode_preview(path)?;
    let mut animation = None;
    let mut animation_error = None;
    if want_animation && animation::looks_like_animation(path) {
        match animation::decode_animation_preview(path, animation::PREVIEW_MAX_SIDE) {
            Ok(data) => animation = data,
            Err(error) => animation_error = Some(error.to_string()),
        }
    }
    Ok(PreviewPayload {
        preview,
        animation,
        animation_error,
    })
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
    /// Profile Settings path whose animation is currently wanted. Async
    /// results for other paths must not replace the single animation slot.
    animation_focus: Option<PathBuf>,
    /// Explicitly paused while the settings window is hidden, so a frame
    /// rendered in the same pass as hiding cannot resume it prematurely.
    animations_suspended: bool,
    /// Paths already checked for an animated preview (static GIFs and GIFs
    /// over the preview limits) so they are not decoded again every frame.
    animation_checked: HashSet<PathBuf>,
    errors: HashMap<PathBuf, (String, Instant)>,
    /// Non-blocking animation-preview errors: the static preview still works
    /// and may be evicted/reloaded independently.
    animation_errors: HashMap<PathBuf, (String, Instant)>,
    pending: HashMap<PathBuf, u64>,
    next_generation: u64,
    /// Bumped by clear() so queued jobs are skipped instead of decoded after
    /// previews were disabled.
    epoch: Arc<AtomicU64>,
    access_clock: Cell<u64>,
    access: RefCell<HashMap<PathBuf, u64>>,
}

impl PreviewCache {
    /// Spawn the background decoder thread and create an empty cache.
    pub fn new(ctx: egui::Context) -> Self {
        let (result_tx, rx) = mpsc::channel();
        let (jobs_tx, jobs_rx) = mpsc::channel::<DecodeJob>();
        let worker_ctx = ctx.clone();
        let epoch = Arc::new(AtomicU64::new(0));
        let worker_epoch = Arc::clone(&epoch);
        let worker = std::thread::Builder::new()
            .name("cdo-image-decoder".to_owned())
            .spawn(move || {
                while let Ok(job) = jobs_rx.recv() {
                    if job.epoch != worker_epoch.load(Ordering::Acquire) {
                        continue;
                    }
                    let result = decode_preview_payload(&job.path, job.want_animation);
                    if job.epoch != worker_epoch.load(Ordering::Acquire) {
                        continue;
                    }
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
                tracing::warn!(%error, "images: could not start the preview decoder");
                None
            }
        };

        Self {
            ctx,
            jobs,
            rx,
            textures: HashMap::new(),
            animations: HashMap::new(),
            animation_focus: None,
            animations_suspended: false,
            animation_checked: HashSet::new(),
            errors: HashMap::new(),
            animation_errors: HashMap::new(),
            pending: HashMap::new(),
            next_generation: 0,
            epoch,
            access_clock: Cell::new(0),
            access: RefCell::new(HashMap::new()),
        }
    }

    /// Queue a background decode unless this path is already cached, failed
    /// recently or is being decoded. Called every frame for visible previews;
    /// failed paths are retried after [`ERROR_RETRY_INTERVAL`].
    pub fn request(&mut self, path: PathBuf) {
        if self.pending.contains_key(&path) {
            return;
        }
        if let Some((_, at)) = self.errors.get(&path) {
            let elapsed = at.elapsed();
            if elapsed < ERROR_RETRY_INTERVAL {
                // Re-arm on every pass: request_repaint_after during a pass
                // that is already painting immediately can be discarded.
                self.ctx
                    .request_repaint_after(ERROR_RETRY_INTERVAL - elapsed);
                return;
            }
        }
        if self.textures.contains_key(&path) && !self.errors.contains_key(&path) {
            return;
        }
        self.queue(path, false);
    }

    /// Keep animated frames only for `path` (or release all animated frames
    /// when `None`). Profile Settings calls this every frame so switching to a
    /// profile without an image, an already-checked static image or an error
    /// releases frames of the previously open GIF immediately.
    pub fn keep_animation(&mut self, path: Option<&Path>) {
        self.animation_focus = path.map(Path::to_path_buf);
        self.animations
            .retain(|cached, _| path.is_some_and(|keep| cached == keep));
    }

    /// Release animated preview state when animation previews are disabled.
    pub fn clear_animation_state(&mut self) {
        self.animations.clear();
        self.animation_focus = None;
        self.animation_checked.clear();
        self.animation_errors.clear();
    }

    /// Request a preview with downscaled GIF frames for Profile Settings.
    /// Unlike [`Self::request`] this also works when the static preview is
    /// already cached, and is remembered for static GIFs / oversized GIFs so
    /// their animation is not decoded again every frame.
    pub fn request_animated(&mut self, path: PathBuf) {
        if self.animations.contains_key(&path) || self.pending.contains_key(&path) {
            return;
        }
        let mut retry_remaining: Option<Duration> = None;
        for at in [
            self.errors.get(&path).map(|(_, at)| at),
            self.animation_errors.get(&path).map(|(_, at)| at),
        ]
        .into_iter()
        .flatten()
        {
            let elapsed = at.elapsed();
            if elapsed < ERROR_RETRY_INTERVAL {
                let remaining = ERROR_RETRY_INTERVAL - elapsed;
                retry_remaining =
                    Some(retry_remaining.map_or(remaining, |current| current.min(remaining)));
            }
        }
        if let Some(remaining) = retry_remaining {
            self.ctx.request_repaint_after(remaining);
            return;
        }
        if self.textures.contains_key(&path)
            && self.animation_checked.contains(&path)
            && !self.animation_errors.contains_key(&path)
        {
            return;
        }
        self.queue(path, true);
    }

    fn queue(&mut self, path: PathBuf, want_animation: bool) {
        self.next_generation = self.next_generation.saturating_add(1);
        let generation = self.next_generation;
        let Some(jobs) = &self.jobs else {
            self.errors.insert(
                path,
                (
                    "could not start the image decoder".to_owned(),
                    Instant::now(),
                ),
            );
            self.ctx.request_repaint_after(ERROR_RETRY_INTERVAL);
            return;
        };
        self.pending.insert(path.clone(), generation);
        if jobs
            .send(DecodeJob {
                path: path.clone(),
                generation,
                epoch: self.epoch.load(Ordering::Acquire),
                want_animation,
            })
            .is_err()
        {
            self.pending.remove(&path);
            self.errors.insert(
                path,
                ("image decoder is not running".to_owned(), Instant::now()),
            );
            self.ctx.request_repaint_after(ERROR_RETRY_INTERVAL);
        }
    }

    /// Drop the cached/queued state for a path and decode it again. This is
    /// used when the user picks the same file after it changed on disk.
    pub fn reload(&mut self, path: PathBuf) {
        self.textures.remove(&path);
        self.animations.remove(&path);
        self.animation_checked.remove(&path);
        self.errors.remove(&path);
        self.animation_errors.remove(&path);
        self.pending.remove(&path);
        self.access.borrow_mut().remove(&path);
        self.request(path);
    }

    /// Release every cached preview (textures, animated frames, errors and
    /// pending markers). In-flight results are ignored. Used when previews
    /// are switched off in General.
    pub fn clear(&mut self) {
        // Cancel even jobs whose pending entry was already dropped by retain.
        self.epoch.fetch_add(1, Ordering::AcqRel);
        // Drop any results that arrived for cleared/disabled previews.
        while self.rx.try_recv().is_ok() {}
        if self.textures.is_empty()
            && self.animations.is_empty()
            && self.animation_checked.is_empty()
            && self.errors.is_empty()
            && self.animation_errors.is_empty()
            && self.pending.is_empty()
        {
            return;
        }
        self.textures.clear();
        self.animations.clear();
        self.animation_focus = None;
        self.animation_checked.clear();
        self.errors.clear();
        self.animation_errors.clear();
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
                    let had_animation = payload.animation.is_some();
                    let had_animation_error = payload.animation_error.is_some();
                    if result.want_animation
                        && self.animation_focus.as_deref() == Some(result.path.as_path())
                    {
                        match payload.animation_error {
                            Some(error) => {
                                self.animation_errors
                                    .insert(result.path.clone(), (error, Instant::now()));
                                self.ctx.request_repaint_after(ERROR_RETRY_INTERVAL);
                            }
                            None => {
                                self.animation_errors.remove(&result.path);
                            }
                        }
                    }
                    self.touch(&result.path);
                    self.textures
                        .insert(result.path.clone(), PreviewEntry { texture, info });
                    if let Some(animation) = payload.animation
                        && self.animation_focus.as_deref() == Some(result.path.as_path())
                    {
                        // Single-slot cache: frames of a previous GIF are freed.
                        // Ignore animated frames from a stale result whose
                        // profile is no longer the focused one.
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
                                elapsed: Duration::ZERO,
                                last_tick: Instant::now(),
                                paused: true,
                            },
                        );
                    }
                    if had_animation {
                        // Successful animation (even if its frames were
                        // discarded because focus moved) must allow a fresh
                        // animation request next time Profile Settings opens.
                        self.animation_checked.remove(&result.path);
                    } else if result.want_animation && !had_animation_error {
                        // Static image / static GIF / over the preview limits:
                        // remember the path so animation is not requested again
                        // every frame. Errors are timestamped separately and
                        // retried after ERROR_RETRY_INTERVAL.
                        self.animation_checked.insert(result.path.clone());
                    }
                    self.evict_oldest(&result.path);
                }
                Err(error) => {
                    let error = error.to_string();
                    tracing::warn!(path = %result.path.display(), %error, "image: preview failed");
                    self.textures.remove(&result.path);
                    self.animations.remove(&result.path);
                    self.animation_checked.remove(&result.path);
                    self.access.borrow_mut().remove(&result.path);
                    self.errors.insert(result.path, (error, Instant::now()));
                    self.ctx.request_repaint_after(ERROR_RETRY_INTERVAL);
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
        self.animation_errors.retain(|path, _| keep.contains(path));
        self.pending.retain(|path, _| keep.contains(path));
        self.access
            .borrow_mut()
            .retain(|path, _| keep.contains(path));
    }

    /// Look up a cached preview without queuing a decode.
    pub fn entry(&self, path: &Path) -> Option<PreviewEntry> {
        let entry = self.textures.get(path)?;
        self.touch(path);
        Some(entry.clone())
    }

    /// Last decode error for `path`, if any (a non-blocking animation error
    /// is reported too when the static preview itself is still available).
    pub fn error(&self, path: &Path) -> Option<String> {
        self.errors
            .get(path)
            .map(|(error, _)| error.clone())
            .or_else(|| {
                self.animation_errors
                    .get(path)
                    .map(|(error, _)| error.clone())
            })
    }

    /// Re-arm the delayed repaint for failed previews on every pass, since
    /// `request_repaint_after` is ignored while the current pass is immediate.
    pub fn schedule_retry_repaint(&self) {
        let mut remaining: Option<Duration> = None;
        for at in self
            .errors
            .values()
            .chain(self.animation_errors.values())
            .map(|(_, at)| at)
        {
            let elapsed = at.elapsed();
            if elapsed < ERROR_RETRY_INTERVAL {
                let delay = ERROR_RETRY_INTERVAL - elapsed;
                remaining = Some(remaining.map_or(delay, |current| current.min(delay)));
            }
        }
        if let Some(delay) = remaining {
            self.ctx.request_repaint_after(delay);
        }
    }

    /// Freeze animated preview playback while the settings window is hidden.
    pub fn pause_animations(&mut self) {
        self.animations_suspended = true;
        let now = Instant::now();
        for animation in self.animations.values_mut() {
            if !animation.paused {
                animation.elapsed = animation
                    .elapsed
                    .saturating_add(now.saturating_duration_since(animation.last_tick));
            }
            animation.paused = true;
            animation.last_tick = now;
        }
    }

    /// Allow animated preview playback again after the window is shown.
    pub fn resume_animations(&mut self) {
        if !self.animations_suspended {
            return;
        }
        self.animations_suspended = false;
        let now = Instant::now();
        for animation in self.animations.values_mut() {
            animation.paused = true;
            animation.last_tick = now;
        }
    }

    /// True while a decode for `path` is queued or running.
    pub fn is_pending(&self, path: &Path) -> bool {
        self.pending.contains_key(path)
    }

    /// Texture of the animated GIF preview with the frame for the current
    /// time already uploaded, plus how long until the next frame is due.
    /// Returns `None` when the path has no animated preview (static image,
    /// GIF too large for animated preview, or previews disabled).
    pub fn animation_texture(&mut self, path: &Path) -> Option<(egui::TextureHandle, Duration)> {
        let focused = !self.animations_suspended
            && self
                .ctx
                .input(|input| input.viewport().focused != Some(false));
        let animation = self.animations.get_mut(path)?;
        let total: u32 = animation.delays_ms.iter().sum();
        if total == 0 || animation.frames.is_empty() {
            return None;
        }
        let now = Instant::now();
        if focused {
            if animation.paused {
                // Resume from the same frame without counting the paused gap.
                animation.paused = false;
                animation.last_tick = now;
            } else {
                let delta = now.saturating_duration_since(animation.last_tick);
                animation.elapsed = animation.elapsed.saturating_add(delta);
                animation.last_tick = now;
            }
        } else {
            if !animation.paused {
                animation.elapsed = animation
                    .elapsed
                    .saturating_add(now.saturating_duration_since(animation.last_tick));
            }
            animation.paused = true;
            animation.last_tick = now;
        }
        let elapsed = (animation.elapsed.as_millis() % u128::from(total)) as u32;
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
        let focus = self.animation_focus.clone();
        while self.textures.len() > MAX_CACHED_PREVIEWS {
            let oldest = {
                let access = self.access.borrow();
                access
                    .iter()
                    .filter(|(path, _)| {
                        path.as_path() != protect && focus.as_deref() != Some(path.as_path())
                    })
                    .min_by_key(|(_, stamp)| **stamp)
                    .map(|(path, _)| path.clone())
            };
            let Some(oldest) = oldest else {
                break;
            };
            self.textures.remove(&oldest);
            self.animations.remove(&oldest);
            self.animation_checked.remove(&oldest);
            self.access.borrow_mut().remove(&oldest);
        }
    }
}
