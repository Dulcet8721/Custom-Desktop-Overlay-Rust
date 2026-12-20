//! Safe platform boundary: traits, DTOs, a stub and a fake implementation.
//!
//! Every OS-specific crate (for example `cdo-platform-windows`) implements
//! these traits behind a safe public API. The UI, domain and orchestration
//! crates only depend on this crate and never touch OS types or `unsafe`.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod fake;
mod hotkey;
mod instance;
mod monitor;
mod overlay;
mod platform;
mod process;
mod stub;
mod tray;

pub use fake::FakePlatform;
pub use hotkey::{HotkeyBinding, HotkeyEvent, HotkeyService, RegistrationError};
pub use instance::{InstanceEvent, InstanceGuard, InstanceListener, InstanceStart};
pub use monitor::{MonitorInfo, MonitorWatcher, remap_index};
pub use overlay::{OverlayRequest, OverlayService};
pub use platform::{NativeWindowHandle, Platform, PlatformHandle, Wake};
pub use process::{IconRgba, ProcessChoice, ProcessEvent, ProcessWatcher, WindowWatcher};
pub use stub::StubPlatform;
pub use tray::{TrayEvent, TrayService};
