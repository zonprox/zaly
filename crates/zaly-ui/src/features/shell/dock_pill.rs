//! Morphing Dock: 120Hz floating unread pill (`Ctrl/Cmd+B` & `<900px` narrow mode),
//! vertical drag + spring snap, left-edge hover reveal, up-to-4 unread quick-peek stack,
//! and 1:1 preview settings popover.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Render, SharedString, Window, canvas, div, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_domain::model as domain;
use zalo_domain::model::settings::DockRevealMode;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::badge::count_badge;
use crate::design::theme::palette_from_app;
use crate::design::tokens::Elevation;

const PILL_HEIGHT_PX: f32 = 44.0;
const PILL_MIN_RATIO: f32 = 0.06;
const PILL_MAX_RATIO: f32 = 0.90;

/// Clamp the Morphing Dock vertical resting ratio inside safe stage bounds.
#[inline]
pub fn clamp_pill_y_ratio(ratio: f32) -> f32 {
    if !ratio.is_finite() {
        return 0.45;
    }
    ratio.clamp(PILL_MIN_RATIO, PILL_MAX_RATIO)
}

/// Convert a vertical resting ratio into pixel `top` offset inside `stage_height`.
#[inline]
pub fn pill_top_px(ratio: f32, stage_height: f32, pill_height: f32) -> f32 {
    let usable = (stage_height - pill_height - 16.0).max(0.0);
    8.0 + clamp_pill_y_ratio(ratio) * usable
}

/// Compute a normalized vertical ratio from pointer Y inside `stage_top..stage_top+stage_height`.
#[inline]
pub fn y_ratio_from_pointer(
    pointer_y: f32,
    stage_top: f32,
    stage_height: f32,
    pill_height: f32,
) -> f32 {
    let usable = (stage_height - pill_height - 16.0).max(1.0);
    let raw = (pointer_y - stage_top - 8.0 - pill_height * 0.5) / usable;
    clamp_pill_y_ratio(raw)
}

/// Select up to `limit` non-hidden, non-muted unread conversations sorted by recent activity.
pub fn select_quick_peek_threads(threads: &[domain::Thread], limit: usize) -> Vec<domain::Thread> {
    let mut unread: Vec<domain::Thread> = threads
        .iter()
        .filter(|th| !th.hidden && !th.muted && th.unread > 0)
        .cloned()
        .collect();
    unread.sort_by(|a, b| {
        b.unread_mention
            .cmp(&a.unread_mention)
            .then_with(|| b.last_ts.cmp(&a.last_ts))
    });
    unread.truncate(limit);
    unread
}

/// Scoped GPUI entity driving the floating Morphing Dock pill, quick-peek stack, and 1:1 settings popover.
pub struct DockPillView {
    dragging: bool,
    drag_moved: bool,
    drag_start_y: f32,
    drag_y_ratio: Option<f32>,
    pub(super) settings_open: bool,
    pub(super) edge_hovered: bool,
    pub(super) pill_hovered: bool,
    pub(super) peek_hovered: bool,
    peek_close_seq: u64,
    stage_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl DockPillView {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            dragging: false,
            drag_moved: false,
            drag_start_y: 0.0,
            drag_y_ratio: None,
            settings_open: false,
            edge_hovered: false,
            pill_hovered: false,
            peek_hovered: false,
            peek_close_seq: 0,
            stage_bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }

    #[inline]
    pub fn has_open_popover(&self) -> bool {
        self.settings_open
    }

    #[inline]
    pub(super) fn any_hovered(&self) -> bool {
        self.edge_hovered || self.pill_hovered || self.peek_hovered
    }

    pub fn close_transient_popovers(&mut self, cx: &mut Context<Self>) {
        if self.settings_open || self.any_hovered() {
            self.settings_open = false;
            self.edge_hovered = false;
            self.pill_hovered = false;
            self.peek_hovered = false;
            self.peek_close_seq = self.peek_close_seq.wrapping_add(1);
            cx.notify();
        }
    }

    pub(super) fn cancel_peek_close(&mut self) {
        self.peek_close_seq = self.peek_close_seq.wrapping_add(1);
    }

    pub(super) fn schedule_peek_close(&mut self, cx: &mut Context<Self>) {
        self.peek_close_seq = self.peek_close_seq.wrapping_add(1);
        let seq = self.peek_close_seq;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.peek_close_seq == seq && !this.any_hovered() && !this.settings_open {
                    actions::appearance::set_dock_peek_open(false, cx);
                }
            });
        })
        .detach();
    }

    fn stage_metrics(&self) -> (f32, f32) {
        let b = self.stage_bounds.get();
        let top = f32::from(b.origin.y);
        let h = f32::from(b.size.height).max(240.0);
        (top, h)
    }
}

impl Render for DockPillView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::cloned(cx);
        let (
            logged_in,
            app_locked,
            is_compact,
            compact_sidebar_open,
            sidebar_collapsed,
            reveal_mode,
            persisted_ratio,
            peek_open,
            total_unread,
            peek_threads,
            lang,
        ) = {
            let sess = reg.session.read(cx);
            let ov = reg.overlay.read(cx);
            let conv = reg.conversation.read(cx);
            (
                sess.logged_in,
                sess.app_locked,
                ov.compact_layout,
                ov.compact_sidebar_open,
                ov.sidebar_collapsed,
                ov.dock_reveal_mode,
                ov.dock_pill_y_ratio,
                ov.dock_peek_open,
                conv.unread_total(),
                select_quick_peek_threads(&conv.threads, 4),
                reg.lang(cx),
            )
        };

        let show_pill =
            logged_in && !app_locked && !compact_sidebar_open && (sidebar_collapsed || is_compact);
        if !show_pill {
            return div().into_any_element();
        }

        let pal = palette_from_app(cx);
        let stage_h = (f32::from(window.viewport_size().height) - 24.0).max(240.0);
        let active_ratio = self.drag_y_ratio.unwrap_or(persisted_ratio);
        let top_px = pill_top_px(active_ratio, stage_h, PILL_HEIGHT_PX);

        let bounds_cell = Rc::clone(&self.stage_bounds);
        let bounds_paint = Rc::clone(&self.stage_bounds);
        let ent_move = cx.entity().clone();
        let ent_up = cx.entity().clone();
        let stage_sensor = canvas(
            move |bounds, _, _| {
                bounds_paint.set(bounds);
                bounds
            },
            move |bounds, _, window, _| {
                bounds_cell.set(bounds);
                let em = ent_move.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, _, _, cx| {
                    if !em.read(cx).dragging {
                        return;
                    }
                    let pointer_y = f32::from(ev.position.y);
                    em.update(cx, |this, cx| {
                        let (s_top, s_h) = this.stage_metrics();
                        if (pointer_y - this.drag_start_y).abs() > 4.0 {
                            this.drag_moved = true;
                        }
                        if this.drag_moved {
                            this.drag_y_ratio =
                                Some(y_ratio_from_pointer(pointer_y, s_top, s_h, PILL_HEIGHT_PX));
                            cx.notify();
                        }
                    });
                });
                let eu = ent_up.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, _, _, cx| {
                    if !eu.read(cx).dragging {
                        return;
                    }
                    let pointer_y = f32::from(ev.position.y);
                    let final_ratio = eu.update(cx, |this, cx| {
                        let ratio = if this.drag_moved {
                            let (s_top, s_h) = this.stage_metrics();
                            Some(y_ratio_from_pointer(pointer_y, s_top, s_h, PILL_HEIGHT_PX))
                        } else {
                            None
                        };
                        this.dragging = false;
                        this.drag_y_ratio = None;
                        cx.notify();
                        ratio
                    });
                    if let Some(ratio) = final_ratio {
                        actions::appearance::set_dock_pill_y_ratio(ratio, cx);
                    }
                });
            },
        )
        .absolute()
        .size_full();

        let unread_badge = if total_unread > 0 {
            Some(count_badge(
                if total_unread > 99 {
                    "99+".to_string()
                } else {
                    total_unread.to_string()
                },
                pal.badge,
                pal.white(),
                true,
            ))
        } else {
            None
        };

        let ent_down = cx.entity().clone();
        let ent_click = cx.entity().clone();
        let ent_rclick = cx.entity().clone();
        let ent_hover = cx.entity().clone();
        let shortcut_hint = if cfg!(target_os = "macos") {
            "⌘B"
        } else {
            "Ctrl+B"
        };
        let pill_tip: SharedString = if lang.is_en() {
            format!("Toggle sidebar ({shortcut_hint}) · Drag vertically · Right-click for options")
                .into()
        } else {
            format!("Bật/tắt thanh bên ({shortcut_hint}) · Kéo lên/xuống · Chuột phải để tuỳ chỉnh")
                .into()
        };

        let pill_btn = div()
            .id("morphing-dock-pill")
            .role(Role::Button)
            .aria_label(pill_tip.clone())
            .absolute()
            .left(px(8.0))
            .top(px(top_px))
            .h(px(PILL_HEIGHT_PX))
            .px(px(10.0))
            .rounded_full()
            .bg(pal.glass)
            .border_1()
            .border_color(if self.dragging || peek_open || self.settings_open {
                pal.accent_border_strong()
            } else {
                pal.border_strong
            })
            .shadow(Elevation::popover(pal.is_dark))
            .occlude()
            .flex()
            .items_center()
            .gap(px(6.0))
            .cursor(if self.dragging {
                gpui::CursorStyle::ClosedHand
            } else {
                gpui::CursorStyle::PointingHand
            })
            .hover(move |s| s.bg(pal.surface2))
            .tooltip(move |w, cx| Tooltip::new(pill_tip.clone()).build(w, cx))
            .on_hover(move |hovered, _, cx| {
                let is_h = *hovered;
                ent_hover.update(cx, |this, cx| {
                    this.pill_hovered = is_h;
                    if is_h {
                        this.cancel_peek_close();
                        actions::appearance::set_dock_peek_open(true, cx);
                    } else if !this.any_hovered() {
                        this.schedule_peek_close(cx);
                    }
                });
            })
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let start_y = f32::from(ev.position.y);
                ent_down.update(cx, |this, cx| {
                    this.dragging = true;
                    this.drag_moved = false;
                    this.drag_start_y = start_y;
                    cx.notify();
                });
            })
            .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                cx.stop_propagation();
                ent_rclick.update(cx, |this, cx| {
                    this.settings_open = !this.settings_open;
                    cx.notify();
                });
                actions::appearance::set_dock_peek_open(true, cx);
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let was_dragged = ent_click.update(cx, |this, _| {
                    let moved = this.drag_moved;
                    this.drag_moved = false;
                    moved
                });
                if was_dragged {
                    return;
                }
                actions::appearance::set_dock_peek_open(false, cx);
                if is_compact {
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.compact_sidebar_open = !o.compact_sidebar_open;
                        if o.compact_sidebar_open {
                            o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
                        }
                        cx.notify();
                    });
                } else if reveal_mode == DockRevealMode::Click {
                    actions::appearance::set_dock_collapsed(false, cx);
                } else {
                    actions::appearance::set_dock_peek_open(!peek_open, cx);
                }
            })
            .child(icon(IconKind::SidebarLeft, 15.0, pal.accent_fg))
            .when_some(unread_badge, |d, b| d.child(b));

        let edge_strip: Option<AnyElement> =
            (reveal_mode == DockRevealMode::HoverEdge).then(|| {
                let ent_edge = cx.entity().clone();
                div()
                    .id("morphing-dock-hover-edge")
                    .absolute()
                    .left_0()
                    .top(px(20.0))
                    .bottom(px(20.0))
                    .w(px(10.0))
                    .on_hover(move |hovered, _, cx| {
                        let is_h = *hovered;
                        ent_edge.update(cx, |this, cx| {
                            this.edge_hovered = is_h;
                            if is_h {
                                this.cancel_peek_close();
                                actions::appearance::set_dock_peek_open(true, cx);
                            } else if !this.any_hovered() {
                                this.schedule_peek_close(cx);
                            }
                        });
                    })
                    .into_any_element()
            });

        let popover_top = top_px.clamp(12.0, (stage_h - 260.0).max(12.0));
        let peek_el: Option<AnyElement> = peek_open.then(|| {
            let mut pop_row = div()
                .absolute()
                .left(px(72.0))
                .top(px(popover_top))
                .flex()
                .items_start()
                .gap(px(8.0))
                .child(self.render_peek_stack(
                    &peek_threads,
                    total_unread,
                    is_compact,
                    pal,
                    lang,
                    cx,
                ));
            if self.settings_open {
                pop_row = pop_row.child(self.render_settings_popover(
                    reveal_mode,
                    is_compact,
                    pal,
                    lang,
                    cx,
                ));
            }
            pop_row.into_any_element()
        });

        let settings_only_el: Option<AnyElement> = (!peek_open && self.settings_open).then(|| {
            div()
                .absolute()
                .left(px(72.0))
                .top(px(popover_top))
                .child(self.render_settings_popover(reveal_mode, is_compact, pal, lang, cx))
                .into_any_element()
        });

        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .child(stage_sensor)
            .when_some(edge_strip, |d, el| d.child(el))
            .child(pill_btn)
            .when_some(peek_el, |d, el| d.child(el))
            .when_some(settings_only_el, |d, el| d.child(el))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_y_ratio_and_pixel_mapping_stay_within_bounds() {
        assert_eq!(clamp_pill_y_ratio(f32::NAN), 0.45);
        assert_eq!(clamp_pill_y_ratio(-1.0), PILL_MIN_RATIO);
        assert_eq!(clamp_pill_y_ratio(2.0), PILL_MAX_RATIO);

        let top_min = pill_top_px(0.0, 600.0, 44.0);
        let top_max = pill_top_px(1.0, 600.0, 44.0);
        assert!(top_min >= 8.0);
        assert!(top_max <= 600.0 - 44.0);
        assert!(top_max > top_min);

        let r_mid = y_ratio_from_pointer(300.0, 0.0, 600.0, 44.0);
        assert!((r_mid - 0.5).abs() < 0.08);
    }

    #[test]
    fn quick_peek_selects_up_to_four_non_hidden_non_muted_unread_threads() {
        let threads = vec![
            domain::Thread {
                id: "muted".into(),
                unread: 5,
                muted: true,
                last_ts: 900,
                ..Default::default()
            },
            domain::Thread {
                id: "hidden".into(),
                unread: 4,
                hidden: true,
                last_ts: 950,
                ..Default::default()
            },
            domain::Thread {
                id: "t1".into(),
                unread: 2,
                last_ts: 100,
                ..Default::default()
            },
            domain::Thread {
                id: "t2".into(),
                unread: 1,
                unread_mention: true,
                last_ts: 50,
                ..Default::default()
            },
            domain::Thread {
                id: "t3".into(),
                unread: 3,
                last_ts: 300,
                ..Default::default()
            },
            domain::Thread {
                id: "t4".into(),
                unread: 1,
                last_ts: 200,
                ..Default::default()
            },
            domain::Thread {
                id: "t5".into(),
                unread: 1,
                last_ts: 150,
                ..Default::default()
            },
        ];

        let picked = select_quick_peek_threads(&threads, 4);
        assert_eq!(picked.len(), 4);
        // Unread mention prioritized first, then newest last_ts.
        assert_eq!(picked[0].id, "t2");
        assert_eq!(picked[1].id, "t3");
        assert_eq!(picked[2].id, "t4");
        assert_eq!(picked[3].id, "t5");
    }
}
