//! Floating annotation toolbar, text/callout overlays, pixel loupe HUD, inline OCR panel,
//! and `Render` implementation for [`ScreenshotEditorView`].

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Render, SharedString, Window, canvas, div, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, Textarea};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::{AnnotationColor, AnnotationItem, AnnotationTool, CropRect};
use zaly_state::actions::screenshot::ScreenshotFinishAction;
use zaly_state::{AppEvent, AppRegistry, runtime};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::{Palette, color_from_rgb, palette_from_app};
use crate::design::tokens::{Radius, TypeScale, p};

use super::canvas::{CanvasPaintSnapshot, paint_screenshot_canvas, should_show_loupe};
use super::window::ScreenshotEditorView;

impl ScreenshotEditorView {
    pub(super) fn render_toolbar(
        &self,
        crop: CropRect,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (_, by_vp) = self.img_to_vp(crop.x as f32, crop.bottom() as f32);
        let (lx_vp, _) = self.img_to_vp(crop.x as f32, crop.y as f32);
        let vw = f32::from(self.viewport_bounds.size.width).max(600.0);
        let vh = f32::from(self.viewport_bounds.size.height).max(400.0);
        let bar_y = if by_vp + 64.0 < vh {
            by_vp + 10.0
        } else {
            (by_vp - 54.0).max(12.0)
        };
        let bar_x = lx_vp.clamp(12.0, (vw - 680.0).max(12.0));

        let tools: [(AnnotationTool, &str); 12] = [
            (AnnotationTool::Select, t(lang, "Chọn", "Move")),
            (AnnotationTool::Rect, "▭"),
            (AnnotationTool::Ellipse, "◯"),
            (AnnotationTool::Arrow, "↗"),
            (AnnotationTool::Line, "╱"),
            (AnnotationTool::Pen, "✎"),
            (AnnotationTool::Highlighter, "🖍"),
            (AnnotationTool::Text, "T"),
            (AnnotationTool::Callout, "💬"),
            (AnnotationTool::StepNumber, "①"),
            (AnnotationTool::Blur, t(lang, "Mờ", "Blur")),
            (AnnotationTool::Mosaic, "▦"),
        ];

        let mut row = div()
            .id("shot-toolbar")
            .absolute()
            .left(px(bar_x))
            .top(px(bar_y))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(Radius::LG))
            .bg(pal.popover_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        for (i, (tool, lbl)) in tools.into_iter().enumerate() {
            let active = self.state.tool == tool;
            row = row.child(
                div()
                    .id(SharedString::from(format!("shot-tool-{i}")))
                    .h(px(28.0))
                    .min_w(px(28.0))
                    .px(px(6.0))
                    .rounded(px(Radius::SM))
                    .bg(if active { pal.accent } else { pal.surface2 })
                    .text_color(if active { pal.accent_ink } else { pal.text })
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.tool = tool;
                        cx.notify();
                    }))
                    .child(lbl),
            );
        }

        // Color swatches
        row = row.child(
            div()
                .w(px(1.0))
                .h(px(18.0))
                .mx(px(2.0))
                .bg(pal.border_strong),
        );
        for (ci, c) in AnnotationColor::PALETTE.into_iter().enumerate() {
            let active = self.state.color.rgb == c.rgb;
            row = row.child(
                div()
                    .id(SharedString::from(format!("shot-col-{ci}")))
                    .size(px(28.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.color = c;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(18.0))
                            .rounded_full()
                            .bg(color_from_rgb(c.rgb))
                            .border_2()
                            .border_color(if active { pal.accent } else { pal.border }),
                    ),
            );
        }

        // Compact stroke width stepper (- / value / +)
        row = row
            .child(
                div()
                    .w(px(1.0))
                    .h(px(18.0))
                    .mx(px(2.0))
                    .bg(pal.border_strong),
            )
            .child(
                div()
                    .id("shot-sw-dec")
                    .size(px(24.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .bg(pal.surface2)
                    .text_color(pal.text)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.stroke_width = (this.state.stroke_width - 1.0).max(2.0);
                        cx.notify();
                    }))
                    .child("−"),
            )
            .child(
                div()
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .text_color(pal.muted)
                    .px(px(2.0))
                    .child(format!("{}px", self.state.stroke_width.round() as u32)),
            )
            .child(
                div()
                    .id("shot-sw-inc")
                    .size(px(24.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .bg(pal.surface2)
                    .text_color(pal.text)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.stroke_width = (this.state.stroke_width + 1.0).min(16.0);
                        cx.notify();
                    }))
                    .child("+"),
            )
            // Undo / Redo
            .child(
                div()
                    .w(px(1.0))
                    .h(px(18.0))
                    .mx(px(2.0))
                    .bg(pal.border_strong),
            )
            .child(
                div()
                    .id("shot-undo")
                    .h(px(26.0))
                    .px(px(7.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .bg(pal.surface2)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(if self.state.undo_stack.is_empty() {
                        pal.faint
                    } else {
                        pal.text
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.state.undo() {
                            cx.notify();
                        }
                    }))
                    .child("↶"),
            )
            .child(
                div()
                    .id("shot-redo")
                    .h(px(26.0))
                    .px(px(7.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .bg(pal.surface2)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(if self.state.redo_stack.is_empty() {
                        pal.faint
                    } else {
                        pal.text
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.state.redo() {
                            cx.notify();
                        }
                    }))
                    .child("↷"),
            )
            // Finish actions: Copy / Save / Attach / Send / Cancel
            .child(
                div()
                    .w(px(1.0))
                    .h(px(18.0))
                    .mx(px(2.0))
                    .bg(pal.border_strong),
            )
            .child(
                div()
                    .id("shot-act-copy")
                    .h(px(28.0))
                    .px(px(9.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .text_color(pal.text)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.finish_with(ScreenshotFinishAction::CopyClipboard, window, cx);
                    }))
                    .child(icon(IconKind::Copy, 13.0, pal.text))
                    .child(t(lang, "Chép", "Copy")),
            )
            .child(
                div()
                    .id("shot-act-save")
                    .h(px(28.0))
                    .px(px(9.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .text_color(pal.text)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.finish_with(ScreenshotFinishAction::SavePng, window, cx);
                    }))
                    .child(icon(IconKind::Download, 13.0, pal.text))
                    .child(t(lang, "Lưu", "Save")),
            )
            .child(
                div()
                    .id("shot-act-attach")
                    .h(px(28.0))
                    .px(px(9.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.accent_soft)
                    .text_color(pal.accent_fg)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.finish_with(ScreenshotFinishAction::AttachToComposer, window, cx);
                    }))
                    .child(icon(IconKind::Paperclip, 13.0, pal.accent_fg))
                    .child(t(lang, "Đính kèm", "Attach")),
            )
            .child(
                div()
                    .id("shot-act-send")
                    .h(px(28.0))
                    .px(px(10.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.accent)
                    .text_color(pal.accent_ink)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.finish_with(ScreenshotFinishAction::SendImmediately, window, cx);
                    }))
                    .child(icon(IconKind::Send, 13.0, pal.accent_ink))
                    .child(t(lang, "Gửi ngay", "Send")),
            )
            .child(
                div()
                    .id("shot-act-cancel")
                    .size(px(28.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_editor(true, window, cx);
                    }))
                    .child(icon(IconKind::Close, 13.5, pal.danger_fg)),
            );

        row.into_any_element()
    }
}

impl Render for ScreenshotEditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette_from_app(cx);
        let lang = AppRegistry::try_get(cx)
            .map(|r| r.lang(cx))
            .unwrap_or(Lang::Vi);
        let ocr_enabled = AppRegistry::try_get(cx)
            .map(|r| r.settings.read(cx).shell_settings.ocr_enabled)
            .unwrap_or(true);

        let snap = CanvasPaintSnapshot {
            monitor: Arc::clone(&self.state.monitor),
            bg_image: self.state.bg_image.clone(),
            crop: self.state.crop,
            annotations: self.state.annotations.clone(),
            active_draft: self.state.active_draft.clone(),
            selected_ann_idx: self.state.selected_ann_idx,
            cursor_img_px: self.state.cursor_img_px,
            loupe_zoom: self.state.loupe_zoom,
            show_loupe: should_show_loupe(
                self.state.drag_mode,
                self.state.crop.is_some_and(CropRect::is_valid),
            ),
            accent: pal.accent,
        };
        let weak_vp = cx.weak_entity();
        let canvas_el = canvas(
            move |b, _, cx| {
                let _ = weak_vp.update(cx, |this, _| {
                    this.viewport_bounds = b;
                });
                b
            },
            move |b, _, window, _| {
                paint_screenshot_canvas(&snap, b, window);
            },
        )
        .size_full();

        let mut root = div()
            .id("screenshot-editor-root")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor_crosshair()
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(|this, ev, _, cx| this.handle_mouse_move(ev, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev, _, cx| this.handle_mouse_up(ev, cx)),
            )
            .on_scroll(cx.listener(|this, ev, _, cx| this.handle_scroll(ev, cx)))
            .child(canvas_el);

        for (i, ann) in self.state.annotations.iter().enumerate() {
            match ann {
                AnnotationItem::Text {
                    x,
                    y,
                    text,
                    color,
                    font_size,
                } => {
                    let (vx, vy) = self.img_to_vp(*x, *y);
                    root = root.child(
                        div()
                            .id(SharedString::from(format!("shot-txt-{i}")))
                            .absolute()
                            .left(px(vx))
                            .top(px(vy))
                            .text_size(p(*font_size))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color_from_rgb(color.rgb))
                            .child(text.clone()),
                    );
                }
                AnnotationItem::Callout {
                    x0,
                    y0,
                    x1,
                    y1,
                    text,
                    color,
                    ..
                } if !text.trim().is_empty() => {
                    let (vx, vy) = self.img_to_vp(x0.min(*x1) + 8.0, y0.min(*y1) + 8.0);
                    let ink = if color.rgb == 0xFFFFFF || color.rgb == 0xEAB308 {
                        color_from_rgb(0x111113)
                    } else {
                        color_from_rgb(0xFFFFFF)
                    };
                    root = root.child(
                        div()
                            .id(SharedString::from(format!("shot-callout-{i}")))
                            .absolute()
                            .left(px(vx))
                            .top(px(vy))
                            .text_size(pal.fs(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .child(text.clone()),
                    );
                }
                AnnotationItem::StepNumber {
                    cx: sx,
                    cy: sy,
                    number,
                    color,
                    radius,
                } => {
                    let (vx, vy) = self.img_to_vp(*sx, *sy);
                    let ink = if color.rgb == 0xFFFFFF || color.rgb == 0xEAB308 {
                        color_from_rgb(0x111113)
                    } else {
                        color_from_rgb(0xFFFFFF)
                    };
                    root = root.child(
                        div()
                            .id(SharedString::from(format!("shot-step-{i}")))
                            .absolute()
                            .left(px(vx - radius))
                            .top(px(vy - radius))
                            .w(px(radius * 2.0))
                            .h(px(radius * 2.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(p((radius * 1.05).round().max(TypeScale::CALLOUT)))
                            .font_weight(FontWeight::BOLD)
                            .text_color(ink)
                            .child(number.to_string()),
                    );
                }
                _ => {}
            }
        }

        if let Some(crop) = self.state.crop.filter(|c| c.is_valid()) {
            let (lx, ty) = self.img_to_vp(crop.x as f32, crop.y as f32);
            let (rx, _) = self.img_to_vp(crop.right() as f32, crop.y as f32);

            root = root.child(
                div()
                    .absolute()
                    .left(px(lx))
                    .top(px((ty - 28.0).max(6.0)))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .bg(pal.popover_bg)
                    .border_1()
                    .border_color(pal.border)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text)
                    .child(format!("{} × {} px", crop.width, crop.height)),
            );

            if ocr_enabled {
                let ocr_x = (rx - 108.0).max(lx + 96.0);
                let ocr_y = (ty - 32.0).max(6.0);
                root = root.child(
                    div()
                        .id("shot-ocr-btn")
                        .absolute()
                        .left(px(ocr_x))
                        .top(px(ocr_y))
                        .h(px(26.0))
                        .px(px(10.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.popover_bg)
                        .border_1()
                        .border_color(pal.accent_border())
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(TypeScale::CALLOUT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .cursor_pointer()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.trigger_inline_ocr(window, cx);
                        }))
                        .child(icon(IconKind::Sparkles, 13.0, pal.accent_fg))
                        .child(t(lang, "Đọc chữ", "Read text")),
                );
            }

            root = root.child(self.render_toolbar(crop, lang, pal, cx));
        } else {
            root = root.child(
                div()
                    .absolute()
                    .top(px(18.0))
                    .left(px(18.0))
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(Radius::MD))
                    .bg(pal.popover_bg)
                    .border_1()
                    .border_color(pal.border_strong)
                    .text_size(pal.fs(TypeScale::BODY))
                    .text_color(pal.text)
                    .child(t(
                        lang,
                        "Kéo chuột chọn vùng chụp · Cuộn chuột phóng kính lúp · Phím mũi tên chỉnh 1px · Esc huỷ",
                        "Drag to select area · Scroll to zoom loupe · Arrows nudge 1px · Esc to cancel",
                    )),
            );
        }

        if should_show_loupe(
            self.state.drag_mode,
            self.state.crop.is_some_and(CropRect::is_valid),
        ) && let Some((cx_img, cy_img)) = self.state.cursor_img_px
        {
            let (r, g, b) = self
                .state
                .sample_pixel_rgb(cx_img.max(0.0) as u32, cy_img.max(0.0) as u32);
            root = root.child(
                div()
                    .absolute()
                    .right(px(16.0))
                    .top(px(16.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.popover_bg)
                    .border_1()
                    .border_color(pal.border)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(pal.text)
                    .child(format!(
                        "{}× · ({}, {}) · #{:02X}{:02X}{:02X}",
                        self.state.loupe_zoom,
                        cx_img.round() as i32,
                        cy_img.round() as i32,
                        r,
                        g,
                        b
                    )),
            );
        }

        if let Some((ax, ay)) = self.state.text_edit_anchor {
            let (vx, vy) = self.img_to_vp(ax, ay);
            root = root.child(
                div()
                    .id("shot-inline-text-box")
                    .absolute()
                    .left(px(vx))
                    .top(px(vy))
                    .w(px(260.0))
                    .p(px(6.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.popover_bg)
                    .border_1()
                    .border_color(pal.accent)
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(Input::new(&self.text_input).small()),
            );
        }

        if self.state.ocr_open {
            let has_text = !self.state.ocr_text.trim().is_empty();
            let text_for_copy = self.state.ocr_text.clone();
            let text_for_insert = self.state.ocr_text.clone();
            root = root.child(
                div()
                    .id("shot-ocr-panel")
                    .absolute()
                    .right(px(20.0))
                    .bottom(px(20.0))
                    .w(px(380.0))
                    .p(px(12.0))
                    .rounded(px(Radius::LG))
                    .bg(pal.popover_bg)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(pal.fs(TypeScale::BODY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(icon(IconKind::Sparkles, 14.0, pal.accent_fg))
                                    .child(t(
                                        lang,
                                        "Văn bản nhận diện (OCR)",
                                        "Recognized Text (OCR)",
                                    )),
                            )
                            .child(
                                div()
                                    .id("shot-ocr-close")
                                    .size(px(24.0))
                                    .rounded(px(Radius::MENU_ITEM))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.state.ocr_open = false;
                                        cx.notify();
                                    }))
                                    .child(icon(IconKind::Close, 13.0, pal.muted)),
                            ),
                    )
                    .child(if self.state.ocr_busy {
                        div()
                            .py(px(16.0))
                            .text_size(pal.fs(TypeScale::BODY))
                            .text_color(pal.muted)
                            .child(t(lang, "Đang đọc chữ cục bộ…", "Recognizing text locally…"))
                            .into_any_element()
                    } else if !self.state.ocr_error.is_empty() {
                        div()
                            .py(px(8.0))
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .text_color(pal.danger_fg)
                            .child(self.state.ocr_error.clone())
                            .into_any_element()
                    } else {
                        div()
                            .h(px(140.0))
                            .child(Textarea::new(&self.ocr_input).h_full())
                            .into_any_element()
                    })
                    .when(has_text && !self.state.ocr_busy, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("shot-ocr-copy")
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(Radius::SM))
                                        .bg(pal.surface2)
                                        .text_size(pal.fs(TypeScale::CALLOUT))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text)
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            runtime::copy_to_clipboard_with_cx(&text_for_copy, cx);
                                            if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                                                reg.show_toast(
                                                    t(
                                                        lang,
                                                        "Đã sao chép văn bản OCR",
                                                        "Copied OCR text",
                                                    ),
                                                    false,
                                                    cx,
                                                );
                                            }
                                        })
                                        .child(t(lang, "Sao chép", "Copy")),
                                )
                                .child(
                                    div()
                                        .id("shot-ocr-insert")
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(Radius::SM))
                                        .bg(pal.accent)
                                        .text_size(pal.fs(TypeScale::CALLOUT))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent_ink)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                                                reg.composer.update(cx, |_, cx| {
                                                    cx.emit(AppEvent::ComposerInsertText(
                                                        text_for_insert.clone(),
                                                    ));
                                                });
                                            }
                                            this.close_editor(true, window, cx);
                                        }))
                                        .child(t(lang, "Chèn vào chat", "Insert into Chat")),
                                ),
                        )
                    }),
            );
        }

        root
    }
}
