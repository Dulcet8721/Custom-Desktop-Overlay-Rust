// Benchmark-only binary. It is never linked into the application binary.
// It runs the real settings UI or full application services with a fixed
// workload and samples process resources from Windows (CPU, working set/private
// bytes, GPU counters). It also measures image/GIF decode cost in a fresh
// process per sample.
#![cfg_attr(not(windows), allow(dead_code))]
#![allow(unsafe_code)] // Documented benchmark-only exception (see CODE_RULES.md).
#![warn(clippy::undocumented_unsafe_blocks)]
#![warn(clippy::multiple_unsafe_ops_per_block)]

#[cfg(windows)]
mod metrics;

#[cfg(windows)]
mod bench {
    use std::any::Any;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    use cdo_app::App;
    use cdo_core::config::{self, AppConfig};
    use cdo_core::frame_cap::FrameCap;
    use cdo_core::gif;
    use cdo_core::media::{self, OverlaySource};
    use cdo_platform::PlatformHandle;
    use cdo_ui::SettingsUi;
    use eframe::egui;
    use eframe::wgpu;

    use crate::metrics::{self, MemorySnapshot, Sample, Sampler};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_MENU;

    const WARMUP: Duration = Duration::from_secs(2);
    const MEASURE: Duration = Duration::from_secs(8);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Backend {
        Dx12,
        Vulkan,
        Gl,
        Glow,
    }

    impl Backend {
        fn parse(value: &str) -> Option<Self> {
            match value {
                "dx12" => Some(Self::Dx12),
                "vulkan" => Some(Self::Vulkan),
                "gl" | "wgpu-gl" => Some(Self::Gl),
                "glow" | "opengl" => Some(Self::Glow),
                _ => None,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Dx12 => "wgpu/DX12",
                Self::Vulkan => "wgpu/Vulkan",
                Self::Gl => "wgpu/OpenGL",
                Self::Glow => "glow/OpenGL",
            }
        }

        fn wgpu_backends(self) -> wgpu::Backends {
            match self {
                Self::Dx12 => wgpu::Backends::DX12,
                Self::Vulkan => wgpu::Backends::VULKAN,
                Self::Gl => wgpu::Backends::GL,
                Self::Glow => wgpu::Backends::empty(),
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Mode {
        /// Visible settings window, event-driven (no forced repaints).
        Idle,
        /// Visible settings window, continuous repaint capped at `--hz` or
        /// the active monitor refresh rate.
        Stress,
        /// Full app: hidden settings window, overlay follows the config.
        Overlay,
        /// Full app: hidden settings window, overlay shown then hidden via
        /// the global `Alt+H` hotkey before the measurement window.
        OverlayHidden,
        /// Full app: hidden settings window, no active profile/overlay.
        TrayIdle,
    }

    impl Mode {
        fn parse(value: &str) -> Option<Self> {
            match value {
                "idle" => Some(Self::Idle),
                "stress" | "stress60" => Some(Self::Stress),
                "overlay" => Some(Self::Overlay),
                "overlay-hidden" => Some(Self::OverlayHidden),
                "tray-idle" | "tray" => Some(Self::TrayIdle),
                _ => None,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Idle => "idle",
                Self::Stress => "stress",
                Self::Overlay => "overlay",
                Self::OverlayHidden => "overlay-hidden",
                Self::TrayIdle => "tray-idle",
            }
        }

        fn is_full_app(self) -> bool {
            matches!(self, Self::Overlay | Self::OverlayHidden | Self::TrayIdle)
        }
    }

    #[derive(Clone, Debug)]
    struct Config {
        backend: Backend,
        mode: Mode,
        warmup: Duration,
        measure: Duration,
        hz: Option<u32>,
        monitor: Option<usize>,
        config_path: Option<PathBuf>,
    }

    enum Inner {
        Ui(Box<SettingsUi>),
        Full(Box<App>),
    }

    struct BenchApp {
        inner: Inner,
        mode: Mode,
        frame_cap: FrameCap,
        measure_start: Instant,
        measure_end: Instant,
        frames: Arc<AtomicU64>,
        first_frame: Arc<OnceLock<Instant>>,
    }

    impl BenchApp {
        fn new(
            cc: &eframe::CreationContext<'_>,
            inner: Inner,
            config: &Config,
            start: Instant,
            frames: Arc<AtomicU64>,
            first_frame: Arc<OnceLock<Instant>>,
        ) -> Self {
            let measure_start = start + config.warmup;
            let measure_end = measure_start + config.measure;
            if config.mode == Mode::OverlayHidden {
                let toggle_delay = config.warmup.div_f32(2.0).min(Duration::from_millis(1500));
                spawn_hotkey(
                    start + toggle_delay,
                    &[VK_MENU, b'H' as u16],
                    Some(Arc::clone(&first_frame)),
                );
            }
            if config.mode.is_full_app() {
                // The full app turns window-close requests into hide-to-tray;
                // exit through the global Quit hotkey (Alt+Q) instead.
                spawn_hotkey(
                    measure_end,
                    &[VK_MENU, b'Q' as u16],
                    Some(Arc::clone(&first_frame)),
                );
            } else {
                spawn_stop_thread(cc.egui_ctx.clone(), measure_end);
            }
            Self {
                inner,
                mode: config.mode,
                frame_cap: FrameCap::new(config.hz),
                measure_start,
                measure_end,
                frames,
                first_frame,
            }
        }

        fn count_frame(&self) {
            let now = Instant::now();
            if now >= self.measure_start && now < self.measure_end {
                self.frames.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    impl eframe::App for BenchApp {
        fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            match &mut self.inner {
                Inner::Ui(ui) => {
                    ui.poll_previews();
                    let refresh_hz = ctx.input(|input| input.viewport().monitor_refresh_rate);
                    self.frame_cap.set_refresh(refresh_hz);
                    self.frame_cap.wait();
                }
                Inner::Full(app) => app.logic(ctx, frame),
            }
        }

        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            let _ = self.first_frame.set(Instant::now());
            match &mut self.inner {
                Inner::Ui(settings) => {
                    settings.show(ui);
                    self.count_frame();
                    if self.mode == Mode::Stress {
                        ui.ctx().request_repaint();
                    }
                }
                Inner::Full(app) => {
                    app.ui(ui, frame);
                    self.count_frame();
                }
            }
        }
    }

    fn spawn_stop_thread(ctx: egui::Context, deadline: Instant) {
        let _ = std::thread::Builder::new()
            .name("cdo-bench-stop".to_owned())
            .spawn(move || {
                let now = Instant::now();
                if deadline > now {
                    std::thread::sleep(deadline - now);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            });
    }

    fn spawn_hotkey(
        at: Instant,
        keys: &'static [u16],
        first_frame: Option<Arc<OnceLock<Instant>>>,
    ) {
        let _ = std::thread::Builder::new()
            .name("cdo-bench-hotkey".to_owned())
            .spawn(move || {
                let now = Instant::now();
                if at > now {
                    std::thread::sleep(at - now);
                }
                if let Some(first_frame) = first_frame {
                    let wait_start = Instant::now();
                    while first_frame.get().is_none()
                        && wait_start.elapsed() < Duration::from_secs(2)
                    {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    if let Some(first) = first_frame.get() {
                        let ready_at = *first + Duration::from_millis(250);
                        let now = Instant::now();
                        if ready_at > now {
                            std::thread::sleep(ready_at - now);
                        }
                    }
                }
                metrics::send_keys(keys);
            });
    }

    fn backend_name(backend: wgpu::Backend) -> &'static str {
        match backend {
            wgpu::Backend::Dx12 => "DX12",
            wgpu::Backend::Vulkan => "Vulkan",
            wgpu::Backend::Gl => "OpenGL",
            wgpu::Backend::Metal => "Metal",
            _ => "unknown",
        }
    }

    fn parse_args() -> Result<Config, String> {
        let mut backend = Backend::Glow;
        let mut mode = Mode::Stress;
        let mut warmup = WARMUP;
        let mut measure = MEASURE;
        let mut hz = None;
        let mut monitor = None;
        let mut config_path = None;
        let mut args = std::env::args().skip(1);

        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--backend" | "-b" => {
                    let value = args.next().ok_or("--backend requires a value")?;
                    backend = Backend::parse(&value)
                        .ok_or_else(|| format!("unknown backend: {value}"))?;
                }
                "--mode" | "-m" => {
                    let value = args.next().ok_or("--mode requires a value")?;
                    mode = Mode::parse(&value).ok_or_else(|| format!("unknown mode: {value}"))?;
                    if value == "stress60" {
                        hz = Some(60);
                    }
                }
                "--hz" => {
                    let value = args.next().ok_or("--hz requires a value")?;
                    let value = value
                        .parse::<u32>()
                        .map_err(|error| format!("invalid --hz: {error}"))?;
                    if !(24..=1000).contains(&value) {
                        return Err("--hz must be between 24 and 1000".to_owned());
                    }
                    hz = Some(value);
                }
                "--monitor" => {
                    let value = args.next().ok_or("--monitor requires an index")?;
                    monitor = Some(
                        value
                            .parse::<usize>()
                            .map_err(|error| format!("invalid --monitor: {error}"))?,
                    );
                }
                "--config" => {
                    let value = args.next().ok_or("--config requires a path")?;
                    config_path = Some(PathBuf::from(value));
                }
                "--warmup" => {
                    let value = args.next().ok_or("--warmup requires seconds")?;
                    let secs = value.parse::<f64>().map_err(|e| e.to_string())?;
                    warmup = Duration::from_secs_f64(secs.max(0.0));
                }
                "--measure" => {
                    let value = args.next().ok_or("--measure requires seconds")?;
                    let secs = value.parse::<f64>().map_err(|e| e.to_string())?;
                    measure = Duration::from_secs_f64(secs.max(1.0));
                }
                "--help" | "-h" => {
                    return Err(
                        "usage: cdo-bench [general options] | media --kind KIND --file PATH\n\
                         \n\
                         general options:\n\
                         \x20 --backend glow|wgpu|dx12|vulkan|gl  renderer (default: glow)\n\
                         \x20 --mode idle|stress|overlay|overlay-hidden|tray-idle\n\
                         \x20 --hz N        stress cap in Hz (default: active monitor refresh)\n\
                         \x20 --monitor N   place the settings window on monitor N (0-based)\n\
                         \x20 --config PATH settings.toml for UI/overlay modes\n\
                         \x20 --warmup SEC  warmup before measuring (default: 2)\n\
                         \x20 --measure SEC measurement window (default: 8)\n\
                         \n\
                         media kinds: probe|preview|preview-anim|full|overlay|gif-preview"
                            .to_owned(),
                    );
                }
                other => return Err(format!("unknown argument: {other}")),
            }
        }

        if mode.is_full_app() && config_path.is_none() {
            return Err(format!("--mode {} requires --config PATH", mode.label()));
        }
        if hz.is_some() && mode != Mode::Stress {
            return Err("--hz is only supported with --mode stress".to_owned());
        }

        Ok(Config {
            backend,
            mode,
            warmup,
            measure,
            hz,
            monitor,
            config_path,
        })
    }

    fn base_options(visible: bool, position: [f32; 2]) -> eframe::NativeOptions {
        let viewport = egui::ViewportBuilder::default()
            .with_inner_size([400.0, 400.0])
            .with_min_inner_size([400.0, 400.0])
            .with_max_inner_size([400.0, 400.0])
            .with_resizable(false)
            .with_position(position)
            .with_visible(visible);
        let viewport = if visible {
            viewport.with_active(true).with_always_on_top()
        } else {
            viewport
        };
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        }
    }

    fn set_wgpu_backend(options: &mut eframe::NativeOptions, backend: Backend) {
        if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup
        {
            setup.instance_descriptor.backends = backend.wgpu_backends();
        }
    }

    fn set_bench_global(
        hotkeys: &mut Vec<cdo_core::config::GlobalHotkeyConfig>,
        id: &str,
        key: &str,
    ) {
        if let Some(hotkey) = hotkeys.iter_mut().find(|hotkey| hotkey.id == id) {
            hotkey.key = key.to_owned();
            hotkey.enabled = true;
        } else {
            hotkeys.push(cdo_core::config::GlobalHotkeyConfig {
                id: id.to_owned(),
                key: key.to_owned(),
                enabled: true,
            });
        }
    }

    fn load_config(
        path: Option<&Path>,
        full_app: bool,
    ) -> Result<(AppConfig, Option<PathBuf>), String> {
        match path {
            Some(path) => {
                let outcome = config::load(path);
                if let Some(warning) = outcome.warning {
                    eprintln!("config: {warning}");
                }
                let mut config = outcome.config;
                if !full_app {
                    return Ok((config, None));
                }
                // Full-app benchmarks drive hide/quit through synthetic
                // Alt+H/Alt+Q hotkeys and must never rewrite the user's config.
                set_bench_global(&mut config.hotkey.global, "toggle_overlay", "Alt+H");
                set_bench_global(&mut config.hotkey.global, "quit", "Alt+Q");
                config.hotkey.profiles.clear();
                if let Some(base) = path.parent() {
                    for profile in &mut config.profiles.profiles {
                        if let Some(image) = &profile.image {
                            let candidate = Path::new(image);
                            if candidate.is_relative() {
                                profile.image =
                                    Some(base.join(candidate).to_string_lossy().into_owned());
                            }
                        }
                    }
                }
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let temp = std::env::temp_dir().join(format!(
                    "cdo-bench-config-{}-{stamp}.toml",
                    std::process::id()
                ));
                std::fs::write(&temp, config::format_config(&config))
                    .map_err(|error| format!("cannot write temporary bench config: {error}"))?;
                Ok((config, Some(temp)))
            }
            None => Ok((AppConfig::first_run(), None)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn create_app(
        cc: &eframe::CreationContext<'_>,
        config: Config,
        app_config: AppConfig,
        config_file: Option<PathBuf>,
        platform: PlatformHandle,
        start: Instant,
        frames: Arc<AtomicU64>,
        first_frame: Arc<OnceLock<Instant>>,
    ) -> BenchApp {
        if config.mode.is_full_app() {
            let config_path = config_file.expect("full-app mode requires --config");
            let renderer = config.backend.label().to_owned();
            let app = App::new_with_config(
                cc,
                renderer,
                FrameCap::new(None),
                platform,
                app_config,
                config_path,
                None,
            );
            BenchApp::new(
                cc,
                Inner::Full(Box::new(app)),
                &config,
                start,
                frames,
                first_frame,
            )
        } else {
            let monitors = platform.list_monitors();
            let ui = SettingsUi::new(cc, app_config, None, monitors);
            BenchApp::new(
                cc,
                Inner::Ui(Box::new(ui)),
                &config,
                start,
                frames,
                first_frame,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        config: Config,
        app_config: AppConfig,
        config_file: Option<PathBuf>,
        start: Instant,
        frames: Arc<AtomicU64>,
        first_frame: Arc<OnceLock<Instant>>,
    ) -> eframe::Result {
        let platform: PlatformHandle = Arc::new(cdo_platform_windows::WindowsPlatform::new());
        let monitors = platform.list_monitors();
        if let Some(index) = config.monitor
            && index >= monitors.len()
        {
            return Err(eframe::Error::AppCreation(Box::new(std::io::Error::other(
                format!(
                    "monitor index {index} out of range ({} detected)",
                    monitors.len()
                ),
            ))));
        }
        let monitor_index = config.monitor.unwrap_or(0);
        let position = match config.monitor.and_then(|index| monitors.get(index)) {
            Some(monitor) => [monitor.x as f32 + 100.0, monitor.y as f32 + 100.0],
            None => [100.0, 100.0],
        };
        if let Some(monitor) = monitors.get(monitor_index) {
            println!(
                "BENCH_MONITOR index={} id={} label={:?} x={} y={} width={} height={} refresh_hz={} dpi={}",
                monitor_index,
                monitor.id.as_str(),
                monitor.label(),
                monitor.x,
                monitor.y,
                monitor.width,
                monitor.height,
                monitor.refresh_hz,
                monitor.dpi
            );
        }

        let visible = !config.mode.is_full_app();
        match config.backend {
            Backend::Glow => {
                let mut options = base_options(visible, position);
                options.renderer = eframe::Renderer::Glow;
                options.glow_options.vsync = false;
                options.glow_options.hardware_acceleration =
                    eframe::egui_glow::HardwareAcceleration::Required;

                eframe::run_native(
                    "CDO Bench — glow",
                    options,
                    Box::new(move |cc| {
                        if let Some(gl) = cc.gl.as_ref() {
                            use eframe::glow::HasContext;
                            // SAFETY: `gl` is a current OpenGL context owned by
                            // eframe; reading a GL string is read-only.
                            let renderer =
                                unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
                            println!("BENCH_ADAPTER glow/OpenGL / {renderer}");
                        }
                        Ok(Box::new(create_app(
                            cc,
                            config,
                            app_config,
                            config_file,
                            platform,
                            start,
                            frames,
                            first_frame,
                        )))
                    }),
                )
            }
            backend => {
                let mut options = base_options(visible, position);
                options.renderer = eframe::Renderer::Wgpu;
                options.wgpu_options.surface.present_mode = wgpu::PresentMode::AutoNoVsync;
                set_wgpu_backend(&mut options, backend);

                eframe::run_native(
                    "CDO Bench — wgpu",
                    options,
                    Box::new(move |cc| {
                        let adapter = cc
                            .wgpu_render_state
                            .as_ref()
                            .map(|state| state.adapter.get_info());
                        if let Some(info) = &adapter {
                            if info.device_type == wgpu::DeviceType::Cpu {
                                return Err(
                                    std::io::Error::other("wgpu selected a CPU adapter").into()
                                );
                            }
                            println!(
                                "BENCH_ADAPTER wgpu/{} / {}",
                                backend_name(info.backend),
                                info.name
                            );
                        }
                        Ok(Box::new(create_app(
                            cc,
                            config,
                            app_config,
                            config_file,
                            platform,
                            start,
                            frames,
                            first_frame,
                        )))
                    }),
                )
            }
        }
    }

    fn mean(values: &[f64]) -> f64 {
        if values.is_empty() {
            0.0
        } else {
            values.iter().sum::<f64>() / values.len() as f64
        }
    }

    fn peak(values: &[f64]) -> f64 {
        values.iter().copied().fold(0.0, f64::max)
    }

    fn print_result(config: &Config, samples: &[Sample], frames: u64, startup: Duration) {
        let lo = config.warmup;
        let hi = config.warmup + config.measure;
        let selected: Vec<&Sample> = samples
            .iter()
            .filter(|sample| sample.elapsed >= lo && sample.elapsed <= hi)
            .collect();

        if selected.is_empty() {
            eprintln!("BENCH_ERROR no samples in the measurement window");
            return;
        }

        let cpu: Vec<f64> = selected.iter().map(|s| s.cpu_pct_one_core).collect();
        let ws: Vec<f64> = selected
            .iter()
            .map(|s| s.working_set_bytes as f64 / (1024.0 * 1024.0))
            .collect();
        let private: Vec<f64> = selected
            .iter()
            .map(|s| s.private_bytes as f64 / (1024.0 * 1024.0))
            .collect();
        let gpu: Vec<f64> = selected.iter().map(|s| s.gpu_pct).collect();
        let vram_ded: Vec<f64> = selected
            .iter()
            .map(|s| s.gpu_dedicated_bytes as f64 / (1024.0 * 1024.0))
            .collect();
        let vram_shared: Vec<f64> = selected
            .iter()
            .map(|s| s.gpu_shared_bytes as f64 / (1024.0 * 1024.0))
            .collect();
        let gpu_available = selected.iter().any(|s| s.gpu_available);
        let fps = frames as f64 / config.measure.as_secs_f64();
        let cpu_avg = mean(&cpu);
        let cpu_ms_per_frame = if frames > 0 {
            (cpu_avg / 100.0) * config.measure.as_secs_f64() * 1000.0 / frames as f64
        } else {
            0.0
        };
        let hz = config
            .hz
            .map(|hz| hz.to_string())
            .unwrap_or_else(|| "native".to_owned());
        let monitor = config
            .monitor
            .map(|index| index.to_string())
            .unwrap_or_else(|| "default".to_owned());

        println!(
            "RESULT backend={} mode={} hz={} monitor={} fps={:.2} frames={} \
             cpu_avg={:.2} cpu_peak={:.2} cpu_ms_per_frame={:.3} \
             ws_avg_mb={:.1} ws_peak_mb={:.1} private_avg_mb={:.1} private_peak_mb={:.1} \
             gpu_avg={:.2} gpu_peak={:.2} vram_ded_avg_mb={:.1} vram_ded_peak_mb={:.1} \
             vram_shared_avg_mb={:.1} vram_shared_peak_mb={:.1} gpu_available={} \
             startup_ms={:.1} samples={}",
            config.backend.label(),
            config.mode.label(),
            hz,
            monitor,
            fps,
            frames,
            cpu_avg,
            peak(&cpu),
            cpu_ms_per_frame,
            mean(&ws),
            peak(&ws),
            mean(&private),
            peak(&private),
            mean(&gpu),
            peak(&gpu),
            mean(&vram_ded),
            peak(&vram_ded),
            mean(&vram_shared),
            peak(&vram_shared),
            gpu_available,
            startup.as_secs_f64() * 1000.0,
            selected.len(),
        );
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum MediaKind {
        Probe,
        Preview,
        PreviewAnim,
        Full,
        Overlay,
        GifPreview,
    }

    impl MediaKind {
        fn parse(value: &str) -> Option<Self> {
            match value {
                "probe" => Some(Self::Probe),
                "preview" => Some(Self::Preview),
                "preview-anim" => Some(Self::PreviewAnim),
                "full" => Some(Self::Full),
                "overlay" => Some(Self::Overlay),
                "gif-preview" => Some(Self::GifPreview),
                _ => None,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Probe => "probe",
                Self::Preview => "preview",
                Self::PreviewAnim => "preview-anim",
                Self::Full => "full",
                Self::Overlay => "overlay",
                Self::GifPreview => "gif-preview",
            }
        }
    }

    struct MediaOutcome {
        ok: bool,
        error: String,
        width: u32,
        height: u32,
        bytes: u64,
        frames: u32,
        format: String,
    }

    impl MediaOutcome {
        fn ok(width: u32, height: u32, bytes: u64, frames: u32, format: &str) -> Self {
            Self {
                ok: true,
                error: String::new(),
                width,
                height,
                bytes,
                frames,
                format: format.to_owned(),
            }
        }

        fn err(error: impl std::fmt::Display) -> Self {
            Self {
                ok: false,
                error: error.to_string(),
                width: 0,
                height: 0,
                bytes: 0,
                frames: 0,
                format: String::new(),
            }
        }
    }

    fn mb(bytes: u64) -> f64 {
        bytes as f64 / (1024.0 * 1024.0)
    }

    fn run_media(args: &[String]) -> Result<(), String> {
        let mut kind = None;
        let mut file = None;
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--kind" | "-k" => {
                    let value = args.next().ok_or("--kind requires a value")?;
                    kind = Some(
                        MediaKind::parse(value)
                            .ok_or_else(|| format!("unknown media kind: {value}"))?,
                    );
                }
                "--file" | "-f" => {
                    let value = args.next().ok_or("--file requires a path")?;
                    file = Some(PathBuf::from(value));
                }
                "--help" | "-h" => {
                    return Err(
                        "usage: cdo-bench media --kind probe|preview|preview-anim|full|overlay|gif-preview --file PATH"
                            .to_owned(),
                    );
                }
                other => return Err(format!("unknown argument: {other}")),
            }
        }
        let kind = kind.ok_or("media mode requires --kind")?;
        let file = file.ok_or("media mode requires --file")?;
        let path = file.as_path();

        let before: MemorySnapshot = metrics::memory_snapshot();
        let cpu_before = metrics::cpu_time_100ns();
        let started = Instant::now();
        let (outcome, _keepalive): (MediaOutcome, Option<Box<dyn Any>>) = match kind {
            MediaKind::Probe => match media::probe(path) {
                Ok(info) => (
                    MediaOutcome::ok(info.width, info.height, 0, 0, info.format),
                    None,
                ),
                Err(error) => (MediaOutcome::err(error), None),
            },
            MediaKind::Preview => match media::decode_preview(path) {
                Ok(preview) => {
                    let outcome = MediaOutcome::ok(
                        preview.width,
                        preview.height,
                        preview.rgba.len() as u64,
                        1,
                        preview.info.format,
                    );
                    (outcome, Some(Box::new(preview)))
                }
                Err(error) => (MediaOutcome::err(error), None),
            },
            MediaKind::PreviewAnim => match media::decode_preview(path) {
                Ok(preview) => {
                    let animation = if gif::looks_like_gif(path) {
                        gif::decode_gif_preview(path, gif::PREVIEW_MAX_SIDE)
                            .ok()
                            .flatten()
                    } else {
                        None
                    };
                    let anim_bytes = animation
                        .as_ref()
                        .map(|animation| {
                            animation
                                .frames
                                .iter()
                                .map(|frame| frame.len() as u64)
                                .sum::<u64>()
                        })
                        .unwrap_or(0);
                    let frames = animation
                        .as_ref()
                        .map(|animation| animation.delays_ms.len() as u32)
                        .unwrap_or(0);
                    let outcome = MediaOutcome::ok(
                        preview.width,
                        preview.height,
                        preview.rgba.len() as u64 + anim_bytes,
                        frames,
                        preview.info.format,
                    );
                    (outcome, Some(Box::new((preview, animation))))
                }
                Err(error) => (MediaOutcome::err(error), None),
            },
            MediaKind::Full => match media::decode_full(path) {
                Ok(image) => {
                    let outcome = MediaOutcome::ok(
                        image.width(),
                        image.height(),
                        image.as_raw().len() as u64,
                        1,
                        "",
                    );
                    (outcome, Some(Box::new(image)))
                }
                Err(error) => (MediaOutcome::err(error), None),
            },
            MediaKind::Overlay => match media::load_overlay_source(path) {
                Ok(source) => {
                    let (width, height, bytes, frames, format) = match &source {
                        OverlaySource::Static(image) => (
                            image.width(),
                            image.height(),
                            image.as_raw().len() as u64,
                            1,
                            "",
                        ),
                        OverlaySource::Animated(gif) => (
                            gif.width,
                            gif.height,
                            gif.frames
                                .iter()
                                .map(|frame| frame.rgba.as_raw().len() as u64)
                                .sum(),
                            gif.frames.len() as u32,
                            "GIF",
                        ),
                    };
                    let outcome = MediaOutcome::ok(width, height, bytes, frames, format);
                    (outcome, Some(Box::new(source)))
                }
                Err(error) => (MediaOutcome::err(error), None),
            },
            MediaKind::GifPreview => match gif::decode_gif_preview(path, gif::PREVIEW_MAX_SIDE) {
                Ok(Some(animation)) => {
                    let bytes = animation
                        .frames
                        .iter()
                        .map(|frame| frame.len() as u64)
                        .sum();
                    let outcome = MediaOutcome::ok(
                        animation.width,
                        animation.height,
                        bytes,
                        animation.delays_ms.len() as u32,
                        "GIF",
                    );
                    (outcome, Some(Box::new(animation)))
                }
                Ok(None) => (MediaOutcome::ok(0, 0, 0, 0, "GIF"), None),
                Err(error) => (MediaOutcome::err(error), None),
            },
        };
        let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
        // Let the scheduler account the just-finished CPU burst: Windows
        // updates process kernel/user times at quantum boundaries, so reading
        // them immediately would report 0 for short decodes.
        std::thread::sleep(Duration::from_millis(2));
        let cpu_ms = metrics::cpu_time_100ns().saturating_sub(cpu_before) as f64 / 10_000.0;
        let after = metrics::memory_snapshot();

        println!(
            "MEDIA_RESULT kind={} ok={} wall_ms={:.3} cpu_ms={:.3} \
             ws_before_mb={:.2} ws_after_mb={:.2} peak_ws_mb={:.2} \
             private_before_mb={:.2} private_after_mb={:.2} peak_pagefile_mb={:.2} \
             out_w={} out_h={} out_bytes={} frames={} format={} error={:?}",
            kind.label(),
            outcome.ok,
            wall_ms,
            cpu_ms,
            mb(before.working_set),
            mb(after.working_set),
            mb(after.peak_working_set),
            mb(before.private_usage),
            mb(after.private_usage),
            mb(after.peak_pagefile_usage),
            outcome.width,
            outcome.height,
            outcome.bytes,
            outcome.frames,
            outcome.format,
            outcome.error,
        );
        Ok(())
    }

    pub fn main() -> eframe::Result {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().map(String::as_str) == Some("media") {
            if let Err(message) = run_media(&args[1..]) {
                eprintln!("{message}");
                std::process::exit(2);
            }
            return Ok(());
        }

        let config = match parse_args() {
            Ok(config) => config,
            Err(message) => {
                eprintln!("{message}");
                std::process::exit(2);
            }
        };
        let (app_config, config_file) =
            match load_config(config.config_path.as_deref(), config.mode.is_full_app()) {
                Ok(loaded) => loaded,
                Err(message) => {
                    eprintln!("{message}");
                    std::process::exit(2);
                }
            };
        let hz = config
            .hz
            .map(|hz| hz.to_string())
            .unwrap_or_else(|| "native".to_owned());
        println!(
            "BENCH_START backend={} mode={} hz={} warmup={:.1}s measure={:.1}s pid={}",
            config.backend.label(),
            config.mode.label(),
            hz,
            config.warmup.as_secs_f64(),
            config.measure.as_secs_f64(),
            std::process::id(),
        );

        let process_start = Instant::now();
        let start = Instant::now();
        let frames = Arc::new(AtomicU64::new(0));
        let first_frame = Arc::new(OnceLock::new());
        let sampler = Sampler::start();

        let result = run(
            config.clone(),
            app_config,
            config_file.clone(),
            start,
            frames.clone(),
            first_frame.clone(),
        );

        let samples = sampler.stop();
        if let Some(path) = &config_file {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::remove_file(path.with_extension("toml.bak"));
        }
        if let Err(error) = &result {
            eprintln!("BENCH_ERROR {error}");
            return result;
        }

        let startup = first_frame
            .get()
            .map(|first| first.saturating_duration_since(process_start))
            .unwrap_or_default();
        let frame_count = frames.load(Ordering::Relaxed);
        print_result(&config, &samples, frame_count, startup);

        result
    }
}

#[cfg(windows)]
fn main() -> eframe::Result {
    bench::main()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("cdo-bench currently supports Windows only");
}
