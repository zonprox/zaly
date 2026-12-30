//! Pure Layer-0 domain crate for Zaly.
//!
//! Contains zero I/O implementations and zero internal workspace dependencies:
//! - Canonical application paths (`paths`)
//! - Centralized environment configuration (`config`)
//! - Typed domain errors (`error`), IDs (`ids`), and i18n (`i18n`)
//! - Domain DTOs and models (`model`)
//! - Typed domain events (`events`)
//! - Hexagonal port traits (`ports`)

#![deny(unsafe_code)]

pub mod config;
pub mod error;
pub mod events;
pub mod i18n;
pub mod ids;
pub mod model;
pub mod paths;
pub mod ports;
