//! Chat workspace feature slice: message list, header, search, pinned bar, reactions, and bubbles.

pub mod bubbles;
pub mod header;
pub mod pane;
mod pane_extras;
pub mod pinned_bar;
pub mod reaction;
pub mod rows;
pub mod rows_pairing;
pub mod search_bar;
mod search_bar_filters;
pub mod wallpaper;

pub use pane::ChatPaneView;
