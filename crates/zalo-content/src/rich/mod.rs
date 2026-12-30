//! Rich message model (Zalo OA / ZInstant) — clean-room, model-driven decoding.
//!
//! Pure decoding and HTML/CSS/FlatBuffers parsing with zero disk or network I/O.

mod css;
mod flatbuf;
mod html_dom;
mod model;
mod oa_greeting;
mod parser;
mod zinstant;
mod zns_sections;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_oa;
#[cfg(test)]
mod tests_zinstant;

pub use zalo_domain::model::message::{
    RichBlock, RichCard, RichGreeting, RichInline, RichLink, RichMessage, RichOaInfo, RichSource,
    RichSpan,
};

pub use flatbuf::{decode_zinstant_bytes, is_corrupt_binary_body, zinstant_candidate_urls};
pub use model::{
    RichArg, fill_spans, is_static_asset_url, is_trusted_zinstant_host, sanitize_tel_url,
    sanitize_url, sanitize_zinstant_url, text_looks_birthday, text_looks_new_friend,
};
pub use parser::rich_from_content;
pub use zinstant::{
    MAX_THEME_JSON_BYTES, ZinstantHtml, banner_for_theme, fallback_image, is_interactive_oa_query,
    merge_zinstant, parse_zinstant_html, parse_zinstant_payload,
};
