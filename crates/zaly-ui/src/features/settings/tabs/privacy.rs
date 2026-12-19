//! Privacy Settings tab (screen lock & auto-lock, activity shields, and anti-peek masks).

use gpui::prelude::*;
use gpui::{AnyElement, Context, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch};
use zaly_state::actions;

use crate::design::icons::IconKind;
use crate::design::theme::Palette;

use super::super::apply_shell_patch;
use super::super::modal::SettingsModalView;
use super::privacy_anti_recall::render_anti_recall_settings_card;
use super::{GroupedToggleRowProps, grouped_toggle_row, section_title};

/// Disabling (`0`) or lengthening the auto-lock timeout while a screen-lock PIN is configured
/// requires verifying the current PIN first.
pub(in crate::features::settings) fn requires_pin_for_auto_lock_change(
    lock_configured: bool,
    current_mins: u16,
    next_mins: u16,
) -> bool {
    if !lock_configured || current_mins == next_mins {
        return false;
    }
    next_mins == 0 || (current_mins > 0 && next_mins > current_mins)
}

impl SettingsModalView {
    pub(in crate::features::settings) fn render_privacy_tab(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        _hidden_pin_count: usize,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let screen_lock_group = self.render_screen_lock_card(lang, cfg, pal, cx);
        let ap_active = cfg.is_anti_peek_active();
        let shortcut_hint = if cfg!(target_os = "macos") {
            "⌘⇧H"
        } else {
            "Ctrl+Shift+H"
        };
        let quick_title = if lang.is_en() {
            format!("Anti-peek mode ({shortcut_hint})")
        } else {
            format!("Chống nhìn trộm ({shortcut_hint})")
        };

        let activity_group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-hide-typing",
                    kind: IconKind::Chat,
                    title: t(lang, "Ẩn đang nhập", "Hide typing indicator").into(),
                    desc: t(
                        lang,
                        "Không gửi trạng thái đang soạn tin",
                        "Do not send typing status",
                    )
                    .into(),
                    checked: cfg.hide_typing,
                    disabled: false,
                    with_top_divider: false,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            hide_typing: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-hide-delivered",
                    kind: IconKind::Check,
                    title: t(lang, "Ẩn đã nhận", "Hide delivered status").into(),
                    desc: t(
                        lang,
                        "Chặn gửi xác nhận đã nhận tin",
                        "Block automatic delivery receipts",
                    )
                    .into(),
                    checked: cfg.hide_delivered,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            hide_delivered: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-hide-seen",
                    kind: IconKind::EyeOff,
                    title: t(lang, "Ẩn đã xem", "Hide read receipts").into(),
                    desc: t(
                        lang,
                        "Đọc tin nhắn không gửi trạng thái đã xem",
                        "Read messages without sending Seen",
                    )
                    .into(),
                    checked: cfg.hide_seen,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            hide_seen: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ));

        let antipeek_group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-anti-peek-all",
                    kind: IconKind::Shield,
                    title: quick_title.into(),
                    desc: t(
                        lang,
                        "Di chuột vào mục bị che để xem tạm",
                        "Hover any masked item to reveal",
                    )
                    .into(),
                    checked: ap_active,
                    disabled: false,
                    with_top_divider: false,
                    pal,
                },
                move |_, _, cx| {
                    actions::privacy::toggle_anti_peek_mode(cx);
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-prv-preview",
                    kind: IconKind::Chat,
                    title: t(lang, "Ẩn xem trước tin nhắn", "Mask message previews").into(),
                    desc: "".into(),
                    checked: cfg.privacy_hide_preview,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, _, cx| {
                    actions::privacy::set_anti_peek_patch(
                        ShellSettingsPatch {
                            privacy_hide_preview: Some(v),
                            ..Default::default()
                        },
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-prv-chat",
                    kind: IconKind::Lock,
                    title: t(lang, "Ẩn khung trò chuyện", "Mask chat content").into(),
                    desc: "".into(),
                    checked: cfg.privacy_hide_chat_content,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, _, cx| {
                    actions::privacy::set_anti_peek_patch(
                        ShellSettingsPatch {
                            privacy_hide_chat_content: Some(v),
                            ..Default::default()
                        },
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-prv-avatars",
                    kind: IconKind::Users,
                    title: t(lang, "Ẩn ảnh đại diện", "Mask avatars").into(),
                    desc: "".into(),
                    checked: cfg.privacy_hide_avatars,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, _, cx| {
                    actions::privacy::set_anti_peek_patch(
                        ShellSettingsPatch {
                            privacy_hide_avatars: Some(v),
                            ..Default::default()
                        },
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-prv-names",
                    kind: IconKind::EyeOff,
                    title: t(lang, "Ẩn tên hiển thị", "Mask display names").into(),
                    desc: "".into(),
                    checked: cfg.privacy_hide_names,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, _, cx| {
                    actions::privacy::set_anti_peek_patch(
                        ShellSettingsPatch {
                            privacy_hide_names: Some(v),
                            ..Default::default()
                        },
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-prv-info",
                    kind: IconKind::Folder,
                    title: t(lang, "Ẩn bảng thông tin", "Mask info panel").into(),
                    desc: "".into(),
                    checked: cfg.privacy_hide_info_panel,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, _, cx| {
                    actions::privacy::set_anti_peek_patch(
                        ShellSettingsPatch {
                            privacy_hide_info_panel: Some(v),
                            ..Default::default()
                        },
                        cx,
                    );
                },
            ));

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Chống thu hồi tin nhắn", "Anti-Recall"),
                pal,
            ))
            .child(render_anti_recall_settings_card(lang, cfg, pal))
            .child(
                div()
                    .mt(px(4.0))
                    .child(section_title(t(lang, "Khoá ứng dụng", "App lock"), pal)),
            )
            .child(screen_lock_group)
            .child(div().mt(px(4.0)).child(section_title(
                t(lang, "Trạng thái hoạt động", "Activity status"),
                pal,
            )))
            .child(activity_group)
            .child(
                div()
                    .mt(px(4.0))
                    .child(section_title(t(lang, "Chống nhìn trộm", "Anti-peek"), pal)),
            )
            .child(antipeek_group)
            .child(
                div()
                    .pt(px(2.0))
                    .text_size(pal.fs(11.0))
                    .text_color(pal.faint)
                    .text_center()
                    .child(t(
                        lang,
                        "Chỉ áp dụng trên thiết bị này.",
                        "Applies locally on this device.",
                    )),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::requires_pin_for_auto_lock_change;

    #[test]
    fn auto_lock_pin_policy_blocks_unverified_disabling_or_lengthening() {
        assert!(!requires_pin_for_auto_lock_change(false, 5, 0));
        assert!(!requires_pin_for_auto_lock_change(false, 5, 60));

        // Disabling (0) or lengthening when lock is configured requires current PIN.
        assert!(requires_pin_for_auto_lock_change(true, 5, 0));
        assert!(requires_pin_for_auto_lock_change(true, 1, 0));
        assert!(requires_pin_for_auto_lock_change(true, 5, 15));
        assert!(requires_pin_for_auto_lock_change(true, 15, 60));

        // Enabling from Off (0 -> >0) or strictly shortening (15 -> 5) is allowed without PIN.
        assert!(!requires_pin_for_auto_lock_change(true, 0, 5));
        assert!(!requires_pin_for_auto_lock_change(true, 15, 5));
        assert!(!requires_pin_for_auto_lock_change(true, 5, 5));
    }
}
