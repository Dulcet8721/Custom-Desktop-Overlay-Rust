//! OS session-end and termination request traits.

/// A termination notice raised by the operating system or another process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownEvent {
    /// The OS has confirmed that the session is ending (shutdown, restart,
    /// logoff or forced session termination) and the app should close.
    SessionEnding,
    /// Another process sent an external `WM_CLOSE` (for example Task Manager
    /// "End task" or `taskkill` without `/F`) and the app should close.
    ExternalClose,
}

/// Handle to the OS shutdown and external-close listener.
pub trait ShutdownService {
    /// Drain queued shutdown events without blocking.
    fn drain(&self) -> Vec<ShutdownEvent>;

    /// Return true once when the most recent window close request did not
    /// come from the user closing the window (for example Task Manager
    /// "End task", `taskkill` without `/F`, or an OS-issued `WM_CLOSE`).
    fn take_external_close(&self) -> bool {
        false
    }
}
