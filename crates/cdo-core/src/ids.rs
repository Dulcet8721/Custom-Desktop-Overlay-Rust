//! Stable domain identifiers.
//!
//! Persistent state, process-switch rules and hotkeys reference profiles by
//! [`ProfileId`] and monitors by [`MonitorId`]; list indices stay a transient
//! UI detail.

use std::fmt;

use serde::Deserialize;

/// Stable profile identifier (`settings.toml` `id` / `profile_id` / `active`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(transparent)]
pub struct ProfileId(u64);

impl ProfileId {
    /// Largest identifier representable as a non-negative TOML integer.
    pub const MAX_VALUE: u64 = i64::MAX as u64;

    /// Wrap a raw identifier value, saturating at [`Self::MAX_VALUE`].
    pub const fn new(value: u64) -> Self {
        Self(if value > Self::MAX_VALUE {
            Self::MAX_VALUE
        } else {
            value
        })
    }

    /// Raw numeric value used in TOML and process-switch rules.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Next identifier candidate for newly created profiles.
    pub const fn next(self) -> Self {
        Self::new(self.0.saturating_add(1))
    }
}

impl Default for ProfileId {
    /// Placeholder for missing serde fields; real profiles are 1-based, so
    /// `0` never matches an existing profile.
    fn default() -> Self {
        Self(0)
    }
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<u64> for ProfileId {
    fn from(value: u64) -> Self {
        Self::new(value)
    }
}

/// Stable monitor identifier (short GDI name stored in `settings.toml`, e.g.
/// `DISPLAY1`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(transparent)]
pub struct MonitorId(String);

impl MonitorId {
    /// Create a monitor identifier from its short config form.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Short textual identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for MonitorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<String> for MonitorId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for MonitorId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_display_and_order_like_their_values() {
        assert_eq!(ProfileId::new(7).to_string(), "7");
        assert_eq!(ProfileId::new(7).next(), ProfileId::new(8));
        assert!(ProfileId::new(2) < ProfileId::new(10));
        assert_eq!(MonitorId::from("DISPLAY1").as_str(), "DISPLAY1");
        assert_eq!(ProfileId::new(u64::MAX).get(), ProfileId::MAX_VALUE);
        assert_eq!(
            ProfileId::new(ProfileId::MAX_VALUE).next().get(),
            ProfileId::MAX_VALUE
        );
    }
}
