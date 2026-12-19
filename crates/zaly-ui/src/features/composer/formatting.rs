//! Inline rich text decorations (`Aa`), formatting toolbar, lists, and quick symbols.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FontStyle, FontWeight, HighlightStyle,
    MouseButton, SharedString, StrikethroughStyle, UnderlineStyle, WeakEntity, Window, div, px,
};
use gpui_component::input::{RopeExt as _, TextDecoration, TextareaState};
use gpui_component::tooltip::Tooltip;
use zalo_content::rtf::{MAX_LIST_LEVEL, format_ordered_marker, format_unordered_marker};
use zalo_domain::i18n::{Lang, t};
use zaly_state::stores::{parse_html_to_rich_paste, parse_markdown_to_rich_paste};
use zaly_state::{AppRegistry, ComposerFmt, FmtOp, actions, runtime};

use crate::design::theme::{Palette, color_from_rgb, palette_of};

use super::view::ComposerView;

type ClickHandler = Box<dyn Fn(&mut Window, &mut App)>;

const FMT_COLORS: &[(&str, &str, &str, Option<u32>)] = &[
    ("", "Mặc định", "Default", None),
    ("db342e", "Đỏ", "Red", Some(0xdb342e)),
    ("f27806", "Cam", "Orange", Some(0xf27806)),
    ("f7b503", "Vàng", "Yellow", Some(0xf7b503)),
    ("15a85f", "Xanh lá", "Green", Some(0x15a85f)),
];

const QUICK_SYMBOLS: &[&str] = &["•", "➤", "✔", "✘", "★", "⚡", "◆", "→", "⇒", "✦", "⚠", "❖"];

/// Build `TextDecoration` list directly from `ComposerFmt.spans` for inline rendering.
pub(super) fn build_rich_decorations(fmt: &ComposerFmt, pal: Palette) -> Vec<TextDecoration> {
    fmt.spans
        .iter()
        .filter(|sp| sp.start < sp.end && !sp.style.is_empty())
        .map(|sp| {
            let mut hs = HighlightStyle::default();
            if let Some(ref c) = sp.style.color
                && let Ok(v) = u32::from_str_radix(c.trim_start_matches('#'), 16)
            {
                hs.color = Some(color_from_rgb(v));
            }
            if sp.style.bold {
                hs.font_weight = Some(FontWeight::BOLD);
            }
            if sp.style.italic {
                hs.font_style = Some(FontStyle::Italic);
            }
            if sp.style.underline {
                hs.underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: hs.color.or(Some(pal.text)),
                    wavy: false,
                });
            }
            if sp.style.strike {
                hs.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: hs.color.or(Some(pal.text)),
                });
            }
            if sp.style.font_size == Some(18) {
                if hs.font_weight.is_none() {
                    hs.font_weight = Some(FontWeight::SEMIBOLD);
                }
                hs.background_color = Some(pal.accent_alpha(if pal.is_dark { 0.16 } else { 0.11 }));
            } else if sp.style.font_size == Some(13) {
                hs.fade_out = Some(0.22);
            }
            TextDecoration::new(sp.start..sp.end, hs)
        })
        .collect()
}

pub(super) fn sync_editor_decorations(input: &Entity<TextareaState>, cx: &mut App) {
    let reg = AppRegistry::get(cx);
    let fmt = reg.composer.read(cx).composer_fmt.clone();
    let pal = palette_of(reg.settings.read(cx));
    let decs = build_rich_decorations(&fmt, pal);
    input.update(cx, |ed, cx| {
        ed.set_decorations(decs, cx);
    });
}

impl ComposerView {
    pub(super) fn apply_fmt_op(input: &Entity<TextareaState>, op: FmtOp, cx: &mut App) {
        let sel = input.read(cx).selected_range();
        AppRegistry::cloned(cx).composer.update(cx, |c, cx| {
            c.composer_fmt.apply_op_to_range(&c.draft, sel, op);
            cx.notify();
        });
        sync_editor_decorations(input, cx);
        actions::chat_draft::schedule_save_thread_draft(cx);
        actions::chat_draft::sync_composer_default_style_from_composer(cx);
    }

    pub(super) fn toggle_fmt_list(
        input: &Entity<TextareaState>,
        mode: u8,
        window: &mut Window,
        cx: &mut App,
    ) {
        let sel = input.read(cx).selected_range();
        let (new_text, new_sel) = AppRegistry::cloned(cx).composer.update(cx, |c, cx| {
            let cur = c.draft.clone();
            let (updated, nsel) = c.composer_fmt.toggle_line_list_in_text(&cur, sel, mode);
            c.draft = updated.clone();
            cx.notify();
            (updated, nsel)
        });
        input.update(cx, |ed, cx| {
            ed.set_value(new_text, window, cx);
            ed.set_selected_range(new_sel, cx);
            ed.focus(window, cx);
        });
        sync_editor_decorations(input, cx);
        actions::chat_draft::schedule_save_thread_draft(cx);
        actions::chat_draft::sync_composer_default_style_from_composer(cx);
    }

    pub(super) fn indent_fmt_list(
        &mut self,
        delta: i8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let sel = self.draft_input.read(cx).selected_range();
        let res = AppRegistry::cloned(cx).composer.update(cx, |c, cx| {
            let cur = c.draft.clone();
            let start = sel.start.min(sel.end).min(cur.len());
            let end = sel.start.max(sel.end).min(cur.len());
            let l0 = cur[..start].bytes().filter(|&b| b == b'\n').count();
            let l1 = cur[..end].bytes().filter(|&b| b == b'\n').count();
            let has_list = (l0..=l1).any(|l| c.composer_fmt.line_lists.contains_key(&l));
            if !has_list {
                return None;
            }
            let (updated, nsel) = c.composer_fmt.indent_list_in_text(&cur, sel, delta);
            c.draft = updated.clone();
            cx.notify();
            Some((updated, nsel))
        });
        let Some((new_text, new_sel)) = res else {
            return false;
        };
        self.suppress_change = true;
        self.draft_input.update(cx, |ed, cx| {
            ed.set_value(new_text, window, cx);
            ed.set_selected_range(new_sel, cx);
            ed.focus(window, cx);
        });
        self.suppress_change = false;
        sync_editor_decorations(&self.draft_input, cx);
        actions::chat_draft::schedule_save_thread_draft(cx);
        cx.notify();
        true
    }

    pub(super) fn continue_fmt_list_newline(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let sel = self.draft_input.read(cx).selected_range();
        let res = AppRegistry::cloned(cx).composer.update(cx, |c, cx| {
            let cur = c.draft.clone();
            let (updated, next_cursor) = c.composer_fmt.continue_list_on_newline(&cur, sel.end)?;
            c.draft = updated.clone();
            cx.notify();
            Some((updated, next_cursor))
        });
        let Some((new_text, next_cursor)) = res else {
            return false;
        };
        self.suppress_change = true;
        self.draft_input.update(cx, |ed, cx| {
            ed.set_value(new_text, window, cx);
            let safe_off = next_cursor.min(ed.text().len());
            let pos = ed.text().offset_to_position(safe_off);
            ed.set_cursor_position(pos, window, cx);
            ed.focus(window, cx);
        });
        self.suppress_change = false;
        sync_editor_decorations(&self.draft_input, cx);
        actions::chat_draft::schedule_save_thread_draft(cx);
        cx.notify();
        true
    }

    pub(super) fn clear_fmt_selection(input: &Entity<TextareaState>, cx: &mut App) {
        let sel = input.read(cx).selected_range();
        AppRegistry::cloned(cx).composer.update(cx, |c, cx| {
            c.composer_fmt.clear_range_or_all(&c.draft, sel);
            cx.notify();
        });
        sync_editor_decorations(input, cx);
        actions::chat_draft::schedule_save_thread_draft(cx);
        actions::chat_draft::sync_composer_default_style_from_composer(cx);
    }

    pub(super) fn render_fmt_toolbar(
        &self,
        draft: &str,
        fmt: &ComposerFmt,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sel = self.draft_input.read(cx).selected_range();
        let (active_st, active_list) = fmt.active_style_for_range(draft, sel.clone());
        let active_level = fmt.active_list_level_for_range(draft, sel);

        let fmt_btn = |id: &'static str,
                       tooltip: &'static str,
                       active: bool,
                       child_el: AnyElement,
                       on_click: ClickHandler|
         -> AnyElement {
            let bg = if active {
                pal.accent_soft
            } else {
                gpui::transparent_black()
            };
            let fg = if active { pal.accent_fg } else { pal.text2 };
            div()
                .id(id)
                .min_w(px(26.0))
                .h(px(26.0))
                .px(px(6.0))
                .rounded(px(6.0))
                .bg(bg)
                .text_color(fg)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(if active {
                        pal.accent_soft
                    } else {
                        pal.surface3
                    })
                })
                .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
                .child(child_el)
                .into_any_element()
        };

        let sep = || -> AnyElement {
            div()
                .w(px(1.0))
                .h(px(16.0))
                .mx(px(2.0))
                .bg(pal.border_strong)
                .flex_shrink_0()
                .into_any_element()
        };

        let in_b = self.draft_input.clone();
        let in_i = self.draft_input.clone();
        let in_u = self.draft_input.clone();
        let in_s = self.draft_input.clone();
        let in_f13 = self.draft_input.clone();
        let in_f18 = self.draft_input.clone();
        let in_l1 = self.draft_input.clone();
        let in_l2 = self.draft_input.clone();
        let in_clr = self.draft_input.clone();

        let mut colors_row = div().flex().items_center().gap(px(4.0));
        for &(hex_code, vi, en, rgb_opt) in FMT_COLORS {
            let is_on = match (hex_code.is_empty(), active_st.color.as_deref()) {
                (true, None) => true,
                (false, Some(c)) => c == hex_code,
                _ => false,
            };
            let dot_color = match rgb_opt {
                Some(v) => color_from_rgb(v),
                None => pal.text,
            };
            let color_tip = t(lang, vi, en);
            let in_c = self.draft_input.clone();
            let val = if hex_code.is_empty() {
                None
            } else {
                Some(hex_code.to_string())
            };
            colors_row = colors_row.child(
                div()
                    .id(SharedString::from(format!("fmt-c-{hex_code}")))
                    .size(px(20.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_2()
                    .border_color(if is_on {
                        pal.accent
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .tooltip(move |window, cx| Tooltip::new(color_tip).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        Self::apply_fmt_op(&in_c, FmtOp::SetColor(val.clone()), cx);
                    })
                    .child(div().size(px(12.0)).rounded_full().bg(dot_color)),
            );
        }

        let bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(3.0))
            .px(px(10.0))
            .py(px(5.0))
            .bg(pal.panel2)
            .border_b_1()
            .border_color(pal.border)
            .child(fmt_btn(
                "fmt-bold",
                t(
                    lang,
                    "In đậm (vùng bôi đen hoặc chữ sắp gõ)",
                    "Bold (selection or next text)",
                ),
                active_st.bold,
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::BOLD)
                    .child("B")
                    .into_any_element(),
                Box::new(move |_, cx| Self::apply_fmt_op(&in_b, FmtOp::ToggleBold, cx)),
            ))
            .child(fmt_btn(
                "fmt-italic",
                t(
                    lang,
                    "In nghiêng (vùng bôi đen hoặc chữ sắp gõ)",
                    "Italic (selection or next text)",
                ),
                active_st.italic,
                div()
                    .text_size(pal.fs(12.0))
                    .italic()
                    .child("I")
                    .into_any_element(),
                Box::new(move |_, cx| Self::apply_fmt_op(&in_i, FmtOp::ToggleItalic, cx)),
            ))
            .child(fmt_btn(
                "fmt-underline",
                t(
                    lang,
                    "Gạch chân (vùng bôi đen hoặc chữ sắp gõ)",
                    "Underline (selection or next text)",
                ),
                active_st.underline,
                div()
                    .text_size(px(12.0))
                    .underline()
                    .child("U")
                    .into_any_element(),
                Box::new(move |_, cx| Self::apply_fmt_op(&in_u, FmtOp::ToggleUnderline, cx)),
            ))
            .child(fmt_btn(
                "fmt-strike",
                t(
                    lang,
                    "Gạch ngang (vùng bôi đen hoặc chữ sắp gõ)",
                    "Strikethrough (selection or next text)",
                ),
                active_st.strike,
                div()
                    .text_size(px(12.0))
                    .line_through()
                    .child("S")
                    .into_any_element(),
                Box::new(move |_, cx| Self::apply_fmt_op(&in_s, FmtOp::ToggleStrike, cx)),
            ))
            .child(sep())
            .child(fmt_btn(
                "fmt-sz-13",
                t(lang, "Chữ nhỏ", "Small Text"),
                active_st.font_size == Some(13),
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("A-")
                    .into_any_element(),
                Box::new(move |_, cx| Self::apply_fmt_op(&in_f13, FmtOp::ToggleFontSize(13), cx)),
            ))
            .child(fmt_btn(
                "fmt-sz-18",
                t(lang, "Chữ lớn", "Large Text"),
                active_st.font_size == Some(18),
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .child("A+")
                    .into_any_element(),
                Box::new(move |_, cx| Self::apply_fmt_op(&in_f18, FmtOp::ToggleFontSize(18), cx)),
            ))
            .child(sep())
            .child(colors_row)
            .child(sep())
            .child(fmt_btn(
                "fmt-lst-bullet",
                t(
                    lang,
                    "Danh sách dấu chấm (Tab / Shift+Tab thụt lề)",
                    "Bulleted list (Tab / Shift+Tab to indent)",
                ),
                active_list == Some(1),
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{}≡", format_unordered_marker(active_level)))
                    .into_any_element(),
                Box::new(move |window, cx| Self::toggle_fmt_list(&in_l1, 1, window, cx)),
            ))
            .child(fmt_btn(
                "fmt-lst-number",
                t(
                    lang,
                    "Danh sách đánh số (1 → a → i → A → I)",
                    "Numbered list (1 → a → i → A → I)",
                ),
                active_list == Some(2),
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format_ordered_marker(active_level, 1))
                    .into_any_element(),
                Box::new(move |window, cx| Self::toggle_fmt_list(&in_l2, 2, window, cx)),
            ))
            .when(active_list.is_some(), |el| {
                let can_outdent = active_level > 0;
                let can_indent = active_level < MAX_LIST_LEVEL;
                el.child(
                    div()
                        .id("fmt-lst-outdent")
                        .min_w(px(24.0))
                        .h(px(24.0))
                        .px(px(5.0))
                        .rounded(px(6.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if can_outdent { pal.text2 } else { pal.faint })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_outdent, |b| {
                            b.cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.indent_fmt_list(-1, window, cx);
                                }))
                        })
                        .tooltip(move |window, cx| {
                            Tooltip::new(t(lang, "Giảm thụt lề (Shift+Tab)", "Outdent (Shift+Tab)"))
                                .build(window, cx)
                        })
                        .child("⇤"),
                )
                .child(
                    div()
                        .px(px(4.5))
                        .py(px(1.5))
                        .rounded(px(5.0))
                        .bg(pal.accent_soft)
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .child(format!("L{}", active_level + 1)),
                )
                .child(
                    div()
                        .id("fmt-lst-indent")
                        .min_w(px(24.0))
                        .h(px(24.0))
                        .px(px(5.0))
                        .rounded(px(6.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if can_indent { pal.text2 } else { pal.faint })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_indent, |b| {
                            b.cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.indent_fmt_list(1, window, cx);
                                }))
                        })
                        .tooltip(move |window, cx| {
                            Tooltip::new(t(lang, "Tăng thụt lề (Tab)", "Indent (Tab)"))
                                .build(window, cx)
                        })
                        .child("⇥"),
                )
            })
            .child(
                div()
                    .id("fmt-sym-toggle")
                    .min_w(px(26.0))
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if self.show_symbols {
                        pal.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if self.show_symbols {
                        pal.accent_fg
                    } else {
                        pal.text2
                    })
                    .text_size(pal.fs(13.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Ký hiệu nhanh", "Quick symbols")).build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.show_symbols = !this.show_symbols;
                        cx.notify();
                    }))
                    .child("★"),
            )
            .child(fmt_btn(
                "fmt-clear",
                t(
                    lang,
                    "Xoá định dạng (vùng chọn / tất cả)",
                    "Clear formatting (selection / all)",
                ),
                false,
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.muted)
                    .child("Tx")
                    .into_any_element(),
                Box::new(move |_, cx| {
                    Self::clear_fmt_selection(&in_clr, cx);
                }),
            ));

        let mut wrap = div().flex().flex_col().child(bar);

        if self.show_symbols {
            let mut sym_row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(4.0))
                .px(px(10.0))
                .py(px(5.0))
                .bg(pal.panel2)
                .border_b_1()
                .border_color(pal.border);
            for (idx, &sym) in QUICK_SYMBOLS.iter().enumerate() {
                let ins = format!("{sym} ");
                sym_row = sym_row.child(
                    div()
                        .id(SharedString::from(format!("fmt-sym-{idx}")))
                        .size(px(26.0))
                        .rounded(px(6.0))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(pal.fs(13.0))
                        .text_color(pal.text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let updated = this.draft_input.update(cx, |s, cx| {
                                s.insert(ins.clone(), window, cx);
                                s.focus(window, cx);
                                s.value().to_string()
                            });
                            AppRegistry::cloned(cx).composer.update(cx, |c, cx| {
                                let prev = std::mem::replace(&mut c.draft, updated);
                                c.composer_fmt.sync_text_edit(&prev, &c.draft);
                                cx.notify();
                            });
                            sync_editor_decorations(&this.draft_input, cx);
                        }))
                        .child(sym),
                );
            }
            wrap = wrap.child(sym_row);
        }

        wrap.into_any_element()
    }
}

pub(super) fn handle_composer_paste(
    clipboard: &ClipboardItem,
    input_paste: &Entity<TextareaState>,
    view_paste: &WeakEntity<ComposerView>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let mut ext_paths: Vec<String> = Vec::new();
    let mut direct_image: Option<(Vec<u8>, &'static str)> = None;
    for entry in clipboard.entries() {
        match entry {
            gpui::ClipboardEntry::ExternalPaths(ep) => {
                for p in ep.paths() {
                    let s = p.to_string_lossy().to_string();
                    if !s.is_empty() {
                        ext_paths.push(s);
                    }
                }
            }
            gpui::ClipboardEntry::Image(img) if !img.bytes.is_empty() => {
                let ext = match img.format {
                    gpui::ImageFormat::Gif => "gif",
                    gpui::ImageFormat::Jpeg => "jpg",
                    gpui::ImageFormat::Webp => "webp",
                    gpui::ImageFormat::Bmp => "bmp",
                    _ => "png",
                };
                // Prefer GIF over PNG when both representations appear in the same clipboard item.
                if direct_image.is_none() || ext == "gif" {
                    direct_image = Some((img.bytes.clone(), ext));
                }
            }
            gpui::ClipboardEntry::Image(_) | gpui::ClipboardEntry::String(_) => {}
        }
    }
    if !ext_paths.is_empty() {
        actions::chat_send::handle_dropped_or_pasted_paths(ext_paths, cx);
        return true;
    }
    if let Some((bytes, ext)) = direct_image {
        actions::chat_send::paste_clipboard_image_bytes(bytes, ext, cx);
        return true;
    }
    let plain_opt = clipboard.text().filter(|t| !t.is_empty());
    if plain_opt.is_none() {
        actions::chat_send::paste_clipboard_media(cx);
        return true;
    }
    let reg = AppRegistry::cloned(cx);
    if reg.composer.read(cx).composer_fmt_open {
        let parsed = runtime::read_clipboard_html()
            .and_then(|html| parse_html_to_rich_paste(&html))
            .or_else(|| plain_opt.as_deref().and_then(parse_markdown_to_rich_paste));
        if let Some(rich_paste) = parsed {
            let old_text = input_paste.read(cx).value().to_string();
            let sel = input_paste.read(cx).selected_range();
            let (new_text, cursor_off) = reg.composer.update(cx, |c, cx| {
                let res = c
                    .composer_fmt
                    .insert_rich_paste(&old_text, sel, &rich_paste);
                c.draft = res.0.clone();
                cx.notify();
                res
            });
            let _ = view_paste.update(cx, |this, _| {
                this.suppress_change = true;
            });
            input_paste.update(cx, |inp, cx| {
                inp.set_value(new_text, window, cx);
                let safe_off = cursor_off.min(inp.text().len());
                let pos = inp.text().offset_to_position(safe_off);
                inp.set_cursor_position(pos, window, cx);
            });
            let _ = view_paste.update(cx, |this, _| {
                this.suppress_change = false;
            });
            sync_editor_decorations(input_paste, cx);
            actions::chat_draft::schedule_save_thread_draft(cx);
            return true;
        }
    }
    false
}
