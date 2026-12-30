//! Fluid 120Hz GPUI stepped slider primitive supporting drag, click, tick labels, and keyboard steps.

use std::cell::Cell;
use std::rc::Rc;

use gpui::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render,
    SharedString, Window, canvas, div, px, relative,
};

use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius, TypeScale};

/// Descriptor for a single discrete stop on a [`SteppedSlider`].
#[derive(Clone, Debug)]
pub struct SteppedSliderStep {
    pub id: ElementId,
    pub label: SharedString,
}

/// Convert a horizontal pointer coordinate `x` inside `left..=left+width` into a clamped `0.0..=1.0` ratio.
#[inline]
pub fn ratio_from_x(x: f32, left: f32, width: f32) -> f32 {
    if !x.is_finite() || !left.is_finite() || !width.is_finite() || width <= 1.0 {
        return 0.0;
    }
    ((x - left) / width).clamp(0.0, 1.0)
}

/// Snap a normalized `0.0..=1.0` ratio to the nearest discrete step index in `0..step_count`.
#[inline]
pub fn snap_ratio_to_step_index(ratio: f32, step_count: usize) -> usize {
    if step_count <= 1 || !ratio.is_finite() {
        return 0;
    }
    let clamped = ratio.clamp(0.0, 1.0);
    let idx = (clamped * (step_count - 1) as f32).round() as usize;
    idx.min(step_count - 1)
}

/// Convert a discrete step index in `0..step_count` into its normalized `0.0..=1.0` track position.
#[inline]
pub fn step_index_to_ratio(idx: usize, step_count: usize) -> f32 {
    if step_count <= 1 {
        return 0.0;
    }
    let clamped = idx.min(step_count - 1);
    clamped as f32 / (step_count - 1) as f32
}

/// Compute the next step index for keyboard navigation (`left`/`right`/`home`/`end`).
#[inline]
pub fn step_index_for_key(cur: usize, step_count: usize, key: &str) -> Option<usize> {
    if step_count == 0 {
        return None;
    }
    let max_idx = step_count - 1;
    let cur = cur.min(max_idx);
    let next = match key {
        "left" | "down" => cur.saturating_sub(1),
        "right" | "up" => (cur + 1).min(max_idx),
        "home" => 0,
        "end" => max_idx,
        _ => return None,
    };
    (next != cur).then_some(next)
}

/// Scoped state entity backing a [`SteppedSlider`] (focus, active drag state, and live bounds).
pub struct SteppedSliderState {
    focus_handle: FocusHandle,
    dragging: bool,
    drag_ratio: Option<f32>,
    track_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl SteppedSliderState {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            dragging: false,
            drag_ratio: None,
            track_bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    fn current_bounds_px(&self) -> (f32, f32) {
        let b = self.track_bounds.get();
        (f32::from(b.origin.x), f32::from(b.size.width))
    }
}

impl Focusable for SteppedSliderState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SteppedSliderState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Fluid 120Hz discrete stepped slider with click, drag-to-scrub, step labels, and keyboard arrows.
#[derive(IntoElement)]
pub struct SteppedSlider {
    id: ElementId,
    state: Entity<SteppedSliderState>,
    steps: Vec<SteppedSliderStep>,
    selected_idx: usize,
    disabled: bool,
    pal: Palette,
    on_change: Rc<dyn Fn(usize, &mut Window, &mut App) + 'static>,
}

impl SteppedSlider {
    pub fn new(
        id: impl Into<ElementId>,
        state: &Entity<SteppedSliderState>,
        steps: Vec<SteppedSliderStep>,
        selected_idx: usize,
        pal: Palette,
        on_change: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            state: state.clone(),
            steps,
            selected_idx,
            disabled: false,
            pal,
            on_change: Rc::new(on_change),
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for SteppedSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pal = self.pal;
        let step_count = self.steps.len();
        let selected_idx = if step_count == 0 {
            0
        } else {
            self.selected_idx.min(step_count - 1)
        };
        let (is_dragging, drag_ratio, focus_handle, bounds_cell) = {
            let st = self.state.read(cx);
            (
                st.dragging,
                st.drag_ratio,
                st.focus_handle.clone(),
                Rc::clone(&st.track_bounds),
            )
        };
        let is_focused = focus_handle.is_focused(window) && !self.disabled;
        let visual_ratio = if is_dragging {
            drag_ratio.unwrap_or_else(|| step_index_to_ratio(selected_idx, step_count))
        } else {
            step_index_to_ratio(selected_idx, step_count)
        };
        let thumb_r = 16.0f32;
        let track_h = 4.0f32;
        let hit_h = 24.0f32;
        let track_bg = if pal.is_dark {
            pal.white_alpha(0.14)
        } else {
            pal.black_alpha(0.12)
        };
        let fill_color = if self.disabled { pal.muted } else { pal.accent };

        let state_paint = self.state.clone();
        let on_change_paint = Rc::clone(&self.on_change);
        let disabled = self.disabled;
        let bounds_paint = Rc::clone(&bounds_cell);
        let sensor = canvas(
            move |bounds, _, _| {
                bounds_paint.set(bounds);
                bounds
            },
            move |bounds, _, window, _| {
                bounds_cell.set(bounds);
                if disabled {
                    return;
                }
                let st_move = state_paint.clone();
                let cb_move = Rc::clone(&on_change_paint);
                window.on_mouse_event(move |ev: &MouseMoveEvent, _, window, cx| {
                    if !st_move.read(cx).dragging {
                        return;
                    }
                    let (left, width) = st_move.read(cx).current_bounds_px();
                    let ratio = ratio_from_x(f32::from(ev.position.x), left, width);
                    let snapped = snap_ratio_to_step_index(ratio, step_count);
                    st_move.update(cx, |st, cx| {
                        st.drag_ratio = Some(ratio);
                        cx.notify();
                    });
                    if snapped != selected_idx {
                        cb_move(snapped, window, cx);
                    }
                });

                let st_up = state_paint.clone();
                let cb_up = Rc::clone(&on_change_paint);
                window.on_mouse_event(move |ev: &MouseUpEvent, _, window, cx| {
                    if !st_up.read(cx).dragging {
                        return;
                    }
                    let (left, width) = st_up.read(cx).current_bounds_px();
                    let ratio = ratio_from_x(f32::from(ev.position.x), left, width);
                    let snapped = snap_ratio_to_step_index(ratio, step_count);
                    st_up.update(cx, |st, cx| {
                        st.dragging = false;
                        st.drag_ratio = None;
                        cx.notify();
                    });
                    if snapped != selected_idx {
                        cb_up(snapped, window, cx);
                    }
                });
            },
        )
        .absolute()
        .size_full();

        let state_down = self.state.clone();
        let on_change_down = Rc::clone(&self.on_change);
        let state_key = self.state.clone();
        let on_change_key = Rc::clone(&self.on_change);

        let mut tick_layer = div()
            .absolute()
            .left_0()
            .right_0()
            .h(px(track_h))
            .flex()
            .items_center()
            .justify_between();
        for ix in 0..step_count {
            let passed = ix <= selected_idx;
            tick_layer = tick_layer.child(div().size(px(5.0)).rounded_full().bg(if passed {
                fill_color
            } else {
                pal.surface3
            }));
        }

        let thumb = div()
            .absolute()
            .left(relative(visual_ratio.clamp(0.0, 1.0)))
            .ml(px(-thumb_r * 0.5))
            .size(px(thumb_r))
            .rounded_full()
            .bg(pal.white())
            .border_1()
            .border_color(if is_dragging || is_focused {
                pal.accent
            } else {
                pal.border_strong
            })
            .shadow(if is_focused {
                Elevation::focus_halo(pal.accent_ring())
            } else {
                Elevation::control(pal.is_dark)
            });

        let track_area = div()
            .id(self.id)
            .role(Role::Slider)
            .track_focus(&focus_handle)
            .relative()
            .w_full()
            .h(px(hit_h))
            .flex()
            .items_center()
            .when(disabled, |el| el.opacity(0.45))
            .when(!disabled, |el| {
                el.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let (left, width) = state_down.read(cx).current_bounds_px();
                        let ratio = ratio_from_x(f32::from(ev.position.x), left, width);
                        let snapped = snap_ratio_to_step_index(ratio, step_count);
                        state_down.update(cx, |st, cx| {
                            st.dragging = true;
                            st.drag_ratio = Some(ratio);
                            st.focus_handle.focus(window, cx);
                            cx.notify();
                        });
                        if snapped != selected_idx {
                            on_change_down(snapped, window, cx);
                        }
                    })
                    .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                        if let Some(next_idx) =
                            step_index_for_key(selected_idx, step_count, ev.keystroke.key.as_str())
                        {
                            window.prevent_default();
                            cx.stop_propagation();
                            on_change_key(next_idx, window, cx);
                            state_key.update(cx, |_, cx| cx.notify());
                        }
                    })
            })
            .child(sensor)
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(track_h))
                    .rounded_full()
                    .bg(track_bg)
                    .child(
                        div()
                            .h_full()
                            .w(relative(visual_ratio.clamp(0.0, 1.0)))
                            .rounded_full()
                            .bg(fill_color),
                    ),
            )
            .child(tick_layer)
            .child(thumb);

        let mut labels_row = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0));
        for (ix, step) in self.steps.into_iter().enumerate() {
            let active = ix == selected_idx;
            let cb_lbl = Rc::clone(&self.on_change);
            let st_lbl = self.state.clone();
            labels_row = labels_row.child(
                div()
                    .id(step.id)
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(Radius::XS))
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { pal.accent_fg } else { pal.muted })
                    .when(!disabled, |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.text_color(pal.text))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                st_lbl.update(cx, |st, inner_cx| {
                                    st.focus_handle.focus(window, inner_cx);
                                });
                                if ix != selected_idx {
                                    cb_lbl(ix, window, cx);
                                }
                            })
                    })
                    .child(step.label),
            );
        }

        div()
            .w_full()
            .px(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(track_area)
            .child(labels_row)
            .into_any_element()
    }
}

/// Convenience builder returning a [`SteppedSlider`] element.
pub fn stepped_slider(
    id: impl Into<ElementId>,
    state: &Entity<SteppedSliderState>,
    steps: Vec<SteppedSliderStep>,
    selected_idx: usize,
    disabled: bool,
    pal: Palette,
    on_change: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    SteppedSlider::new(id, state, steps, selected_idx, pal, on_change)
        .disabled(disabled)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_and_snapping_math_clamp_and_round_cleanly() {
        assert_eq!(ratio_from_x(50.0, 100.0, 200.0), 0.0);
        assert_eq!(ratio_from_x(200.0, 100.0, 200.0), 0.5);
        assert_eq!(ratio_from_x(350.0, 100.0, 200.0), 1.0);
        assert_eq!(ratio_from_x(10.0, 0.0, 0.0), 0.0);

        // 6 presets (0..=5)
        assert_eq!(snap_ratio_to_step_index(-0.2, 6), 0);
        assert_eq!(snap_ratio_to_step_index(0.0, 6), 0);
        assert_eq!(snap_ratio_to_step_index(0.19, 6), 1);
        assert_eq!(snap_ratio_to_step_index(0.41, 6), 2);
        assert_eq!(snap_ratio_to_step_index(0.81, 6), 4);
        assert_eq!(snap_ratio_to_step_index(1.5, 6), 5);
        assert_eq!(snap_ratio_to_step_index(0.5, 1), 0);

        assert!((step_index_to_ratio(0, 6) - 0.0).abs() < 1e-6);
        assert!((step_index_to_ratio(5, 6) - 1.0).abs() < 1e-6);
        assert!((step_index_to_ratio(2, 5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn keyboard_step_navigation_bounds_indices() {
        assert_eq!(step_index_for_key(0, 6, "left"), None);
        assert_eq!(step_index_for_key(0, 6, "right"), Some(1));
        assert_eq!(step_index_for_key(5, 6, "right"), None);
        assert_eq!(step_index_for_key(5, 6, "left"), Some(4));
        assert_eq!(step_index_for_key(3, 6, "home"), Some(0));
        assert_eq!(step_index_for_key(3, 6, "end"), Some(5));
        assert_eq!(step_index_for_key(0, 6, "home"), None);
        assert_eq!(step_index_for_key(2, 6, "enter"), None);
    }
}
