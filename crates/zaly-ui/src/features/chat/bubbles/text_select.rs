//! Per-message `TextViewState` tracking and right-click partial selection snapshots.

use std::collections::{HashMap, HashSet};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, Entity, EntityId, Global, Hsla, Pixels, WeakEntity, Window, div, px,
};
use gpui_component::text::{TextView, TextViewState};

use crate::design::theme::Palette;

#[derive(Default)]
pub(crate) struct BubbleTextSelectionGlobal {
    by_msg: HashMap<usize, Vec<WeakEntity<TextViewState>>>,
    owner_msg: HashMap<EntityId, usize>,
    active_render_msg_idx: Option<usize>,
    snapshot_on_rclick: Option<(usize, String)>,
}

impl Global for BubbleTextSelectionGlobal {}

pub(super) struct TrackedHtmlTextProps<'a> {
    pub msg_idx: Option<usize>,
    pub id: ElementId,
    pub html: &'a str,
    pub font_px: f32,
    pub line_h: Pixels,
    pub color: Hsla,
    pub pal: Palette,
}

pub(super) fn set_active_render_msg_idx(msg_idx: Option<usize>, cx: &mut App) {
    cx.default_global::<BubbleTextSelectionGlobal>()
        .active_render_msg_idx = msg_idx;
}

fn register_msg_text_state(msg_idx: usize, state: &Entity<TextViewState>, cx: &mut App) {
    let eid = state.entity_id();
    let weak = state.downgrade();
    let g = cx.default_global::<BubbleTextSelectionGlobal>();

    if let Some(prev_idx) = g.owner_msg.insert(eid, msg_idx)
        && prev_idx != msg_idx
        && let Some(prev_list) = g.by_msg.get_mut(&prev_idx)
    {
        prev_list.retain(|w| w.entity_id() != eid && w.upgrade().is_some());
        if prev_list.is_empty() {
            g.by_msg.remove(&prev_idx);
        }
    }

    let list = g.by_msg.entry(msg_idx).or_default();
    list.retain(|w| w.upgrade().is_some());
    if !list.iter().any(|w| w.entity_id() == eid) {
        list.push(weak);
    }

    if g.owner_msg.len() > 1024 {
        let mut live_ids = HashSet::new();
        g.by_msg.retain(|_, states| {
            states.retain(|w| w.upgrade().is_some());
            for w in states.iter() {
                live_ids.insert(w.entity_id());
            }
            !states.is_empty()
        });
        g.owner_msg.retain(|id, _| live_ids.contains(id));
    }
}

/// Render selectable HTML inside a keyed `TextViewState` registered for `msg_idx`.
pub(super) fn render_tracked_html_text(
    props: TrackedHtmlTextProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> TextView {
    let html_owned = props.html.to_string();
    let state = window.use_keyed_state(props.id, cx, |_, cx| TextViewState::html(&html_owned, cx));
    state.update(cx, |s, cx| {
        s.set_text(&html_owned, cx);
    });
    let resolved_idx = props.msg_idx.or_else(|| {
        cx.try_global::<BubbleTextSelectionGlobal>()
            .and_then(|g| g.active_render_msg_idx)
    });
    if let Some(msg_idx) = resolved_idx {
        register_msg_text_state(msg_idx, &state, cx);
    }
    TextView::new(&state)
        .selectable(true)
        .text_size(props.pal.fs(props.font_px))
        .line_height(props.line_h)
        .text_color(props.color)
}

pub(super) fn estimate_text_span_px(
    text: &str,
    font_px: f32,
    max_inner_w: f32,
    pad_px: f32,
    min_w: f32,
) -> f32 {
    let mut units = 0.0f32;
    for ch in text.chars() {
        units += match ch {
            ' ' | 'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' => {
                0.36
            }
            'm' | 'w' | 'M' | 'W' => 0.90,
            c if c.is_uppercase() => 0.74,
            c if !c.is_ascii() && (c as u32) > 0x2000 => 1.05,
            _ => 0.59,
        };
    }
    let cap = max_inner_w.clamp(120.0, 514.0);
    (units * font_px + pad_px).clamp(min_w, cap)
}

pub(super) fn escape_html_plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn render_tracked_plain_box(
    fit_w: f32,
    props: TrackedHtmlTextProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let escaped = escape_html_plain(props.html);
    div()
        .w(px(fit_w))
        .max_w_full()
        .min_w(px(0.0))
        .child(render_tracked_html_text(
            TrackedHtmlTextProps {
                html: &escaped,
                ..props
            },
            window,
            cx,
        ))
        .into_any_element()
}

pub(crate) fn join_non_empty_selections<I>(segments: I) -> Option<String>
where
    I: IntoIterator<Item = String>,
{
    let non_empty: Vec<String> = segments
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect();
    if non_empty.is_empty() {
        None
    } else {
        Some(non_empty.join("\n"))
    }
}

/// Snapshot any active partial selection inside `msg_idx` before right-click focus/menu changes.
pub(super) fn snapshot_selected_text_for_msg(msg_idx: usize, cx: &mut App) -> Option<String> {
    let live_states: Vec<Entity<TextViewState>> = {
        let g = cx.default_global::<BubbleTextSelectionGlobal>();
        let Some(list) = g.by_msg.get_mut(&msg_idx) else {
            g.snapshot_on_rclick = None;
            return None;
        };
        list.retain(|w| w.upgrade().is_some());
        list.iter().filter_map(|w| w.upgrade()).collect()
    };

    let joined = join_non_empty_selections(
        live_states
            .into_iter()
            .map(|st| st.read(cx).selected_text()),
    );
    let g = cx.default_global::<BubbleTextSelectionGlobal>();
    g.snapshot_on_rclick = joined.as_ref().map(|s| (msg_idx, s.clone()));
    joined
}

/// Read the latest right-click selection snapshot if it belongs to `msg_idx`.
pub(crate) fn current_selected_text_snapshot(msg_idx: usize, cx: &App) -> Option<String> {
    cx.try_global::<BubbleTextSelectionGlobal>()
        .and_then(|g| g.snapshot_on_rclick.as_ref())
        .filter(|(idx, s)| *idx == msg_idx && !s.trim().is_empty())
        .map(|(_, s)| s.clone())
}

/// Clear any cached right-click selection snapshot (called when popovers close).
pub(crate) fn clear_selected_text_snapshot(cx: &mut App) {
    if cx.has_global::<BubbleTextSelectionGlobal>() {
        cx.global_mut::<BubbleTextSelectionGlobal>()
            .snapshot_on_rclick = None;
    }
}

#[cfg(test)]
mod tests {
    use super::join_non_empty_selections;

    #[test]
    fn join_non_empty_selections_skips_blank_runs_and_preserves_partial_text() {
        assert_eq!(join_non_empty_selections(Vec::<String>::new()), None);
        assert_eq!(
            join_non_empty_selections(vec!["".into(), "   \n ".into()]),
            None
        );
        assert_eq!(
            join_non_empty_selections(
                vec!["first line".into(), "  ".into(), "second line".into(),]
            ),
            Some("first line\nsecond line".into())
        );
    }
}
