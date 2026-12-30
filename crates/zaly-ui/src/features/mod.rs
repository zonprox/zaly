//! Vertical feature-sliced UI views for Zaly.

pub mod auth;
pub mod call;
pub mod chat;
pub mod composer;
pub mod contacts;
pub mod info;
pub mod overlays;
pub mod picker;
pub mod screenshot;
pub mod settings;
pub mod shell;
pub mod sidebar;

pub use zalo_content::text::extract_zalo_group_invite_link;

/// Open a Zalo group invite link (`zalo.me/g/...`) via the in-app preview modal,
/// falling back to the OS external browser for all other URLs.
pub fn open_url_or_group_invite(url: &str, cx: &mut gpui::App) {
    if let Some(invite) = extract_zalo_group_invite_link(url) {
        zaly_state::actions::group::open_group_invite_link(invite, cx);
    } else {
        zaly_state::runtime::open_external(url);
    }
}
