//! Sticker and consecutive sticker cluster rendering.

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, MouseButton, SharedString, div, px};
use zaly_state::{AppRegistry, actions};

use crate::design::media_bridge::render_sticker_img_interactive;
use crate::design::theme::Palette;

pub(super) fn render_sticker_cluster(run: &[usize], pal: Palette, cx: &mut App) -> AnyElement {
    let (tid, items): (String, Vec<(usize, String, i64, i64)>) = {
        let reg = AppRegistry::get(cx);
        let tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
        let s = reg.chat.read(cx);
        let items = run
            .iter()
            .filter_map(|&k| {
                let m = s.messages.get(k)?;
                if m.hidden && !s.reveal_hidden_msgs {
                    return None;
                }
                let (sid, cat) = m.sticker?;
                let mk = if !m.id.is_empty() {
                    m.id.clone()
                } else if !m.cli_id.is_empty() {
                    m.cli_id.clone()
                } else {
                    m.ts.to_string()
                };
                Some((k, mk, sid, cat))
            })
            .collect();
        (tid, items)
    };
    if items.is_empty() {
        return div().into_any_element();
    }

    let size_px = if items.len() > 1 { 108.0 } else { 132.0 };
    let mut wrap = div().flex().flex_wrap().items_end().gap(px(6.0));
    for (k, mk, sid, cat) in items {
        let inst_key = format!("chat-{tid}-{mk}-{sid}");
        wrap = wrap.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "stk-{k}-{sid}"
                ))))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if cat > 0 {
                        actions::picker::open_sticker_pack_preview(cat, cx);
                    }
                })
                .child(render_sticker_img_interactive(
                    &inst_key, sid, size_px, pal, cx,
                )),
        );
    }
    wrap.into_any_element()
}
