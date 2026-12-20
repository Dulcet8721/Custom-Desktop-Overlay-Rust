//! Focused-process events, window-picker choices and watcher traits.

/// Events from the foreground-window watcher thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessEvent {
    /// Foreground change resolved to a lowercase executable name.
    Foreground {
        /// Executable file name in lower case.
        exe: String,
    },
}

/// Small RGBA icon extracted from an executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconRgba {
    /// Icon width in pixels.
    pub width: u32,
    /// Icon height in pixels.
    pub height: u32,
    /// RGBA pixels, row-major, top-down.
    pub pixels: Vec<u8>,
}

/// One visible top-level window choice for the process picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessChoice {
    /// Executable file name in lower case, used for binding.
    pub exe: String,
    /// Window title.
    pub title: String,
    /// Executable icon, when available.
    pub icon: Option<IconRgba>,
}

/// Handle to the event-driven foreground-process watcher thread.
pub trait ProcessWatcher {
    /// Drain queued process events without blocking.
    fn drain(&self) -> Vec<ProcessEvent>;
    /// Request one re-check of the current foreground process after a binding
    /// or fallback change (not a polling timer).
    fn refresh(&self);
}

/// Handle to the temporary window watcher used while the picker is open.
pub trait WindowWatcher {
    /// Return true once after a top-level window was created, destroyed, shown
    /// or hidden.
    fn changed(&self) -> bool;
}
