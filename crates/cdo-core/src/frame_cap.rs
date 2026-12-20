//! Frame pacing helper that limits the UI loop to the monitor refresh rate.

use std::time::{Duration, Instant};

/// Caps the UI frame rate at the refresh rate of the monitor the window is on.
///
/// The refresh rate comes from `egui`'s viewport info, which egui-winit already
/// refreshes from the current monitor on every pass. No timer or extra Win32
/// polling is needed: after the window moves, the next pass picks up the new
/// monitor and applies its cap before rendering.
pub struct FrameCap {
    max_hz: Option<u32>,
    hz: u32,
    interval: Duration,
    last: Instant,
}

impl FrameCap {
    /// Create a cap with an optional maximum refresh rate override.
    pub fn new(max_hz: Option<u32>) -> Self {
        let mut cap = Self {
            max_hz,
            hz: 60,
            interval: Duration::from_secs_f64(1.0 / 60.0),
            last: Instant::now(),
        };
        // Let the first frame through immediately.
        cap.last = Instant::now() - cap.interval;
        cap
    }

    /// Update the monitor refresh rate. `None` keeps the previous value.
    pub fn set_refresh(&mut self, refresh_hz: Option<f32>) {
        let Some(raw_hz) = refresh_hz.filter(|hz| *hz >= 24.0) else {
            return;
        };

        let hz = raw_hz.round() as u32;
        let hz = self.max_hz.map_or(hz, |max| hz.min(max)).clamp(24, 1000);
        if hz != self.hz {
            self.hz = hz;
            self.interval = Duration::from_secs_f64(1.0 / hz as f64);
        }
    }

    /// Call once before each UI pass.
    pub fn wait(&mut self) {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last);
        if elapsed < self.interval {
            std::thread::sleep(self.interval - elapsed);
        }
        self.last = Instant::now();
    }

    #[allow(dead_code)] // Used by debug logging and tests, not every release bin.
    /// Current effective refresh-rate cap in hertz.
    pub fn hz(&self) -> u32 {
        self.hz
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_at_requested_rate() {
        let mut cap = FrameCap::new(None);
        cap.set_refresh(Some(60.0));

        let start = Instant::now();
        for _ in 0..5 {
            cap.wait();
        }
        let elapsed = start.elapsed();

        // The first pass is immediate, the next four are ~16.7 ms each.
        assert!(elapsed >= Duration::from_millis(50), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(200), "{elapsed:?}");
        assert_eq!(cap.hz(), 60);
    }

    #[test]
    fn max_hz_overrides_monitor() {
        let mut cap = FrameCap::new(Some(60));
        cap.set_refresh(Some(320.0));
        assert_eq!(cap.hz(), 60);
    }
}
