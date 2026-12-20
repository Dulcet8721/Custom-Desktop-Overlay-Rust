//! System tray service trait and events.

/// User actions coming from the tray icon/menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// Double-click on the icon or "Settings" in the context menu.
    ToggleSettings,
    /// "Hide overlay" menu item.
    ToggleOverlay,
    /// "Next profile" menu item.
    NextProfile,
    /// "Quit" menu item.
    Quit,
}

/// Handle to the tray icon thread.
pub trait TrayService {
    /// Drain queued tray events without blocking.
    fn drain(&self) -> Vec<TrayEvent>;
    /// Keep the "Hide overlay" check mark in sync with the UI checkbox.
    fn set_hide_overlay(&self, hidden: bool);
    /// Follow the UI theme in the native menu.
    fn set_dark_theme(&self, dark: bool);
}
