//! Global hotkey service trait and event DTOs.

/// One registered global shortcut slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeyBinding {
    /// Action id passed back in [`HotkeyEvent::Pressed`].
    pub id: i32,
    /// Canonical shortcut string, empty when unassigned.
    pub key: String,
    /// Whether the binding should be registered with the OS.
    pub enabled: bool,
    /// Stable profile id for per-profile shortcuts, resolved at press time.
    pub profile_id: Option<u64>,
}

/// OS registration failure for one binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistrationError {
    /// Action id that failed to register.
    pub id: i32,
    /// Canonical shortcut string.
    pub key: String,
    /// Human-readable reason from the OS.
    pub message: String,
}

/// Events coming from the global hotkey listener thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// A registered shortcut was pressed.
    Pressed {
        /// Action id that was registered.
        id: i32,
        /// Stable profile id when the binding belongs to a profile.
        profile_id: Option<u64>,
    },
    /// Result of the latest binding update; an empty list means every
    /// enabled shortcut is registered.
    Report(Vec<RegistrationError>),
    /// The active window's taskbar button was clicked.
    TaskbarClick,
}

/// Handle to the global hotkey listener thread.
pub trait HotkeyService {
    /// Replace the active binding list. Registration runs on the listener
    /// thread; the result arrives as [`HotkeyEvent::Report`].
    fn set_bindings(&self, bindings: Vec<HotkeyBinding>);
    /// Drain queued events without blocking.
    fn drain(&self) -> Vec<HotkeyEvent>;
}
