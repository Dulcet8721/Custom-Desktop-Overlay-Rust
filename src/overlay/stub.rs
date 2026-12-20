//! No-op overlay backend for platforms without an implementation yet.
//! Keeping the same `start`/`update` surface lets the rest of the app build
//! and run unchanged on Linux/macOS.

use super::OverlayRequest;

pub(super) struct Backend;

impl Backend {
    pub(super) fn start() -> Option<Self> {
        None
    }

    pub(super) fn update(&self, _request: OverlayRequest) {}
}
