//! Data Settings tab: prominent phone-to-desktop message sync entry (usable anytime after login)
//! plus local storage & cache overview.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::ShellSettings;
use zaly_state::{ActiveModal, AppEvent, AppRegistry};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::super::modal::SettingsModalView;
use super::section_title;

impl SettingsModalView {
    pub(in crate::features::settings) fn render_data_tab(
        &self,
        lang: Lang,
        _cfg: &ShellSettings,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let eff_dir = AppRegistry::get(cx)
            .effective_download_dir()
            .to_string_lossy()
            .to_string();

        let sync_card = div()
            .w_full()
            .p(px(16.0))
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.accent_border())
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .size(px(40.0))
                            .rounded(px(Radius::MD))
                            .bg(pal.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon(IconKind::Sync, 20.0, pal.accent_fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(pal.fs(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Đồng bộ tin nhắn từ điện thoại",
                                        "Sync messages from phone",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.muted)
                                    .child(t(
                                        lang,
                                        "Kéo lại lịch sử trò chuyện mới nhất từ điện thoại bất cứ lúc nào sau khi đăng nhập.",
                                        "Pull historical messages from your phone anytime after initial login.",
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        div()
                            .id("data-open-sync")
                            .px(px(14.0))
                            .py(px(8.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.accent)
                            .text_size(pal.fs(TypeScale::BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_ink)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent2))
                            .on_click(|_, _, cx| {
                                cx.stop_propagation();
                                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                    o.open_modal(ActiveModal::Sync);
                                    cx.emit(AppEvent::FocusMainWindow);
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Sync, 14.0, pal.accent_ink))
                            .child(t(lang, "Đồng bộ ngay", "Sync now")),
                    ),
            );

        let storage_card = div()
            .w_full()
            .p(px(16.0))
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .size(px(40.0))
                            .rounded(px(Radius::MD))
                            .bg(pal.surface2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon(IconKind::PieChart, 20.0, pal.accent_fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(pal.fs(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Dung lượng & bộ nhớ đệm cục bộ",
                                        "Local storage & media cache",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(eff_dir),
                            ),
                    ),
            )
            .child(
                div().flex().items_center().justify_end().child(
                    div()
                        .id("data-open-storage")
                        .px(px(12.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border_strong)
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(|_, _, cx| {
                            cx.stop_propagation();
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::Storage);
                                cx.emit(AppEvent::FocusMainWindow);
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::PieChart, 13.5, pal.accent_fg))
                        .child(t(lang, "Quản lý dung lượng", "Manage storage")),
                ),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Đồng bộ lịch sử", "Message History Sync"),
                pal,
            ))
            .child(sync_card)
            .child(div().mt(px(4.0)).child(section_title(
                t(lang, "Dữ liệu cục bộ", "Local Data & Storage"),
                pal,
            )))
            .child(storage_card)
            .into_any_element()
    }
}
