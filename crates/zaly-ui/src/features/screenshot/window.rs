//! Fullscreen 1:1 screenshot editor window (`ScreenshotEditorView`) opened on the exact active
//! display with foreground activation (Hide-Zaly focus fix), 12-tool annotation bar, inline IME
//! text input, top-right local OCR trigger + selectable text panel, and finish actions.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, AppContext as _, AsyncApp, Bounds, Context, Entity, FocusHandle, Focusable, Global,
    KeyDownEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollEvent, Window,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowHandle, WindowKind,
    WindowOptions, bounds, point, px, size,
};
use gpui_component::Root;
use gpui_component::input::{InputEvent, InputState, TextareaState};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::{AnnotationItem, AnnotationTool, CapturedMonitor, CropRect};
use zaly_state::actions::screenshot::ScreenshotFinishAction;
use zaly_state::media_decode::rgba_to_render_image;
use zaly_state::{AppEvent, AppRegistry, actions};

use super::state::{EditorState, SelectionDragMode};

#[derive(Default)]
struct ScreenshotEditorSlot {
    handle: Option<WindowHandle<Root>>,
}

impl Global for ScreenshotEditorSlot {}

impl ScreenshotEditorSlot {
    fn ensure_mut(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }
}

pub fn is_screenshot_editor_open(cx: &App) -> bool {
    cx.try_global::<ScreenshotEditorSlot>()
        .is_some_and(|s| s.handle.is_some())
}

pub fn close_screenshot_editor_window(cx: &mut App) {
    let taken = if cx.try_global::<ScreenshotEditorSlot>().is_some() {
        cx.global_mut::<ScreenshotEditorSlot>().handle.take()
    } else {
        None
    };
    if let Some(wh) = taken {
        let _ = wh.update(cx, |_, window, _| window.remove_window());
    }
}

pub fn reset_screenshot_editor_global(cx: &mut App) {
    close_screenshot_editor_window(cx);
    if cx.try_global::<ScreenshotEditorSlot>().is_some() {
        *cx.global_mut::<ScreenshotEditorSlot>() = ScreenshotEditorSlot::default();
    }
}

/// Open the 1:1 fullscreen screenshot annotation editor positioned strictly on the captured
/// display (`monitor.origin_x / origin_y / display_index`), activating and raising it to the top
/// even when Zaly was hidden beforehand ("Hide Zaly" mode).
pub fn open_screenshot_editor_window(
    monitor: Arc<CapturedMonitor>,
    hide_was_active: bool,
    cx: &mut App,
) {
    close_screenshot_editor_window(cx);

    let displays = cx.displays();
    let target_display = displays
        .iter()
        .find(|d| {
            let b = d.bounds();
            (f32::from(b.origin.x) - monitor.origin_x as f32).abs() <= 4.0
                && (f32::from(b.origin.y) - monitor.origin_y as f32).abs() <= 4.0
        })
        .or_else(|| displays.get(monitor.display_index))
        .or_else(|| displays.first())
        .cloned();

    let (display_id, win_bounds) = if let Some(d) = target_display {
        let b = d.bounds();
        (Some(d.id()), WindowBounds::Fullscreen(b))
    } else {
        let b = bounds(
            point(px(monitor.origin_x as f32), px(monitor.origin_y as f32)),
            size(px(monitor.logical_width()), px(monitor.logical_height())),
        );
        (None, WindowBounds::Fullscreen(b))
    };

    let options = WindowOptions {
        window_bounds: Some(win_bounds),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id,
        window_background: WindowBackgroundAppearance::Opaque,
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("zaly-screenshot-editor".to_string()),
        ..Default::default()
    };

    let open_task = cx.open_window(options, move |window, cx| {
        window.on_window_should_close(cx, move |_window, cx| {
            if cx.try_global::<ScreenshotEditorSlot>().is_some() {
                cx.global_mut::<ScreenshotEditorSlot>().handle = None;
            }
            true
        });
        let view = cx.new(|cx| ScreenshotEditorView::new(monitor, hide_was_active, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let Ok(wh) = open_task.await else {
            return;
        };
        cx.update(|cx| {
            ScreenshotEditorSlot::ensure_mut(cx).handle = Some(wh);
            let _ = wh.update(cx, |_, window, _| window.activate_window());
            cx.activate(true);
        });
        // In "Hide Zaly" mode, re-assert foreground activation after compositor map settle so
        // the fullscreen editor never sinks behind previously focused applications.
        if hide_was_active {
            cx.background_executor()
                .timer(Duration::from_millis(60))
                .await;
            cx.update(|cx| {
                let _ = wh.update(cx, |_, window, _| window.activate_window());
                cx.activate(true);
            });
        }
    })
    .detach();
}

pub struct ScreenshotEditorView {
    pub(super) state: EditorState,
    pub(super) focus_handle: FocusHandle,
    pub(super) text_input: Entity<InputState>,
    pub(super) ocr_input: Entity<TextareaState>,
    pub(super) viewport_bounds: Bounds<Pixels>,
}

impl Focusable for ScreenshotEditorView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ScreenshotEditorView {
    fn new(
        monitor: Arc<CapturedMonitor>,
        hide_was_active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let lang = AppRegistry::try_get(cx)
            .map(|r| r.lang(cx))
            .unwrap_or(Lang::Vi);
        let bg_image = rgba_to_render_image(&monitor.rgba, monitor.width_px, monitor.height_px);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let text_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Nhập chữ chú thích…",
                "Type annotation text…",
            ))
        });
        let ocr_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .placeholder(t(lang, "Văn bản nhận diện…", "Recognized text…"))
        });

        cx.subscribe_in(
            &text_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.commit_inline_text(window, cx);
                }
            },
        )
        .detach();

        Self {
            state: EditorState::new(monitor, bg_image, hide_was_active),
            focus_handle,
            text_input,
            ocr_input,
            viewport_bounds: bounds(point(px(0.0), px(0.0)), size(px(1280.0), px(720.0))),
        }
    }

    fn vp_to_img(&self, p: gpui::Point<Pixels>) -> (f32, f32) {
        let vw = f32::from(self.viewport_bounds.size.width).max(1.0);
        let vh = f32::from(self.viewport_bounds.size.height).max(1.0);
        let rx = (f32::from(p.x) - f32::from(self.viewport_bounds.origin.x)).clamp(0.0, vw);
        let ry = (f32::from(p.y) - f32::from(self.viewport_bounds.origin.y)).clamp(0.0, vh);
        (
            rx * (self.state.monitor.width_px as f32 / vw),
            ry * (self.state.monitor.height_px as f32 / vh),
        )
    }

    pub(super) fn img_to_vp(&self, ix: f32, iy: f32) -> (f32, f32) {
        let vw = f32::from(self.viewport_bounds.size.width).max(1.0);
        let vh = f32::from(self.viewport_bounds.size.height).max(1.0);
        (
            f32::from(self.viewport_bounds.origin.x)
                + ix * (vw / self.state.monitor.width_px.max(1) as f32),
            f32::from(self.viewport_bounds.origin.y)
                + iy * (vh / self.state.monitor.height_px.max(1) as f32),
        )
    }

    fn commit_inline_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ax, ay)) = self.state.text_edit_anchor.take() else {
            return;
        };
        let text = self.text_input.read(cx).value().trim().to_string();
        self.text_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        if !text.is_empty() {
            self.state.push_undo_snapshot();
            if self.state.text_edit_is_callout {
                let est_w = (text.chars().count() as f32 * 10.0 + 36.0).clamp(110.0, 320.0);
                self.state.annotations.push(AnnotationItem::Callout {
                    x0: ax,
                    y0: ay,
                    x1: ax + est_w,
                    y1: ay + 44.0,
                    tail_x: ax + est_w * 0.35,
                    tail_y: ay + 66.0,
                    text,
                    color: self.state.color,
                    stroke_width: 2.0,
                });
            } else {
                self.state.annotations.push(AnnotationItem::Text {
                    x: ax,
                    y: ay,
                    text,
                    color: self.state.color,
                    font_size: (self.state.stroke_width * 4.2).clamp(15.0, 36.0),
                });
            }
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_editor(
        &mut self,
        restore_main: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(img) = self.state.bg_image.take() {
            let _ = window.drop_image(img);
        }
        if restore_main
            && self.state.hide_was_active
            && let Some(reg) = AppRegistry::try_get(cx).cloned()
        {
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::RestoreAfterScreenshot);
            });
        }
        close_screenshot_editor_window(cx);
    }

    pub(super) fn finish_with(
        &mut self,
        action: ScreenshotFinishAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let crop = self.state.effective_crop();
        let monitor = Arc::clone(&self.state.monitor);
        let annotations = self.state.annotations.clone();
        let restore = self.state.hide_was_active;
        if let Some(img) = self.state.bg_image.take() {
            let _ = window.drop_image(img);
        }
        close_screenshot_editor_window(cx);
        actions::screenshot::finish_annotated_screenshot(
            monitor,
            crop,
            annotations,
            action,
            restore,
            cx,
        );
    }

    pub(super) fn trigger_inline_ocr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reg) = AppRegistry::try_get(cx).cloned() else {
            return;
        };
        let crop = self.state.effective_crop();
        let monitor = Arc::clone(&self.state.monitor);
        self.state.ocr_open = true;
        self.state.ocr_busy = true;
        self.state.ocr_error.clear();
        self.state.ocr_text.clear();
        cx.notify();

        let ocr_inp = self.ocr_input.clone();
        let weak = cx.weak_entity();
        let lang = reg.lang(cx);
        let wh = window.window_handle();
        actions::ocr::run_ocr_for_monitor_crop(
            monitor,
            crop,
            move |res, cx| {
                let _ = wh.update(cx, |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.state.ocr_busy = false;
                        match res {
                            Ok(r) => {
                                this.state.ocr_engine = r.engine_label;
                                if r.text.trim().is_empty() {
                                    this.state.ocr_error = t(
                                        lang,
                                        "Không nhận diện được chữ trong vùng chọn.",
                                        "No readable text detected in selection.",
                                    )
                                    .to_string();
                                } else {
                                    this.state.ocr_text = r.text.clone();
                                    ocr_inp.update(cx, |inp, cx| {
                                        inp.set_value(r.text, window, cx);
                                    });
                                }
                            }
                            Err(e) => this.state.ocr_error = e,
                        }
                        cx.notify();
                    });
                });
            },
            cx,
        );
    }

    pub(super) fn handle_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.text_edit_anchor.is_some() {
            self.commit_inline_text(window, cx);
            return;
        }
        let (ix, iy) = self.vp_to_img(ev.position);
        self.state.cursor_img_px = Some((ix, iy));

        // 1. Check 8 resize handles first whenever a selection exists.
        if let Some(handle) = self.state.hit_test_resize_handle(ix, iy, 12.0) {
            self.state.drag_mode = SelectionDragMode::ResizeHandle(handle);
            cx.notify();
            return;
        }

        // 2. If no selection yet, start dragging a new selection rectangle.
        if self.state.crop.filter(|c| c.is_valid()).is_none() {
            self.state.drag_mode = SelectionDragMode::Creating(ix, iy);
            self.state.crop = Some(CropRect::from_points(
                ix,
                iy,
                ix,
                iy,
                self.state.monitor.width_px,
                self.state.monitor.height_px,
            ));
            cx.notify();
            return;
        }

        // 3. Inside selection: dispatch active tool.
        if !self.state.point_in_crop(ix, iy) {
            // Re-drag a brand new selection when clicking outside current crop in Select mode.
            if self.state.tool == AnnotationTool::Select {
                self.state.drag_mode = SelectionDragMode::Creating(ix, iy);
                self.state.crop = Some(CropRect::from_points(
                    ix,
                    iy,
                    ix,
                    iy,
                    self.state.monitor.width_px,
                    self.state.monitor.height_px,
                ));
                cx.notify();
            }
            return;
        }

        match self.state.tool {
            AnnotationTool::Select => {
                // Check Callout tail handle first, then annotation hit-test, else move selection rect.
                for (idx, ann) in self.state.annotations.iter().enumerate().rev() {
                    if let AnnotationItem::Callout { tail_x, tail_y, .. } = ann
                        && (ix - *tail_x).hypot(iy - *tail_y) <= 14.0
                    {
                        self.state.selected_ann_idx = Some(idx);
                        self.state.push_undo_snapshot();
                        self.state.drag_mode = SelectionDragMode::DraggingCalloutTail(idx);
                        cx.notify();
                        return;
                    }
                    if ann.hit_test(ix, iy, 10.0) {
                        self.state.selected_ann_idx = Some(idx);
                        self.state.push_undo_snapshot();
                        self.state.drag_mode = SelectionDragMode::DraggingAnnotation(idx, ix, iy);
                        cx.notify();
                        return;
                    }
                }
                self.state.selected_ann_idx = None;
                self.state.drag_mode = SelectionDragMode::Moving(ix, iy);
            }
            AnnotationTool::StepNumber => {
                self.state.push_undo_snapshot();
                let n = self.state.step_counter;
                self.state.step_counter = n.saturating_add(1);
                self.state.annotations.push(AnnotationItem::StepNumber {
                    cx: ix,
                    cy: iy,
                    number: n,
                    color: self.state.color,
                    radius: (self.state.stroke_width * 3.2).clamp(13.0, 24.0),
                });
            }
            AnnotationTool::Text | AnnotationTool::Callout => {
                self.state.text_edit_anchor = Some((ix, iy));
                self.state.text_edit_is_callout = self.state.tool == AnnotationTool::Callout;
                self.text_input.update(cx, |inp, cx| {
                    inp.set_value("", window, cx);
                    inp.focus(window, cx);
                });
            }
            tool => {
                self.state.drag_mode = SelectionDragMode::DrawingAnnotation;
                let draft = match tool {
                    AnnotationTool::Rect => AnnotationItem::Rect {
                        x0: ix,
                        y0: iy,
                        x1: ix,
                        y1: iy,
                        color: self.state.color,
                        stroke_width: self.state.stroke_width,
                    },
                    AnnotationTool::Ellipse => AnnotationItem::Ellipse {
                        x0: ix,
                        y0: iy,
                        x1: ix,
                        y1: iy,
                        color: self.state.color,
                        stroke_width: self.state.stroke_width,
                    },
                    AnnotationTool::Arrow => AnnotationItem::Arrow {
                        x0: ix,
                        y0: iy,
                        x1: ix,
                        y1: iy,
                        color: self.state.color,
                        stroke_width: self.state.stroke_width,
                    },
                    AnnotationTool::Line => AnnotationItem::Line {
                        x0: ix,
                        y0: iy,
                        x1: ix,
                        y1: iy,
                        color: self.state.color,
                        stroke_width: self.state.stroke_width,
                    },
                    AnnotationTool::Pen => AnnotationItem::Pen {
                        points: vec![(ix, iy)],
                        color: self.state.color,
                        stroke_width: self.state.stroke_width,
                    },
                    AnnotationTool::Highlighter => AnnotationItem::Highlighter {
                        points: vec![(ix, iy)],
                        color: self.state.color,
                        stroke_width: self.state.stroke_width,
                    },
                    AnnotationTool::Blur => AnnotationItem::Blur {
                        x0: ix,
                        y0: iy,
                        x1: ix,
                        y1: iy,
                        strength: 8,
                    },
                    AnnotationTool::Mosaic => AnnotationItem::Mosaic {
                        x0: ix,
                        y0: iy,
                        x1: ix,
                        y1: iy,
                        block_size: 12,
                    },
                    _ => return,
                };
                self.state.active_draft = Some(draft);
            }
        }
        cx.notify();
    }

    pub(super) fn handle_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (ix, iy) = self.vp_to_img(ev.position);
        self.state.cursor_img_px = Some((ix, iy));

        match self.state.drag_mode {
            SelectionDragMode::None => {}
            SelectionDragMode::Creating(ax, ay) => {
                self.state.crop = Some(CropRect::from_points(
                    ax,
                    ay,
                    ix,
                    iy,
                    self.state.monitor.width_px,
                    self.state.monitor.height_px,
                ));
            }
            SelectionDragMode::Moving(lx, ly) => {
                let dx = (ix - lx).round() as i32;
                let dy = (iy - ly).round() as i32;
                if dx != 0 || dy != 0 {
                    self.state.nudge_px(dx, dy);
                    self.state.drag_mode = SelectionDragMode::Moving(ix, iy);
                }
            }
            SelectionDragMode::ResizeHandle(h) => {
                self.state.apply_resize_handle(h, ix, iy);
            }
            SelectionDragMode::DraggingAnnotation(idx, lx, ly) => {
                if let Some(ann) = self.state.annotations.get_mut(idx) {
                    ann.translate(ix - lx, iy - ly);
                }
                self.state.drag_mode = SelectionDragMode::DraggingAnnotation(idx, ix, iy);
            }
            SelectionDragMode::DraggingCalloutTail(idx) => {
                if let Some(AnnotationItem::Callout { tail_x, tail_y, .. }) =
                    self.state.annotations.get_mut(idx)
                {
                    *tail_x = ix;
                    *tail_y = iy;
                }
            }
            SelectionDragMode::DrawingAnnotation => {
                if let Some(ref mut draft) = self.state.active_draft {
                    match draft {
                        AnnotationItem::Rect { x1, y1, .. }
                        | AnnotationItem::Ellipse { x1, y1, .. }
                        | AnnotationItem::Arrow { x1, y1, .. }
                        | AnnotationItem::Line { x1, y1, .. }
                        | AnnotationItem::Blur { x1, y1, .. }
                        | AnnotationItem::Mosaic { x1, y1, .. } => {
                            *x1 = ix;
                            *y1 = iy;
                        }
                        AnnotationItem::Pen { points, .. }
                        | AnnotationItem::Highlighter { points, .. }
                            if points
                                .last()
                                .is_none_or(|&(px, py)| (ix - px).hypot(iy - py) >= 2.0) =>
                        {
                            points.push((ix, iy));
                        }
                        _ => {}
                    }
                }
            }
        }
        cx.notify();
    }

    pub(super) fn handle_mouse_up(&mut self, _ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.state.drag_mode == SelectionDragMode::DrawingAnnotation
            && let Some(draft) = self.state.active_draft.take()
        {
            self.state.push_undo_snapshot();
            self.state.annotations.push(draft);
        }
        self.state.drag_mode = SelectionDragMode::None;
        cx.notify();
    }

    pub(super) fn handle_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta_y = match ev.delta {
            gpui::ScrollDelta::Lines(p) => p.y,
            gpui::ScrollDelta::Pixels(p) => f32::from(p.y) / 24.0,
        };
        if delta_y.abs() > 0.01 {
            let next = if delta_y > 0.0 {
                self.state.loupe_zoom.saturating_add(1).min(12)
            } else {
                self.state.loupe_zoom.saturating_sub(1).max(2)
            };
            self.state.loupe_zoom = next;
            cx.notify();
        }
    }

    pub(super) fn handle_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.text_edit_anchor.is_some() {
            if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                self.state.text_edit_anchor = None;
                self.focus_handle.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        let key = ev.keystroke.key.as_str();
        let mods = &ev.keystroke.modifiers;
        let ctrl = mods.control || mods.platform;

        if key.eq_ignore_ascii_case("escape") {
            if self.state.ocr_open {
                self.state.ocr_open = false;
                cx.notify();
            } else {
                self.close_editor(true, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if ctrl && key.eq_ignore_ascii_case("a") {
            self.state.select_all();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if ctrl && key.eq_ignore_ascii_case("z") {
            if mods.shift {
                self.state.redo();
            } else {
                self.state.undo();
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if ctrl && key.eq_ignore_ascii_case("y") {
            self.state.redo();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if ctrl && key.eq_ignore_ascii_case("c") {
            self.finish_with(ScreenshotFinishAction::CopyClipboard, window, cx);
            cx.stop_propagation();
            return;
        }
        if key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("return") {
            self.finish_with(ScreenshotFinishAction::AttachToComposer, window, cx);
            cx.stop_propagation();
            return;
        }
        let step = if mods.shift { 10 } else { 1 };
        match key.to_ascii_lowercase().as_str() {
            "left" => {
                self.state.nudge_px(-step, 0);
                cx.notify();
                cx.stop_propagation();
            }
            "right" => {
                self.state.nudge_px(step, 0);
                cx.notify();
                cx.stop_propagation();
            }
            "up" => {
                self.state.nudge_px(0, -step);
                cx.notify();
                cx.stop_propagation();
            }
            "down" => {
                self.state.nudge_px(0, step);
                cx.notify();
                cx.stop_propagation();
            }
            "delete" | "backspace" => {
                if let Some(idx) = self.state.selected_ann_idx.take()
                    && idx < self.state.annotations.len()
                {
                    self.state.push_undo_snapshot();
                    self.state.annotations.remove(idx);
                    self.state.recompute_step_counter();
                    cx.notify();
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }
}
