//! Message bubble renderers split cleanly by message category.

mod bank_card;
mod body;
mod call;
mod code_voucher;
mod file;
mod greeting_ecard;
mod link_preview;
mod media;
mod media_album;
pub mod meta;
#[cfg(test)]
mod meta_tests;
mod phone_popover;
mod poll;
mod quote;
mod recalled;
mod rich_block;
mod rich_card;
mod row_parts;
mod row_view;
mod rtf;
mod special;
mod special_system;
mod sticker;
mod text;
mod text_select;
mod voice;

pub use media_album::save_album_or_msg_media;
pub use meta::{is_groupable_photo_msg, poll_of, quote_of, sticker_url_hint};
pub use phone_popover::{close_phone_popover, render_phone_popover};
pub use row_view::render_message_row;
pub(crate) use text_select::{clear_selected_text_snapshot, current_selected_text_snapshot};
