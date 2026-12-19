//! Contacts navigation pane inside the sidebar (`Contacts` rail tab).

use gpui::{AnyElement, Context};
use zalo_domain::i18n::Lang;

use crate::design::theme::Palette;

use super::view::SidebarView;

impl SidebarView {
    pub(super) fn render_contacts_sidebar(
        &self,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        crate::features::contacts::sidebar::render_contacts_sidebar(pal, lang, cx)
    }
}
