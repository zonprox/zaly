//! Left sidebar feature slice (conversations, search, contacts nav, notifications, trash/recalled).

mod contacts_nav;
pub mod entries;
pub mod notifications;
pub mod search;
mod search_hits;
pub mod thread_row;
mod threads_header;
pub mod trash;
mod trash_cards;
pub mod view;

pub use entries::{
    SidebarEntry, SidebarFilterOpts, build_sidebar_entries, is_active_conversation,
    is_other_thread, is_stranger_thread, preview_parts,
};
pub use view::SidebarView;
