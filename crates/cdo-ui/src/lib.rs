//! egui views, preview cache and the settings application shell.
//!
//! This crate is portable: it only talks to the OS through the safe traits
//! in `cdo-platform`, never uses `unsafe`, and contains no Win32/COM code.
#![forbid(unsafe_code)]

pub mod preview_cache;
mod ui;

pub use ui::OverlayApp;
