//! Single-instance guard and second-launch notification traits.

/// Notification sent by a second launched instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstanceEvent {
    /// Show/focus the settings window of the primary instance.
    ShowSettings,
}

/// Keeps the single-instance mutex alive while the primary instance runs.
pub trait InstanceGuard {}

/// Receives notifications from later launches while the primary instance runs.
pub trait InstanceListener {
    /// Install the wake callback invoked when an event is queued.
    fn set_wake(&self, wake: crate::Wake);
    /// Drain queued instance events without blocking.
    fn drain(&self) -> Vec<InstanceEvent>;
}

/// Result of trying to become the primary application instance.
pub enum InstanceStart {
    /// Another instance is already running and was notified.
    Existing,
    /// This process is the primary instance and owns the mutex guard.
    Primary {
        /// Keeps the mutex alive until the process exits.
        guard: Box<dyn InstanceGuard>,
        /// Listener window that receives later launch notifications.
        listener: Option<Box<dyn InstanceListener>>,
    },
}
