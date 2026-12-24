//! Single source of truth for static and embedded assets shared across the Zaly workspace.
//!
//! Centralizes branding icons, vector SVG icons, notification/ringtone audio packs,
//! emoji sprite sheets, and RTC binary fixtures so binaries embed each asset exactly once
//! rather than duplicating `include_bytes!` paths across crates.

#![deny(unsafe_code)]

pub mod backgrounds;
pub mod branding;
pub mod changelog;
pub mod emoji;
pub mod fonts;
pub mod icons;
pub mod rtc;
pub mod sounds;
