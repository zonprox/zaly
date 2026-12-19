//! Pure Layer-1 content parsers, formatters, and message decoders for Zaly.
//!
//! Contains zero I/O, zero networking, zero storage/protocol/GPUI dependencies:
//! - Hex and CSS color parsing & sanitization (`color`)
//! - Media kind, dimension, rotation, zoom/pan, and preview helpers (`preview`)
//! - Reaction state aggregation and helpers (`reaction`)
//! - Rich OA / ZInstant message model & HTML/CSS/FlatBuffers decoders (`rich`)
//! - Zalo RTF / ZStyle parser (`rtf`)
//! - Emoticon shortcode converter & wire-format mapper (`shortcode`)
//! - Pure text extractors: quotes, locations, bank cards, URLs, mentions, action text (`text`)

//! - Bounded document parsers (`document`): ZIP guard, DOCX, spreadsheets, text/code, PDF text

#![deny(unsafe_code)]

pub mod color;
pub mod document;
pub mod preview;
pub mod reaction;
pub mod rich;
pub mod rtf;
pub mod shortcode;
pub mod text;
