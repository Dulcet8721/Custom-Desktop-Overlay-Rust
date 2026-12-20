//! Thin composition-root binary: selects the OS platform implementation and
//! hands it to the portable application orchestration.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use std::sync::Arc;

use cdo_platform::PlatformHandle;

fn platform() -> PlatformHandle {
    #[cfg(windows)]
    {
        Arc::new(cdo_platform_windows::WindowsPlatform::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(cdo_platform::StubPlatform::new())
    }
}

fn main() {
    if let Err(error) = cdo_app::run(platform()) {
        eprintln!("fatal: renderer failed: {error}");
        std::process::exit(1);
    }
}
