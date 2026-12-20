// Benchmark-only binary. It is never linked into the application binary.
// It runs the real settings UI with a fixed workload and samples process
// resources from Windows (CPU, working set/private bytes, GPU counters).
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
#[allow(dead_code)]
#[path = "../app_icon.rs"]
mod app_icon;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../config.rs"]
mod config;
#[cfg(windows)]
#[path = "../frame_cap.rs"]
mod frame_cap;
#[cfg(windows)]
#[path = "../geometry.rs"]
mod geometry;
#[cfg(windows)]
#[path = "../gif.rs"]
mod gif;
#[cfg(windows)]
#[path = "../hotkey_service.rs"]
mod hotkey_service;
#[cfg(windows)]
#[path = "../hotkeys.rs"]
mod hotkeys;
#[cfg(windows)]
#[path = "../images.rs"]
mod images;
#[cfg(windows)]
#[path = "../monitors.rs"]
mod monitors;
#[cfg(windows)]
#[path = "../overlay/mod.rs"]
mod overlay;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../platform.rs"]
mod platform;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../process_service.rs"]
mod process_service;
#[cfg(windows)]
#[path = "../profile_switch.rs"]
mod profile_switch;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../single_instance.rs"]
mod single_instance;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../tray_service.rs"]
mod tray_service;
#[cfg(windows)]
#[path = "../ui.rs"]
mod ui;

#[cfg(windows)]
#[path = "../bench_metrics.rs"]
mod metrics;

#[cfg(windows)]
mod bench {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    use eframe::egui;
    use eframe::wgpu;

    use crate::frame_cap::FrameCap;
    use crate::metrics::{Sample, Sampler};
    use crate::ui::OverlayApp;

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
        Idle,
        Stress,
    }

    impl Mode {
        fn parse(value: &str) -> Option<Self> {
            match value {
                "idle" => Some(Self::Idle),
                "stress" | "stress60" => Some(Self::Stress),
                _ => None,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Idle => "idle",
                Self::Stress => "stress60",
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct Config {
        backend: Backend,
        mode: Mode,
        warmup: Duration,
        measure: Duration,
    }

    struct BenchApp {
        inner: OverlayApp,
        mode: Mode,
        measure_start: Instant,
        measure_end: Instant,
        frames: Arc<AtomicU64>,
        first_frame: Arc<OnceLock<Instant>>,
    }

    impl BenchApp {
        fn new(
            cc: &eframe::CreationContext<'_>,
            config: Config,
            start: Instant,
            frames: Arc<AtomicU64>,
            first_frame: Arc<OnceLock<Instant>>,
        ) -> Self {
            let frame_cap = match config.mode {
                Mode::Idle => FrameCap::new(None),
                Mode::Stress => FrameCap::new(Some(60)),
            };
            let inner = OverlayApp::new(cc, config.backend.label().to_owned(), frame_cap);

            Self {
                inner,
                mode: config.mode,
                measure_start: start + config.warmup,
                measure_end: start + config.warmup + config.measure,
                frames,
                first_frame,
            }
        }
    }

    impl eframe::App for BenchApp {
        fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            self.inner.logic(ctx, frame);
        }

        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            let _ = self.first_frame.set(Instant::now());
            self.inner.ui(ui, frame);

            let now = Instant::now();
            if now >= self.measure_start && now < self.measure_end {
                self.frames.fetch_add(1, Ordering::Relaxed);
            }

            if now >= self.measure_end {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            } else if self.mode == Mode::Stress {
                ui.ctx().request_repaint();
            } else {
                ui.ctx().request_repaint_after(self.measure_end - now);
            }
        }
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
        let mut backend = Backend::Dx12;
        let mut mode = Mode::Stress;
        let mut warmup = WARMUP;
        let mut measure = MEASURE;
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
                        "usage: cdo-bench --backend dx12|vulkan|gl|glow --mode idle|stress \
                         [--warmup SEC] [--measure SEC]"
                            .to_owned(),
                    );
                }
                other => return Err(format!("unknown argument: {other}")),
            }
        }

        Ok(Config {
            backend,
            mode,
            warmup,
            measure,
        })
    }

    fn base_options() -> eframe::NativeOptions {
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([400.0, 400.0])
                .with_min_inner_size([400.0, 400.0])
                .with_max_inner_size([400.0, 400.0])
                .with_resizable(false)
                .with_position([100.0, 100.0])
                .with_active(true)
                .with_always_on_top(),
            ..Default::default()
        }
    }

    fn set_wgpu_backend(options: &mut eframe::NativeOptions, backend: Backend) {
        if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup
        {
            setup.instance_descriptor.backends = backend.wgpu_backends();
        }
    }

    fn run(
        config: Config,
        start: Instant,
        frames: Arc<AtomicU64>,
        first_frame: Arc<OnceLock<Instant>>,
    ) -> eframe::Result {
        match config.backend {
            Backend::Glow => {
                let mut options = base_options();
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
                        Ok(Box::new(BenchApp::new(
                            cc,
                            config,
                            start,
                            frames,
                            first_frame,
                        )))
                    }),
                )
            }
            backend => {
                let mut options = base_options();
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
                        Ok(Box::new(BenchApp::new(
                            cc,
                            config,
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

    fn print_result(config: Config, samples: &[Sample], frames: u64, startup: Duration) {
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

        println!(
            "RESULT backend={} mode={} fps={:.2} cpu_avg={:.2} cpu_peak={:.2} \
             ws_avg_mb={:.1} ws_peak_mb={:.1} private_avg_mb={:.1} private_peak_mb={:.1} \
             gpu_avg={:.2} gpu_peak={:.2} vram_ded_avg_mb={:.1} vram_ded_peak_mb={:.1} \
             vram_shared_avg_mb={:.1} vram_shared_peak_mb={:.1} gpu_available={} \
             startup_ms={:.1} samples={}",
            config.backend.label(),
            config.mode.label(),
            fps,
            mean(&cpu),
            peak(&cpu),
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

    pub fn main() -> eframe::Result {
        let config = match parse_args() {
            Ok(config) => config,
            Err(message) => {
                eprintln!("{message}");
                std::process::exit(2);
            }
        };

        println!(
            "BENCH_START backend={} mode={} warmup={:.1}s measure={:.1}s pid={}",
            config.backend.label(),
            config.mode.label(),
            config.warmup.as_secs_f64(),
            config.measure.as_secs_f64(),
            std::process::id(),
        );

        let process_start = Instant::now();
        let start = Instant::now();
        let frames = Arc::new(AtomicU64::new(0));
        let first_frame = Arc::new(OnceLock::new());
        let sampler = Sampler::start();

        let result = run(config, start, frames.clone(), first_frame.clone());

        let samples = sampler.stop();
        if let Err(error) = &result {
            eprintln!("BENCH_ERROR {error}");
            return result;
        }

        let startup = first_frame
            .get()
            .map(|first| first.saturating_duration_since(process_start))
            .unwrap_or_default();
        let frame_count = frames.load(Ordering::Relaxed);
        print_result(config, &samples, frame_count, startup);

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
