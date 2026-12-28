#![allow(unsafe_code)]
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{
    COLORREF, E_FAIL, HANDLE, HINSTANCE, HMODULE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT,
    WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Graphics::Direct3D::Fxc::{
    D3DCOMPILE_ENABLE_STRICTNESS, D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0,
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
    D3D11_COMPARISON_NEVER, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CULL_NONE, D3D11_FILL_SOLID,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_RASTERIZER_DESC, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
    D3D11CreateDevice, ID3D11Buffer, ID3D11ClassLinkage, ID3D11DepthStencilView, ID3D11Device,
    ID3D11DeviceContext, ID3D11InputLayout, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice3, IDCompositionDesktopDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGIOutput, IDXGISwapChain1,
};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::INFINITE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HTTRANSPARENT, HWND_TOPMOST,
    KillTimer, LWA_ALPHA, MA_NOACTIVATE, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW,
    PostMessageW, PostQuitMessage, QS_ALLINPUT, RegisterClassW, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, SetLayeredWindowAttributes,
    SetPropW, SetTimer, SetWindowPos, ShowWindow, TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_QUIT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, Interface, PCSTR, PCWSTR};

use cdo_core::geometry::{self, RectI};
use cdo_core::media::OverlaySource;
use cdo_platform::OverlayRequest;

const WM_APP_REQUEST: u32 = WM_APP + 1;
const WM_APP_SHUTDOWN: u32 = WM_APP + 2;
const TIMER_GIF_ID: usize = 2;

const VERTEX_SHADER: &str = r#"
cbuffer Params : register(b0)
{
    float4 quad;   // x, y, width, height in target pixels
    float4 target; // target width, height, 0, 0
};

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut VSMain(uint vid : SV_VertexID)
{
    float2 corner = float2((vid << 1) & 2, vid & 2);
    VSOut o;
    o.pos = float4(corner * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    float2 pixel = corner * target.xy;
    o.uv = (pixel - quad.xy) / quad.zw;
    return o;
}
"#;

const PIXEL_SHADER: &str = r#"
cbuffer Params : register(b0)
{
    float4 quad;   // x, y, width, height in target pixels
    float4 target; // target width, height, source width, source height
};

Texture2D image : register(t0);
SamplerState linear_sampler : register(s0);

float cubic_weight(int i, float t)
{
    float t2 = t * t;
    float t3 = t2 * t;
    if (i == 0) return -0.5 * t + t2 - 0.5 * t3;
    if (i == 1) return 1.0 - 2.5 * t2 + 1.5 * t3;
    if (i == 2) return 0.5 * t + 2.0 * t2 - 1.5 * t3;
    return -0.5 * t2 + 0.5 * t3;
}

float4 bicubic_sample(float2 uv, float2 source_size)
{
    float2 coord = uv * source_size - 0.5;
    float2 base = floor(coord);
    float2 f = coord - base;
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    [unroll] for (int y = 0; y < 4; ++y)
    {
        [unroll] for (int x = 0; x < 4; ++x)
        {
            float2 tap = (base + float2((float)x - 1.0, (float)y - 1.0) + 0.5) / source_size;
            float w = cubic_weight(x, f.x) * cubic_weight(y, f.y);
            sum += image.SampleLevel(linear_sampler, tap, 0.0) * w;
        }
    }
    return sum;
}

float4 PSMain(float4 pos : SV_Position, float2 uv : TEXCOORD0) : SV_Target
{
    if (any(uv < 0.0) || any(uv > 1.0))
    {
        discard;
    }
    // Single-level Catmull-Rom bicubic; no mip chain (the old mismatch was
    // mostly sub-pixel quad placement, now snapped to whole pixels on the CPU).
    float4 color = bicubic_sample(uv, target.zw);
    color = saturate(color);
    return float4(color.rgb * color.a, color.a);
}
"#;

// -------------------------------------------------------------------------
// Mailbox shared between the UI thread and the overlay thread.
// -------------------------------------------------------------------------

struct MailboxState {
    request: Option<OverlayRequest>,
    version: u64,
}

struct Mailbox {
    latest: Mutex<MailboxState>,
    /// True while a wake-up message is queued; further updates only replace
    /// the stored request, so a burst of slider moves posts one message.
    wake_pending: AtomicBool,
}

pub(super) struct Backend {
    hwnd: HWND,
    mailbox: Arc<Mailbox>,
    thread: Option<JoinHandle<()>>,
}

// SAFETY: `hwnd` is only passed to `PostMessageW`, which is safe to call from
// any thread for a window owned by another thread; it is never dereferenced
// here. `Drop` posts the thread's shutdown message and joins the owner thread
// before the handle is forgotten.
unsafe impl Send for Backend {}

impl Backend {
    pub(super) fn start() -> Option<Self> {
        let mailbox = Arc::new(Mailbox {
            latest: Mutex::new(MailboxState {
                request: None,
                version: 0,
            }),
            wake_pending: AtomicBool::new(false),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let (ack_tx, ack_rx) = mpsc::channel::<()>();
        let thread_mailbox = Arc::clone(&mailbox);
        let thread = std::thread::Builder::new()
            .name("cdo-overlay".to_owned())
            .spawn(move || overlay_thread(thread_mailbox, ready_tx, ack_rx))
            .ok()?;

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Some(hwnd)) => {
                ack_tx.send(()).ok()?;
                Some(Self {
                    hwnd: HWND(hwnd as *mut c_void),
                    mailbox,
                    thread: Some(thread),
                })
            }
            _ => None,
        }
    }

    pub(super) fn update(&self, request: OverlayRequest) {
        if let Ok(mut state) = self.mailbox.latest.lock() {
            state.request = Some(request);
            state.version = state.version.wrapping_add(1);
        }
        if !self.mailbox.wake_pending.swap(true, Ordering::AcqRel) {
            // SAFETY: `PostMessageW` is thread-safe and the window handle stays
            // valid until `Drop` posts WM_APP_SHUTDOWN and joins the owner thread.
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_REQUEST, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        // SAFETY: same as in `update`; WM_APP_SHUTDOWN makes the overlay thread
        // destroy its window, release GPU resources and exit.
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            // Give the overlay thread a short grace period to exit if idle, but
            // never block app exit on a long image/animation decode.
            let (done_tx, done_rx) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("cdo-overlay-join".to_owned())
                .spawn(move || {
                    let _ = thread.join();
                    let _ = done_tx.send(());
                });
            if spawned.is_ok() {
                let _ = done_rx.recv_timeout(Duration::from_millis(250));
            }
        }
    }
}

// -------------------------------------------------------------------------
// Overlay thread: window + D3D11 + DirectComposition state machine.
// -------------------------------------------------------------------------

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

struct CachedImage {
    path: PathBuf,
    reload_token: u64,
    width: u32,
    height: u32,
    srv: ID3D11ShaderResourceView,
    texture: ID3D11Texture2D,
    animation: Option<GifAnimation>,
}

/// Pre-decoded GIF frames. Playback advances `current` and re-uploads the
/// frame into `CachedImage::texture`; nothing is decoded during playback.
struct GifAnimation {
    frames: Vec<image::RgbaImage>,
    delays_ms: Vec<u32>,
    current: usize,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct QuadConstants {
    quad: [f32; 4],
    target: [f32; 4],
}

struct GpuOverlay {
    hwnd: HWND,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dcomp: IDCompositionDesktopDevice,
    target: IDCompositionTarget,
    visual: IDCompositionVisual,
    factory: IDXGIFactory2,
    swapchain: Option<IDXGISwapChain1>,
    rtv: Option<ID3D11RenderTargetView>,
    target_size: (u32, u32),
    window_rect: Option<RectI>,
    shown: bool,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    rasterizer: ID3D11RasterizerState,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    image: Option<CachedImage>,
    image_generation: u64,
    /// (image generation, scale bits, window width, window height) of the
    /// frame currently presented in the swap chain; `None` after a swap-chain
    /// resize or texture reload.
    drawn: Option<(u64, u32, u32, u32)>,
    animation_timer: bool,
    last_view: Option<RenderView>,
    /// D3D11 feature level 10_0 limits 2D textures and swap chains to 8192 px;
    /// feature level 11_0 allows 16384 px.
    max_texture_side: u32,
}

#[derive(Clone, Copy)]
struct RenderView {
    constants: QuadConstants,
    width: f32,
    height: f32,
}

impl GpuOverlay {
    fn new(hwnd: HWND) -> windows::core::Result<Self> {
        let feature_levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
        let mut device: Option<ID3D11Device> = None;
        let mut feature_level = D3D_FEATURE_LEVEL::default();
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: requests a hardware D3D11 device; out-pointers are valid
        // locals and the feature list outlives the call. BGRA support is
        // required by DirectComposition.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut feature_level),
                Some(&mut context),
            )?;
        }
        let device = device.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let context = context.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let max_texture_side = if feature_level == D3D_FEATURE_LEVEL_11_0 {
            16_384
        } else {
            8_192
        };

        let (vs_bytes, ps_bytes) = compile_shaders()?;
        let mut vs: Option<ID3D11VertexShader> = None;
        let mut ps: Option<ID3D11PixelShader> = None;
        // SAFETY: `vs_bytes` is compiled vertex bytecode alive for the call;
        // `vs` is a valid out-pointer and class linkage may be `None`.
        unsafe {
            device.CreateVertexShader(&vs_bytes, None::<&ID3D11ClassLinkage>, Some(&mut vs))?;
        }
        // SAFETY: `ps_bytes` is compiled pixel bytecode alive for the call;
        // `ps` is a valid out-pointer and class linkage may be `None`.
        unsafe {
            device.CreatePixelShader(&ps_bytes, None::<&ID3D11ClassLinkage>, Some(&mut ps))?;
        }
        let vs = vs.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let ps = ps.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

        let rasterizer_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            FrontCounterClockwise: BOOL(0),
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: BOOL(1),
            ScissorEnable: BOOL(0),
            MultisampleEnable: BOOL(0),
            AntialiasedLineEnable: BOOL(0),
        };
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let buffer_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<QuadConstants>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut rasterizer: Option<ID3D11RasterizerState> = None;
        let mut sampler: Option<ID3D11SamplerState> = None;
        let mut constants: Option<ID3D11Buffer> = None;
        // SAFETY: `rasterizer_desc` is fully initialized; `rasterizer` is a
        // valid out-pointer for the new COM state object.
        unsafe {
            device.CreateRasterizerState(&rasterizer_desc, Some(&mut rasterizer))?;
        }
        // SAFETY: `sampler_desc` is fully initialized; `sampler` is a valid
        // out-pointer for the new COM state object.
        unsafe {
            device.CreateSamplerState(&sampler_desc, Some(&mut sampler))?;
        }
        // SAFETY: `buffer_desc` is fully initialized; no initial data is
        // needed and `constants` is a valid out-pointer.
        unsafe {
            device.CreateBuffer(&buffer_desc, None, Some(&mut constants))?;
        }
        let rasterizer = rasterizer.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let sampler = sampler.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let constants = constants.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

        let dxgi_device: IDXGIDevice = device.cast()?;
        // SAFETY: CreateDXGIFactory2 has no pointer preconditions and returns a
        // new COM factory owned by the caller.
        let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))? };
        // SAFETY: `dxgi_device` is a valid DXGI device and the returned desktop
        // device is a new COM interface owned by the caller.
        let dcomp: IDCompositionDesktopDevice = unsafe { DCompositionCreateDevice3(&dxgi_device)? };
        // SAFETY: `dcomp` is a valid composition device and `hwnd` is a window
        // owned by this thread; the returned target is owned by the caller.
        let target = unsafe { dcomp.CreateTargetForHwnd(hwnd, true)? };
        // SAFETY: `dcomp` is a valid composition device; the returned visual is
        // a new COM interface owned by the caller.
        let visual_v2 = unsafe { dcomp.CreateVisual()? };
        let visual: IDCompositionVisual = visual_v2.cast()?;

        Ok(Self {
            hwnd,
            device,
            context,
            dcomp,
            target,
            visual,
            factory,
            swapchain: None,
            rtv: None,
            target_size: (0, 0),
            window_rect: None,
            shown: false,
            vs,
            ps,
            rasterizer,
            sampler,
            constants,
            image: None,
            image_generation: 0,
            drawn: None,
            animation_timer: false,
            last_view: None,
            max_texture_side,
        })
    }

    /// Apply `request`. Returns `true` when the failure is worth retrying
    /// (missing/unreadable image); GPU errors and invalid scales just hide the
    /// overlay and are logged once.
    fn apply(&mut self, request: &OverlayRequest) -> bool {
        if !request.visible {
            self.clear_resources();
            return false;
        }
        let (Some(monitor), Some(path)) = (request.monitor, request.image.as_deref()) else {
            self.clear_resources();
            return false;
        };
        if monitor.width <= 0 || monitor.height <= 0 {
            self.clear_resources();
            return false;
        }

        let needs_upload = self
            .image
            .as_ref()
            .is_none_or(|image| image.path != path || image.reload_token != request.reload_token);
        let mut uploaded_new_image = false;
        if needs_upload {
            // Release the pipeline's reference to the old texture before
            // dropping it (and while the new image is being decoded).
            self.unbind_image_srv();
            self.image = None;
            self.stop_animation_timer();
            let loaded = match cdo_core::media::load_overlay_source(path) {
                Ok(source) => source,
                Err(error) => {
                    tracing::warn!("overlay: {}: {error}", path.display());
                    self.clear_resources();
                    return true;
                }
            };
            let max_side = self.max_texture_side;
            let (width, height, upload, animation) = match loaded {
                OverlaySource::Static(rgba) => {
                    let rgba = fit_texture_side(rgba, max_side);
                    let upload = self.upload_texture(&rgba);
                    (rgba.width(), rgba.height(), upload, None)
                }
                OverlaySource::Animated(gif) => {
                    let mut frames = Vec::with_capacity(gif.frames.len());
                    let mut delays_ms = Vec::with_capacity(gif.frames.len());
                    for frame in gif.frames {
                        frames.push(fit_texture_side(frame.rgba, max_side));
                        delays_ms.push(frame.delay_ms);
                    }
                    let width = frames.first().map_or(gif.width, |frame| frame.width());
                    let height = frames.first().map_or(gif.height, |frame| frame.height());
                    let upload = frames
                        .first()
                        .map(|frame| self.upload_texture(frame))
                        .unwrap_or_else(|| Err(windows::core::Error::from(E_FAIL)));
                    (
                        width,
                        height,
                        upload,
                        Some(GifAnimation {
                            frames,
                            delays_ms,
                            current: 0,
                        }),
                    )
                }
            };
            match upload {
                Ok((texture, srv)) => {
                    self.image = Some(CachedImage {
                        path: path.to_path_buf(),
                        reload_token: request.reload_token,
                        width,
                        height,
                        srv,
                        texture,
                        animation,
                    });
                    self.image_generation = self.image_generation.wrapping_add(1);
                    self.drawn = None;
                    uploaded_new_image = true;
                }
                Err(error) => {
                    tracing::error!("overlay: texture upload failed: {error}");
                    self.clear_resources();
                    return false;
                }
            }
        }
        let Some((image_width, image_height)) =
            self.image.as_ref().map(|image| (image.width, image.height))
        else {
            self.clear_resources();
            return false;
        };

        let (mut scaled_w, mut scaled_h) =
            geometry::scaled_size(image_width, image_height, request.scale);
        if scaled_w <= 0 || scaled_h <= 0 {
            self.clear_resources();
            return false;
        }
        // Textures/swap chains are capped by the D3D feature level (16384 px
        // on FL11, 8192 px on FL10); shrink the quad proportionally instead of
        // cropping a larger scaled image.
        let max_side = self.max_texture_side as f32;
        let longest = scaled_w.max(scaled_h);
        if longest as f32 > max_side {
            let factor = max_side / longest as f32;
            scaled_w = (scaled_w as f32 * factor).round().clamp(1.0, max_side) as i32;
            scaled_h = (scaled_h as f32 * factor).round().clamp(1.0, max_side) as i32;
        }

        // Size the window and its swap chain to the currently scaled image
        // instead of reserving a permanent 2x source-size surface. This keeps
        // VRAM proportional to what is actually shown; changing scale resizes
        // the swap chain once, while changing only the offset/monitor still
        // moves the window without redrawing or reallocating. DXGI swap chains
        // are capped at 16384 px per side.
        let window_width = scaled_w as u32;
        let window_height = scaled_h as u32;
        let (window_x, window_y) = geometry::overlay_origin_for_size(
            monitor,
            window_width as i32,
            window_height as i32,
            request.offset_x,
            request.offset_y,
        );
        let window_rect = RectI {
            x: window_x,
            y: window_y,
            width: window_width as i32,
            height: window_height as i32,
        };
        // A new image with a different size hides the old frame before the
        // window/swap-chain resize so it never flashes in the new geometry.
        // Scale changes happen while dragging the slider, so the visible window
        // is resized in place and immediately redrawn instead of blinking.
        let size_changed = self.window_rect.is_some_and(|rect| {
            rect.width != window_rect.width || rect.height != window_rect.height
        });
        if size_changed && uploaded_new_image {
            self.hide();
        }
        if let Err(error) = self.ensure_target(window_rect) {
            tracing::error!("overlay: target setup failed: {error}");
            self.clear_resources();
            return false;
        }

        let draw_key = (
            self.image_generation,
            request.scale.to_bits(),
            window_width,
            window_height,
        );
        if self.drawn != Some(draw_key) || !self.shown {
            // Snap the quad origin to whole pixels: a half-pixel offset would
            // resample the image between pixel centres (blurring small images
            // even at the bicubic shader's texel centres).
            let quad_x = (window_width as i32 - scaled_w) / 2;
            let quad_y = (window_height as i32 - scaled_h) / 2;
            let constants = QuadConstants {
                quad: [
                    quad_x as f32,
                    quad_y as f32,
                    scaled_w as f32,
                    scaled_h as f32,
                ],
                target: [
                    window_width as f32,
                    window_height as f32,
                    image_width as f32,
                    image_height as f32,
                ],
            };
            self.last_view = Some(RenderView {
                constants,
                width: window_width as f32,
                height: window_height as f32,
            });
            let presented = match (self.rtv.as_ref(), self.image.as_ref()) {
                (Some(rtv), Some(image)) => Some(self.render(
                    rtv,
                    image,
                    &constants,
                    window_width as f32,
                    window_height as f32,
                )),
                _ => None,
            };
            let Some(presented) = presented else {
                self.clear_resources();
                return false;
            };
            if let Err(error) = presented {
                tracing::error!("overlay: present failed: {error}");
                self.clear_resources();
                return false;
            }
            self.drawn = Some(draw_key);
        }
        if !self.shown {
            // SAFETY: `self.hwnd` belongs to this thread; SW_SHOWNA shows the
            // window without activating it.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNA);
            }
            self.shown = true;
        }
        // Re-assert topmost for every applied visible request. A game window
        // activated or switching to fullscreen after the overlay appeared can
        // end up above it; foreground events resend the same request so the
        // overlay is raised back above the new foreground window.
        // SAFETY: `self.hwnd` is a valid window on this thread; topmost with
        // SWP_NOACTIVATE keeps focus elsewhere while showing the overlay.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            );
        }
        if let Some(delay) = self
            .image
            .as_ref()
            .and_then(|image| image.animation.as_ref())
            .map(|animation| animation.delays_ms[animation.current])
        {
            self.start_animation_timer(delay);
        }
        false
    }

    fn hide(&mut self) {
        self.stop_animation_timer();
        if self.shown {
            // SAFETY: hwnd belongs to this thread.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    /// Hide the overlay and release the decoded frames, texture and swap-chain
    /// resources while nothing is shown. The next visible request reloads and
    /// recreates them.
    fn unbind_image_srv(&self) {
        // SAFETY: `context` belongs to this overlay thread; clearing the PS
        // shader-resource slot releases the pipeline's reference to any image
        // texture before it is dropped.
        unsafe {
            self.context.PSSetShaderResources(0, Some(&[None]));
        }
    }

    fn clear_resources(&mut self) {
        self.hide();
        self.unbind_image_srv();
        self.image = None;
        self.drawn = None;
        self.last_view = None;
        if self.rtv.is_some() || self.swapchain.is_some() {
            // SAFETY: `context` belongs to this overlay thread; unbinding the
            // render target lets the swap chain and RTV be released.
            unsafe {
                self.context
                    .OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            }
        }
        self.rtv = None;
        // SAFETY: `visual` is a valid COM object owned by this struct.
        // Detach content unconditionally: ensure_target may have set it and
        // then failed before storing `self.swapchain` locally.
        unsafe {
            let _ = self.visual.SetContent(None::<&windows::core::IUnknown>);
        }
        // SAFETY: `dcomp` is a valid composition device; Commit applies the
        // detached-content change on this thread.
        unsafe {
            let _ = self.dcomp.Commit();
        }
        self.swapchain = None;
        self.target_size = (0, 0);
        self.window_rect = None;
    }

    fn start_animation_timer(&mut self, delay_ms: u32) {
        if self.animation_timer {
            return;
        }
        // SAFETY: `hwnd` belongs to this thread; a single timer id drives GIF
        // frame advances while the overlay is visible.
        let timer = unsafe { SetTimer(Some(self.hwnd), TIMER_GIF_ID, delay_ms.max(10), None) };
        if timer == 0 {
            tracing::error!("overlay: SetTimer failed to start GIF animation");
            self.animation_timer = false;
        } else {
            self.animation_timer = true;
        }
    }

    fn stop_animation_timer(&mut self) {
        if self.animation_timer {
            // SAFETY: stops the timer armed in `start_animation_timer`.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_GIF_ID);
            }
            self.animation_timer = false;
        }
    }

    /// Advance to the next GIF frame, refresh the texture and present it, then
    /// re-arm the timer for that frame's delay. Runs on the overlay thread.
    fn tick_animation(&mut self) {
        if !self.shown {
            self.stop_animation_timer();
            return;
        }
        let Some(view) = self.last_view else {
            return;
        };
        let Some(image) = self.image.as_mut() else {
            self.stop_animation_timer();
            return;
        };
        let Some(animation) = image.animation.as_mut() else {
            self.stop_animation_timer();
            return;
        };
        animation.current = (animation.current + 1) % animation.frames.len();
        let delay = animation.delays_ms[animation.current];
        let frame = &animation.frames[animation.current];
        let texture = image.texture.clone();
        let row_pitch = image.width * 4;
        let total_bytes = row_pitch * image.height;
        // SAFETY: `frame` has exactly width * height * 4 RGBA bytes, matching
        // the DEFAULT-usage single-level texture created for this image;
        // UpdateSubresource copies the frame synchronously.
        unsafe {
            self.context.UpdateSubresource(
                &texture,
                0,
                None,
                frame.as_raw().as_ptr() as *const c_void,
                row_pitch,
                total_bytes,
            );
        }
        let presented = match (self.rtv.as_ref(), self.image.as_ref()) {
            (Some(rtv), Some(image)) => {
                Some(self.render(rtv, image, &view.constants, view.width, view.height))
            }
            _ => None,
        };
        if let Some(presented) = presented
            && let Err(error) = presented
        {
            tracing::error!("overlay: GIF present failed: {error}");
            self.clear_resources();
            return;
        }
        // SAFETY: re-arms the same timer id for the next frame's delay.
        let timer = unsafe { SetTimer(Some(self.hwnd), TIMER_GIF_ID, delay.max(10), None) };
        if timer == 0 {
            tracing::error!("overlay: SetTimer failed to arm the next GIF frame");
            self.animation_timer = false;
        }
    }

    fn upload_texture(
        &self,
        rgba: &image::RgbaImage,
    ) -> windows::core::Result<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
        let (width, height) = (rgba.width(), rgba.height());
        let bytes = rgba.as_raw();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        // SAFETY: `desc` describes a valid shader-resource texture; no
        // initial data is supplied because the frame is written below.
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut texture))?;
        }
        let texture = texture.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let mut srv: Option<ID3D11ShaderResourceView> = None;
        // SAFETY: default SRV for a valid shader-resource texture; out-pointer
        // is a valid local.
        unsafe {
            self.device
                .CreateShaderResourceView(&texture, None, Some(&mut srv))?;
        }
        let srv = srv.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        // SAFETY: `bytes` is tightly packed width * height * 4 bytes; the
        // texture is DEFAULT usage with the matching format and dimensions.
        unsafe {
            self.context.UpdateSubresource(
                &texture,
                0,
                None,
                bytes.as_ptr() as *const c_void,
                width * 4,
                bytes.len() as u32,
            );
        }
        Ok((texture, srv))
    }

    fn ensure_target(&mut self, window_rect: RectI) -> windows::core::Result<()> {
        let width = window_rect.width as u32;
        let height = window_rect.height as u32;

        if self.window_rect != Some(window_rect) {
            // SAFETY: hwnd belongs to this thread; moving/resizing a top-most
            // popup without activation keeps focus in the user's application.
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    window_rect.x,
                    window_rect.y,
                    window_rect.width,
                    window_rect.height,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                )?;
            }
            self.window_rect = Some(window_rect);
        }

        if self.swapchain.is_none() {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };
            // SAFETY: composition swap chain has no HWND output; device and
            // descriptor are valid, `None` output means no output restriction.
            let swapchain = unsafe {
                self.factory.CreateSwapChainForComposition(
                    &self.device,
                    &desc,
                    None::<&IDXGIOutput>,
                )?
            };
            // SAFETY: `self.visual` is a valid COM visual owned by this struct.
            unsafe {
                self.visual.SetContent(&swapchain)?;
            }
            // SAFETY: `self.target` and `self.visual` are valid COM interfaces
            // owned by this struct.
            unsafe {
                self.target.SetRoot(&self.visual)?;
            }
            // SAFETY: `self.dcomp` is a valid composition device; Commit applies
            // the pending visual changes on this thread.
            unsafe {
                self.dcomp.Commit()?;
            }
            // SAFETY: `swapchain` is a valid 2-buffer flip swap chain; buffer 0
            // is the back-buffer reference returned for rendering.
            let backbuffer: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0) }?;
            self.rtv = Some(create_render_target(&self.device, &backbuffer)?);
            self.swapchain = Some(swapchain);
            self.target_size = (width, height);
            self.drawn = None;
        } else if self.target_size != (width, height) {
            // SAFETY: unbind render targets on the valid device context so the
            // old back buffer is not referenced during resize.
            unsafe {
                self.context
                    .OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            }
            // SAFETY: flushing submits pending commands on this context before
            // the swap chain is resized; bindings are restored on next render.
            unsafe {
                self.context.Flush();
            }
            self.rtv = None;
            let swapchain = self.swapchain.as_ref();
            let Some(swapchain) = swapchain else {
                return Ok(());
            };
            // SAFETY: RTV was dropped above; size and format match the target.
            unsafe {
                swapchain.ResizeBuffers(
                    2,
                    width,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
            // SAFETY: `swapchain` was just resized; buffer 0 is the new
            // back-buffer reference returned for rendering.
            let backbuffer: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0) }?;
            self.rtv = Some(create_render_target(&self.device, &backbuffer)?);
            self.target_size = (width, height);
            self.drawn = None;
        }
        Ok(())
    }

    fn render(
        &self,
        rtv: &ID3D11RenderTargetView,
        image: &CachedImage,
        constants: &QuadConstants,
        viewport_width: f32,
        viewport_height: f32,
    ) -> windows::core::Result<()> {
        let Some(swapchain) = self.swapchain.as_ref() else {
            return Ok(());
        };
        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: viewport_width,
            Height: viewport_height,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        // SAFETY: `rtv` is a valid render-target view for this device and the
        // clear color slice is a temporary value alive for the call.
        unsafe {
            self.context
                .ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 0.0]);
        }
        // SAFETY: `self.constants` is a valid constant buffer and `constants`
        // points to a live `QuadConstants` value for the duration of the call.
        unsafe {
            self.context.UpdateSubresource(
                &self.constants,
                0,
                None,
                constants as *const QuadConstants as *const c_void,
                0,
                0,
            );
        }
        // SAFETY: `self.context` is a valid device context; `None` clears the
        // input layout binding.
        unsafe {
            self.context.IASetInputLayout(None::<&ID3D11InputLayout>);
        }
        // SAFETY: valid device context; the topology argument is a plain enum.
        unsafe {
            self.context
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        }
        // SAFETY: `self.vs` is a valid vertex shader owned by this struct.
        unsafe {
            self.context.VSSetShader(&self.vs, None);
        }
        // SAFETY: `self.ps` is a valid pixel shader owned by this struct.
        unsafe {
            self.context.PSSetShader(&self.ps, None);
        }
        // SAFETY: `self.rasterizer` is a valid rasterizer state owned by this struct.
        unsafe {
            self.context.RSSetState(&self.rasterizer);
        }
        // SAFETY: `viewport` is a live local array element for the call.
        unsafe {
            self.context.RSSetViewports(Some(&[viewport]));
        }
        // SAFETY: `rtv` is a valid render-target view; no depth-stencil view is bound.
        unsafe {
            self.context
                .OMSetRenderTargets(Some(&[Some(rtv.clone())]), None::<&ID3D11DepthStencilView>);
        }
        // SAFETY: `image.srv` references the texture kept alive in `self.image`.
        unsafe {
            self.context
                .PSSetShaderResources(0, Some(&[Some(image.srv.clone())]));
        }
        // SAFETY: `self.sampler` is a valid sampler state owned by this struct.
        unsafe {
            self.context
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        }
        // SAFETY: `self.constants` is a valid constant buffer owned by this struct.
        unsafe {
            self.context
                .VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
        }
        // SAFETY: `self.constants` is a valid constant buffer owned by this struct.
        unsafe {
            self.context
                .PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
        }
        // SAFETY: the pipeline state is fully bound and Draw issues 3 vertices.
        unsafe {
            self.context.Draw(3, 0);
        }
        // SAFETY: `swapchain` is a valid swap chain; Present synchronizes with
        // vsync interval 1 and flags 0.
        unsafe {
            swapchain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

fn create_render_target(
    device: &ID3D11Device,
    backbuffer: &ID3D11Texture2D,
) -> windows::core::Result<ID3D11RenderTargetView> {
    let mut view: Option<ID3D11RenderTargetView> = None;
    // SAFETY: `backbuffer` is a valid swap-chain texture and `view` is a valid
    // out-pointer; `None` selects the default render-target view description.
    unsafe {
        device.CreateRenderTargetView(backbuffer, None, Some(&mut view))?;
    }
    view.ok_or_else(|| windows::core::Error::from(E_FAIL))
}

fn compile_shaders() -> windows::core::Result<(Vec<u8>, Vec<u8>)> {
    // Shader Model 4.0 works on both D3D feature levels 10_0 and 11_0
    // (the shader uses no SM5-only features), so the FL10 fallback is real.
    let vertex = compile_shader(VERTEX_SHADER, c"VSMain", c"vs_4_0")?;
    let pixel = compile_shader(PIXEL_SHADER, c"PSMain", c"ps_4_0")?;
    Ok((vertex, pixel))
}

fn compile_shader(
    source: &str,
    entry: &std::ffi::CStr,
    target: &std::ffi::CStr,
) -> windows::core::Result<Vec<u8>> {
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: source, entry point and target are valid NUL-terminated strings
    // that live for the call; `blob`/`errors` are valid out-parameters.
    let result = unsafe {
        D3DCompile(
            source.as_ptr() as *const c_void,
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR::from_raw(entry.as_ptr().cast()),
            PCSTR::from_raw(target.as_ptr().cast()),
            D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut blob,
            Some(&mut errors),
        )
    };
    if let Err(error) = result {
        if let Some(errors) = errors {
            // SAFETY: `errors` is a valid blob owned by this scope and its
            // buffer remains alive for these calls.
            let error_ptr = unsafe { errors.GetBufferPointer() };
            // SAFETY: `errors` is a valid blob; the length matches the buffer
            // returned by GetBufferPointer.
            let error_len = unsafe { errors.GetBufferSize() };
            // SAFETY: `error_ptr` points to `error_len` initialized bytes owned
            // by `errors`, which is not mutated while the slice is used.
            let bytes = unsafe { std::slice::from_raw_parts(error_ptr as *const u8, error_len) };
            let message = String::from_utf8_lossy(bytes)
                .trim_end_matches('\0')
                .to_owned();
            tracing::error!("overlay: shader compilation failed: {error}: {message}");
        }
        return Err(error);
    }
    let blob = blob.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    // SAFETY: `blob` is a valid blob that owns the compiled bytecode.
    let blob_ptr = unsafe { blob.GetBufferPointer() };
    // SAFETY: `blob` is a valid blob; the length matches its bytecode buffer.
    let blob_len = unsafe { blob.GetBufferSize() };
    // SAFETY: `blob_ptr` points to `blob_len` initialized bytecode bytes owned
    // by `blob`, which stays alive until the copy completes.
    let bytes = unsafe { std::slice::from_raw_parts(blob_ptr as *const u8, blob_len) };
    Ok(bytes.to_vec())
}

fn create_overlay_window() -> Option<HWND> {
    let class_name = format!("CDO_OverlayWindow-{}", std::process::id());
    let class_wide = wide_null(&class_name);
    // SAFETY: `GetModuleHandleW(None)` returns this executable's module handle.
    let module = unsafe { GetModuleHandleW(None) }.ok()?;
    let instance = HINSTANCE(module.0);
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: PCWSTR::from_raw(class_wide.as_ptr()),
        ..Default::default()
    };
    // SAFETY: `window_class` is fully initialized; the class name lives while
    // the class is registered and for the window creation below.
    if unsafe { RegisterClassW(&window_class) } == 0 {
        tracing::error!("overlay: RegisterClassW failed");
        return None;
    }
    // SAFETY: valid class name and instance. The window is a hidden popup
    // without a redirection bitmap (DirectComposition renders into it),
    // top-most, without a taskbar button and never activated.
    //
    // Click-through: `WS_EX_LAYERED | WS_EX_TRANSPARENT` makes the window
    // manager exclude the window from hit-testing system-wide (so clicks reach
    // applications in other processes too); `HTTRANSPARENT` alone only falls
    // through to windows of the same thread. `WS_EX_NOREDIRECTIONBITMAP` keeps
    // per-pixel alpha via DirectComposition, and the layered attributes call is
    // still required: a layered window without attributes is never composed.
    let created = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            PCWSTR::from_raw(class_wide.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
    };
    match created {
        Ok(hwnd) => {
            // SAFETY: `hwnd` was just created on this thread as a layered
            // window; alpha 255 with LWA_ALPHA enables it for composition
            // without changing the per-pixel alpha produced by
            // DirectComposition.
            let layered = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) };
            if let Err(error) = layered {
                tracing::warn!("overlay: SetLayeredWindowAttributes failed: {error}");
            }
            // SAFETY: `hwnd` is our window. The documented `NonRudeHWND`
            // property (value 1) tells Explorer this window must never be
            // treated as a fullscreen app, so the taskbar stays visible even
            // when the overlay covers a whole monitor. The property lives as
            // long as the window.
            unsafe {
                if let Err(error) = SetPropW(
                    hwnd,
                    windows::core::w!("NonRudeHWND"),
                    Some(HANDLE(std::ptr::dangling_mut::<c_void>())),
                ) {
                    tracing::warn!("overlay: SetPropW(NonRudeHWND) failed: {error}");
                }
            }
            Some(hwnd)
        }
        Err(error) => {
            tracing::error!("overlay: CreateWindowExW failed: {error}");
            None
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match message {
            // Belt and braces on top of WS_EX_TRANSPARENT / WS_EX_NOACTIVATE.
            WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_CLOSE => {
                crate::shutdown_service::report_external_close();
                return LRESULT(0);
            }
            WM_APP_SHUTDOWN => {
                // SAFETY: `hwnd` is the overlay window owned by this thread.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                // SAFETY: ends the message loop on this thread.
                unsafe {
                    PostQuitMessage(0);
                }
                return LRESULT(0);
            }
            _ => {}
        }
        // SAFETY: default handling for all other messages.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }));
    match outcome {
        Ok(result) => result,
        Err(_) => {
            tracing::error!("overlay: window procedure panicked");
            LRESULT(0)
        }
    }
}

/// Downscale an uploaded frame that exceeds the device's maximum texture side.
fn fit_texture_side(rgba: image::RgbaImage, max_side: u32) -> image::RgbaImage {
    let longest = rgba.width().max(rgba.height());
    if longest <= max_side {
        return rgba;
    }
    let factor = max_side as f32 / longest as f32;
    let width = ((rgba.width() as f32 * factor).round() as u32).clamp(1, max_side);
    let height = ((rgba.height() as f32 * factor).round() as u32).clamp(1, max_side);
    image::imageops::resize(&rgba, width, height, image::imageops::FilterType::Triangle)
}

/// Watches the nearest existing ancestor of a failed image path for file
/// name/size/write changes, so a renamed-back or re-created image is noticed
/// immediately without polling. One handle per failing request; closed as soon
/// as the overlay succeeds or hides.
struct DirWatcher {
    handle: HANDLE,
    dir: PathBuf,
}

/// Nearest existing ancestor directory of `path`. Watching it without
/// recursion still reports creation/rename of the missing child directory;
/// the next re-arm then moves the watch one level deeper, so a missing path
/// never creates a recursive watcher over a broad system directory.
fn watch_root(path: &Path) -> Option<PathBuf> {
    let mut dir = path.parent().map(Path::to_path_buf)?;
    if dir.as_os_str().is_empty() {
        dir = PathBuf::from(".");
    }
    loop {
        if dir.is_dir() {
            return Some(dir);
        }
        dir = dir.parent()?.to_path_buf();
    }
}

impl DirWatcher {
    fn arm(path: &Path) -> Option<Self> {
        let dir = watch_root(path)?;
        let wide = wide_null(&dir.to_string_lossy());
        // SAFETY: `wide` is a NUL-terminated path that lives for the call; no
        // security attributes are needed.
        let handle = unsafe {
            FindFirstChangeNotificationW(
                PCWSTR::from_raw(wide.as_ptr()),
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_CREATION,
            )
        }
        .ok()?;
        if handle == INVALID_HANDLE_VALUE || handle.0.is_null() {
            return None;
        }
        Some(Self { handle, dir })
    }

    fn watches(&self, path: &Path) -> bool {
        watch_root(path).is_some_and(|dir| dir == self.dir)
    }

    /// Re-arm after the notification fired. Returns false when the handle is
    /// no longer usable.
    fn rearm(&mut self) -> bool {
        // SAFETY: handle came from FindFirstChangeNotificationW and is closed
        // exactly once in `Drop`.
        unsafe { FindNextChangeNotification(self.handle).is_ok() }
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        // SAFETY: closes the change-notification handle created in `arm`.
        unsafe {
            let _ = FindCloseChangeNotification(self.handle);
        }
    }
}

fn overlay_thread(mailbox: Arc<Mailbox>, ready_tx: Sender<Option<isize>>, ack_rx: Receiver<()>) {
    let Some(hwnd) = create_overlay_window() else {
        let _ = ready_tx.send(None);
        return;
    };
    let mut gpu = match GpuOverlay::new(hwnd) {
        Ok(gpu) => gpu,
        Err(error) => {
            tracing::error!("overlay: GPU initialization failed: {error}");
            // SAFETY: the window was created on this thread and has no GPU
            // resources attached yet.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            let _ = ready_tx.send(None);
            return;
        }
    };
    // Wait for the owner to confirm it accepted the handle; if the receiver
    // dropped/timed out (before or after send), clean up instead of running
    // without an owner.
    if ready_tx.send(Some(hwnd.0 as isize)).is_err() || ack_rx.recv().is_err() {
        drop(gpu);
        // SAFETY: window was created on this thread; clean up instead of
        // entering the message loop.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    }

    let mut applied_version = 0u64;
    let mut last_request: Option<OverlayRequest> = None;
    let mut watcher: Option<DirWatcher> = None;
    let mut retry_without_watcher = false;
    let mut quitting = false;

    while !quitting {
        // Sleep until a window message arrives or the watched directory
        // changes. With no watcher armed this is a plain message wait, so idle
        // CPU usage is zero and there is no periodic polling; if even arming a
        // watcher failed (for example a missing drive), retry once per second.
        let handles: Vec<HANDLE> = watcher.iter().map(|w| w.handle).collect();
        let timeout = if retry_without_watcher {
            1_000
        } else {
            INFINITE
        };
        // SAFETY: handles stay valid while `watcher` is alive; the call only
        // waits and does not access memory after returning.
        let wait = unsafe {
            MsgWaitForMultipleObjects(
                (!handles.is_empty()).then_some(handles.as_slice()),
                false,
                timeout,
                QS_ALLINPUT,
            )
        };
        if wait == WAIT_FAILED {
            tracing::error!("overlay: MsgWaitForMultipleObjects failed");
            break;
        }
        let directory_changed = !handles.is_empty() && wait == WAIT_OBJECT_0;
        let retry_due = retry_without_watcher && wait == WAIT_TIMEOUT;

        let mut message = MSG::default();
        loop {
            // SAFETY: `message` is a valid local filled by PeekMessageW on the
            // thread that owns the overlay window.
            let has_message = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) };
            if !has_message.as_bool() {
                break;
            }
            if message.message == WM_QUIT {
                quitting = true;
                break;
            }
            if message.message == WM_TIMER && message.wParam.0 == TIMER_GIF_ID {
                gpu.tick_animation();
                continue;
            }
            // SAFETY: `message` was filled by PeekMessageW for this thread.
            unsafe {
                let _ = TranslateMessage(&message);
            }
            // SAFETY: `message` belongs to this thread's queue and is dispatched
            // to the overlay window procedure.
            unsafe {
                DispatchMessageW(&message);
            }
            if message.message != WM_APP_REQUEST {
                continue;
            }
            mailbox.wake_pending.store(false, Ordering::Release);
            let (version, request) = {
                let Ok(state) = mailbox.latest.lock() else {
                    quitting = true;
                    break;
                };
                (state.version, state.request.clone())
            };
            if version == applied_version {
                continue;
            }
            applied_version = version;
            let Some(request) = request else {
                continue;
            };
            last_request = Some(request.clone());
            retry_without_watcher = apply_and_manage_watcher(&mut gpu, &request, &mut watcher);
        }
        if quitting {
            break;
        }

        if directory_changed {
            let rearmed = watcher.as_mut().is_some_and(DirWatcher::rearm);
            if !rearmed {
                // The watched directory may have disappeared or become
                // inaccessible; drop the watcher and let apply_and_manage_watcher
                // re-arm on the nearest existing ancestor for the same request.
                tracing::warn!("overlay: directory watcher could not re-arm; retrying");
                watcher = None;
            }
            if let Some(request) = last_request.clone() {
                retry_without_watcher = apply_and_manage_watcher(&mut gpu, &request, &mut watcher);
            }
        } else if retry_due && let Some(request) = last_request.clone() {
            retry_without_watcher = apply_and_manage_watcher(&mut gpu, &request, &mut watcher);
        }
    }

    drop(gpu);
}

/// Applies `request` and arms or releases the directory watcher: on failure
/// the nearest existing ancestor directory is watched for changes, on success
/// (or when nothing is shown) the watcher is dropped. Returns `true` when the
/// failed request has no watcher at all and must be retried on a timer.
fn apply_and_manage_watcher(
    gpu: &mut GpuOverlay,
    request: &OverlayRequest,
    watcher: &mut Option<DirWatcher>,
) -> bool {
    let failed = gpu.apply(request);
    if failed {
        let path = request.image.as_deref();
        let already_watching = match (watcher.as_ref(), path) {
            (Some(current), Some(path)) => current.watches(path),
            _ => false,
        };
        if !already_watching {
            *watcher = path.and_then(DirWatcher::arm);
            if watcher.is_none() {
                tracing::warn!("overlay: could not watch the image directory for changes");
                return true;
            }
            // Close the tiny gap between the failed decode and arming the
            // watch: if the file already appeared, show it now instead of
            // waiting for the next directory event.
            if !gpu.apply(request) {
                *watcher = None;
            }
        }
        false
    } else {
        *watcher = None;
        false
    }
}
