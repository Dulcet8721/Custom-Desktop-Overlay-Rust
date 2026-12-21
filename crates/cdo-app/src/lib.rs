//! Portable application orchestration: startup, renderer fallback, the
//! service event loop, logging/crash hook and composition of the settings UI
//! over the safe [`cdo_platform::Platform`].
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::env;
use std::path::PathBuf;

mod app;
mod crash;
mod logging;

pub use app::App;
use cdo_core::config::{self, AppConfig};
use cdo_core::frame_cap::FrameCap;
use cdo_platform::{InstanceListener, InstanceStart, PlatformHandle};
use eframe::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WgpuBackend {
    Auto,
    Dx12,
    Vulkan,
    Gl,
    Metal,
}

impl WgpuBackend {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "dx12" => Some(Self::Dx12),
            "vulkan" => Some(Self::Vulkan),
            "gl" | "opengl" => Some(Self::Gl),
            "metal" => Some(Self::Metal),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Dx12 => "dx12",
            Self::Vulkan => "vulkan",
            Self::Gl => "gl",
            Self::Metal => "metal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RendererChoice {
    Glow,
    Wgpu(WgpuBackend),
}

/// Errors raised while creating the eframe application after the window exists.
#[derive(Debug, thiserror::Error)]
enum AppInitError {
    /// wgpu fell back to a software adapter, which is too slow for the UI.
    #[error("wgpu selected a software adapter")]
    SoftwareAdapter,
}

impl RendererChoice {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "glow" | "opengl" => Some(Self::Glow),
            "wgpu" | "wgpu:auto" => Some(Self::Wgpu(WgpuBackend::Auto)),
            "wgpu:dx12" => Some(Self::Wgpu(WgpuBackend::Dx12)),
            "wgpu:vulkan" => Some(Self::Wgpu(WgpuBackend::Vulkan)),
            "wgpu:gl" => Some(Self::Wgpu(WgpuBackend::Gl)),
            "wgpu:metal" => Some(Self::Wgpu(WgpuBackend::Metal)),
            _ => None,
        }
    }

    fn from_config(config: &config::RendererConfig) -> Self {
        match config.api.trim().to_ascii_lowercase().as_str() {
            "glow" | "opengl" => Self::Glow,
            "wgpu" => match WgpuBackend::parse(&config.backend) {
                Some(backend) => Self::Wgpu(backend),
                None => {
                    tracing::warn!(
                        backend = %config.backend,
                        "config: unknown wgpu backend, using auto"
                    );
                    Self::Wgpu(WgpuBackend::Auto)
                }
            },
            other => {
                tracing::warn!(renderer = %other, "config: unknown renderer, using glow");
                Self::Glow
            }
        }
    }

    fn to_config(self) -> config::RendererConfig {
        match self {
            Self::Glow => config::RendererConfig {
                api: "glow".to_owned(),
                backend: "auto".to_owned(),
            },
            Self::Wgpu(backend) => config::RendererConfig {
                api: "wgpu".to_owned(),
                backend: backend.as_str().to_owned(),
            },
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Glow => "glow",
            Self::Wgpu(WgpuBackend::Auto) => "wgpu:auto",
            Self::Wgpu(WgpuBackend::Dx12) => "wgpu:dx12",
            Self::Wgpu(WgpuBackend::Vulkan) => "wgpu:vulkan",
            Self::Wgpu(WgpuBackend::Gl) => "wgpu:gl",
            Self::Wgpu(WgpuBackend::Metal) => "wgpu:metal",
        }
    }

    fn wgpu_backends(self) -> eframe::wgpu::Backends {
        match self {
            Self::Glow => eframe::wgpu::Backends::empty(),
            Self::Wgpu(WgpuBackend::Auto) => {
                eframe::wgpu::Backends::PRIMARY | eframe::wgpu::Backends::GL
            }
            Self::Wgpu(WgpuBackend::Dx12) => eframe::wgpu::Backends::DX12,
            Self::Wgpu(WgpuBackend::Vulkan) => eframe::wgpu::Backends::VULKAN,
            Self::Wgpu(WgpuBackend::Gl) => eframe::wgpu::Backends::GL,
            Self::Wgpu(WgpuBackend::Metal) => eframe::wgpu::Backends::METAL,
        }
    }
}

fn renderer_plan(preferred: RendererChoice) -> Vec<RendererChoice> {
    match preferred {
        RendererChoice::Glow => vec![
            RendererChoice::Glow,
            RendererChoice::Wgpu(WgpuBackend::Auto),
        ],
        RendererChoice::Wgpu(WgpuBackend::Auto) => vec![
            RendererChoice::Wgpu(WgpuBackend::Auto),
            RendererChoice::Glow,
        ],
        RendererChoice::Wgpu(backend) => vec![
            RendererChoice::Wgpu(backend),
            RendererChoice::Glow,
            RendererChoice::Wgpu(WgpuBackend::Auto),
        ],
    }
}

fn parse_plan(value: &str) -> Option<Vec<RendererChoice>> {
    let plan: Vec<_> = value.split(',').filter_map(RendererChoice::parse).collect();
    (!plan.is_empty()).then_some(plan)
}

fn base_options(window: Option<(i32, i32)>) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([400.0, 400.0])
        .with_min_inner_size([400.0, 400.0])
        .with_max_inner_size([400.0, 400.0])
        .with_resizable(false)
        .with_minimize_button(false)
        .with_maximize_button(false)
        // The app starts in the tray; the settings window is shown from the
        // tray, the toggle-settings hotkey or a second launch.
        .with_visible(false);
    if let Some(icon) = cdo_core::icon::logo_icon_image(64) {
        viewport = viewport.with_icon(egui::IconData {
            rgba: icon.rgba,
            width: icon.width,
            height: icon.height,
        });
    }
    if let Some((x, y)) = window {
        viewport = viewport.with_position([x as f32, y as f32]);
    }
    eframe::NativeOptions {
        viewport,
        ..Default::default()
    }
}

fn backend_name(backend: eframe::wgpu::Backend) -> &'static str {
    match backend {
        eframe::wgpu::Backend::Dx12 => "DX12",
        eframe::wgpu::Backend::Vulkan => "Vulkan",
        eframe::wgpu::Backend::Gl => "OpenGL",
        eframe::wgpu::Backend::Metal => "Metal",
        _ => "unknown",
    }
}

#[allow(clippy::too_many_arguments)]
fn build_app(
    cc: &eframe::CreationContext<'_>,
    renderer: String,
    choice: RendererChoice,
    platform: PlatformHandle,
    mut config: AppConfig,
    config_path: PathBuf,
    recovered: bool,
    instance_listener: Option<Box<dyn InstanceListener>>,
) -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
    let next_renderer = choice.to_config();
    let renderer_changed = config.renderer.api != next_renderer.api
        || config.renderer.backend != next_renderer.backend;
    config.renderer = next_renderer;
    // Rewrite the config immediately when the working renderer changed (for
    // example after a fallback launch) or when the primary file was missing /
    // recovered from backup; otherwise leave a hand-edited file untouched
    // until the normal sanitized save on exit.
    if (renderer_changed || recovered)
        && let Err(error) = config::save(&config_path, &config)
    {
        tracing::error!(
            renderer = choice.as_str(),
            path = %config_path.display(),
            %error,
            "failed to persist renderer"
        );
    }

    let frame_cap = FrameCap::new(None);
    Ok(Box::new(App::new_with_config(
        cc,
        renderer,
        frame_cap,
        platform,
        config,
        config_path,
        instance_listener,
    )))
}

fn run_glow(
    choice: RendererChoice,
    config: AppConfig,
    config_path: PathBuf,
    recovered: bool,
    platform: PlatformHandle,
    instance_listener: Option<Box<dyn InstanceListener>>,
) -> eframe::Result {
    let mut options = base_options(config.window.position());
    options.renderer = eframe::Renderer::Glow;
    options.glow_options.vsync = false;
    options.glow_options.hardware_acceleration = eframe::egui_glow::HardwareAcceleration::Required;

    eframe::run_native(
        "Custom Desktop Overlay",
        options,
        Box::new(move |cc| {
            let renderer = glow_renderer(cc, &platform)
                .map(|name| format!("glow / OpenGL / {name}"))
                .unwrap_or_else(|| "glow / OpenGL".to_owned());
            build_app(
                cc,
                renderer,
                choice,
                platform,
                config,
                config_path,
                recovered,
                instance_listener,
            )
        }),
    )
}

fn run_wgpu(
    choice: RendererChoice,
    config: AppConfig,
    config_path: PathBuf,
    recovered: bool,
    platform: PlatformHandle,
    instance_listener: Option<Box<dyn InstanceListener>>,
) -> eframe::Result {
    let mut options = base_options(config.window.position());
    options.renderer = eframe::Renderer::Wgpu;
    options.wgpu_options.surface.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;

    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.instance_descriptor.backends = choice.wgpu_backends();
    }

    eframe::run_native(
        "Custom Desktop Overlay",
        options,
        Box::new(move |cc| {
            let adapter_info = cc
                .wgpu_render_state
                .as_ref()
                .map(|render_state| render_state.adapter.get_info());
            if let Some(info) = &adapter_info
                && info.device_type == eframe::wgpu::DeviceType::Cpu
            {
                return Err(AppInitError::SoftwareAdapter.into());
            }

            let renderer = adapter_info
                .as_ref()
                .map(|info| format!("wgpu / {} / {}", backend_name(info.backend), info.name))
                .unwrap_or_else(|| "wgpu".to_owned());
            build_app(
                cc,
                renderer,
                choice,
                platform,
                config,
                config_path,
                recovered,
                instance_listener,
            )
        }),
    )
}

fn glow_renderer(cc: &eframe::CreationContext<'_>, platform: &PlatformHandle) -> Option<String> {
    let gl = cc.gl.as_ref()?;
    platform.opengl_renderer_name(&**gl)
}

fn relaunch_with_plan(plan: &[RendererChoice]) -> eframe::Result {
    let exe = env::current_exe().map_err(|err| eframe::Error::AppCreation(Box::new(err)))?;
    let plan = plan
        .iter()
        .map(|choice| choice.as_str())
        .collect::<Vec<_>>()
        .join(",");
    std::process::Command::new(exe)
        .env("CDO_RENDERER_PLAN", plan)
        .spawn()
        .map_err(|err| eframe::Error::AppCreation(Box::new(err)))?;
    Ok(())
}

/// Run the application with the platform implementation chosen by the
/// composition-root binary.
pub fn run(platform: PlatformHandle) -> eframe::Result {
    logging::init();
    crash::install_panic_hook();

    let (instance_guard, mut instance_listener) = match platform.start_single_instance() {
        InstanceStart::Existing => return Ok(()),
        InstanceStart::Primary { guard, listener } => (guard, listener),
    };

    let config_path = config::default_path();
    let loaded = config::load(&config_path);
    if let Some(warning) = &loaded.warning {
        tracing::warn!(%warning, "config");
        // A fallback relaunch inherits CDO_RENDERER_PLAN; the parent process
        // already showed the same recovery warning.
        if env::var_os("CDO_RENDERER_PLAN").is_none() {
            platform.show_error(warning);
        }
    }

    let recovered = loaded.warning.is_some();
    let config = loaded.config;
    let plan = env::var("CDO_RENDERER_PLAN")
        .ok()
        .and_then(|value| parse_plan(&value))
        .unwrap_or_else(|| renderer_plan(RendererChoice::from_config(&config.renderer)));

    let Some((current, remaining)) = plan.split_first() else {
        platform.show_error("Не удалось определить ни один вариант рендера.");
        return Ok(());
    };
    let current = *current;

    let result = match current {
        RendererChoice::Glow => run_glow(
            current,
            config.clone(),
            config_path.clone(),
            recovered,
            platform.clone(),
            instance_listener.take(),
        ),
        RendererChoice::Wgpu(_) => run_wgpu(
            current,
            config.clone(),
            config_path.clone(),
            recovered,
            platform.clone(),
            instance_listener.take(),
        ),
    };

    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            tracing::error!(renderer = current.as_str(), %error, "renderer failed");
            if !remaining.is_empty() {
                // The fallback relaunch is a fresh primary instance, so release
                // our single-instance listener and mutex before spawning it.
                drop(instance_listener.take());
                drop(instance_guard);
                let fallback = remaining
                    .first()
                    .map(|choice| choice.as_str())
                    .unwrap_or("-");
                tracing::warn!(renderer = fallback, "trying fallback renderer");
                return match relaunch_with_plan(remaining) {
                    Ok(()) => Ok(()),
                    Err(error) => {
                        tracing::error!(
                            renderer = fallback,
                            %error,
                            "fallback renderer failed to start"
                        );
                        platform.show_error(&format!(
                            "Не удалось запустить запасной рендер '{fallback}'.\n\n{error}"
                        ));
                        Err(error)
                    }
                };
            }

            platform.show_error(&format!(
                "Не удалось запустить рендер '{}'.\n\n{error}",
                current.as_str()
            ));
            Err(error)
        }
    }
}
