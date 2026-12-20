//! Monitor descriptions and the monitor-change watcher trait.

use cdo_core::ids::MonitorId;

/// One detected display, in the platform's stable short-id form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    /// Stable short device id, for example `DISPLAY1`.
    pub id: MonitorId,
    /// Human-readable monitor name (often the EDID name).
    pub name: String,
    /// Width in physical pixels.
    pub width: i32,
    /// Height in physical pixels.
    pub height: i32,
    /// Current refresh rate in Hz (0 when unknown).
    pub refresh_hz: u32,
    /// Effective DPI (96 = 100% scaling).
    pub dpi: u32,
    /// Left edge in virtual-screen physical pixels.
    pub x: i32,
    /// Top edge in virtual-screen physical pixels.
    pub y: i32,
    /// Whether this is the primary display.
    pub primary: bool,
}

impl MonitorInfo {
    /// Compact label shown in the monitor list: `name (WxH · Hz Hz)`.
    pub fn label(&self) -> String {
        let refresh = if self.refresh_hz > 1 {
            format!(" · {} Hz", self.refresh_hz)
        } else {
            String::new()
        };
        format!("{} ({}×{}{})", self.name, self.width, self.height, refresh)
    }
}

/// Event-driven monitor-list change notifier.
pub trait MonitorWatcher {
    /// Return true once after the display configuration changed.
    fn changed(&self) -> bool;
}

/// Map an old monitor index to the equivalent index in the new monitor list,
/// preferring the same stable id and falling back to the clamped position.
pub fn remap_index(old: &[MonitorInfo], new: &[MonitorInfo], index: usize) -> usize {
    if new.is_empty() {
        return 0;
    }
    old.get(index)
        .and_then(|monitor| new.iter().position(|candidate| candidate.id == monitor.id))
        .unwrap_or_else(|| index.min(new.len() - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(id: &str) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId::new(id),
            name: id.to_owned(),
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            dpi: 96,
            x: 0,
            y: 0,
            primary: false,
        }
    }

    #[test]
    fn remap_prefers_stable_id_then_clamps() {
        let old = vec![monitor("A"), monitor("B")];
        let new = vec![monitor("B"), monitor("A")];
        assert_eq!(remap_index(&old, &new, 0), 1);
        assert_eq!(remap_index(&old, &new, 1), 0);
        let removed = vec![monitor("A")];
        assert_eq!(remap_index(&old, &removed, 1), 0);
        assert_eq!(remap_index(&[], &new, 5), 1);
    }
}
