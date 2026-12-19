//! Emoji, GIF, Sticker picker, Sticker Store, greeting sticker, and Sticker Send actions.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat::reload_chat_keep_scroll;
use crate::actions::toast_async_if_guard;
use crate::runtime::spawn_bg;
use crate::stores::types::{ActiveModal, PickerTarget};

pub const MAIN_PACK_LIMIT: usize = 12;

fn sync_picker_packs(reg: &AppRegistry, cx: &mut App) {
    let merged = reg.picker.read(cx).downloaded_packs(&reg.engine);
    reg.picker.update(cx, |p, cx| {
        p.sticker_packs = merged;
        cx.notify();
    });
}

pub fn open_picker(tab: usize, cx: &mut App) {
    open_picker_for(PickerTarget::MainComposer, tab, cx);
}

pub fn open_picker_for(target: PickerTarget, tab: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let need_load = reg.picker.update(cx, |p, cx| {
        if p.sticker_open && p.pick_tab == tab && p.target == target {
            p.sticker_open = false;
            cx.notify();
            return false;
        }
        p.sticker_open = true;
        p.target = target;
        p.pick_tab = tab;
        cx.notify();
        true
    });
    if !need_load {
        return;
    }
    match tab {
        0 => open_stickers(cx),
        1 => load_emoji(cx),
        2 => {
            let empty_gifs = reg.picker.read(cx).gif_items.is_empty();
            if empty_gifs {
                let kw = reg.picker.read(cx).sticker_kw.clone();
                load_gifs(kw, cx);
            }
        }
        _ => {}
    }
}

pub fn load_emoji(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || !reg.picker.read(cx).emoji_entries.is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let pack = spawn_bg(async move { engine.stickers().emoji_pack().await })
            .await
            .unwrap_or_default();
        if pack.entries.is_empty() {
            return;
        }
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.picker.update(cx, |p, cx| {
                p.prime_reaction_positions(&pack.entries);
                p.emoji_entries = pack.entries;
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn load_gifs(kw: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let q = kw.trim().to_string();
    let search_gen = reg.picker.update(cx, |p, cx| {
        p.gif_loading = true;
        p.gif_err.clear();
        p.gif_search_gen = p.gif_search_gen.wrapping_add(1);
        cx.notify();
        p.gif_search_gen
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            if q.is_empty() {
                engine.stickers().gif_trending().await
            } else {
                engine.stickers().gif_search(&q).await
            }
        })
        .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.picker.update(cx, |p, cx| {
                if p.gif_search_gen != search_gen {
                    return;
                }
                p.gif_loading = false;
                match res {
                    Ok(Ok(items)) => p.gif_items = items,
                    Ok(Err(e)) => p.gif_err = e,
                    Err(e) => p.gif_err = e.to_string(),
                }
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn send_gif_now(item: domain::GifItem, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !crate::actions::chat_send::ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move { engine.stickers().send_gif(&tid_bg, &item).await }).await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx))
                        && reg.conversation.read(cx).active.as_deref() == Some(tid.as_str())
                    {
                        reload_chat_keep_scroll(tid, cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn open_stickers(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let already_loaded = !reg.picker.read(cx).sticker_store_packs.is_empty();
    if already_loaded {
        sync_picker_packs(&reg, cx);
        let top_cats: Vec<i64> = reg
            .picker
            .read(cx)
            .sticker_packs
            .iter()
            .take(MAIN_PACK_LIMIT)
            .map(|p| p.id)
            .filter(|&id| id > 0)
            .collect();
        for cat in top_cats {
            load_pack_stickers_async(cat, cx);
        }
        return;
    }

    let guard = reg.session_guard(cx);
    reg.picker.update(cx, |p, cx| {
        p.sticker_loading = true;
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            let owned = engine.stickers().my_sticker_packs().await;
            let store = engine.stickers().sticker_store().await;
            (owned, store)
        })
        .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            if let Ok((owned, store_packs)) = res {
                reg.picker.update(cx, |p, cx| {
                    p.owned_packs = owned;
                    p.sticker_store_packs = store_packs;
                    p.sticker_loading = false;
                    cx.notify();
                });
                sync_picker_packs(&reg, cx);
                let cats: Vec<i64> = reg
                    .picker
                    .read(cx)
                    .sticker_packs
                    .iter()
                    .take(MAIN_PACK_LIMIT)
                    .map(|p| p.id)
                    .filter(|&id| id > 0)
                    .collect();
                for cat in cats {
                    load_pack_stickers_async(cat, cx);
                }
            } else {
                reg.picker.update(cx, |p, cx| {
                    p.sticker_loading = false;
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

pub fn load_pack_stickers_async(cat: i64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || cat <= 0 {
        return;
    }
    let already = {
        let p = reg.picker.read(cx);
        p.sticker_pack_hits.contains_key(&cat) || p.sticker_pack_loading.contains(&cat)
    };
    if already {
        return;
    }
    let lock = reg.picker.update(cx, |p, cx| {
        p.sticker_pack_loading.push(cat);
        cx.notify();
        p.pack_inflight_lock(cat)
    });
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            let _permit = lock.lock().await;
            engine.stickers().pack_stickers(cat).await
        })
        .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.picker.update(cx, |p, cx| {
                p.sticker_pack_loading.retain(|&x| x != cat);
                if let Ok(Ok(hits)) = res {
                    p.sticker_pack_hits.insert(cat, hits);
                }
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn load_pack(cat: i64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.picker.update(cx, |p, cx| {
        p.sticker_cat = cat;
        cx.notify();
    });
    load_pack_stickers_async(cat, cx);
}

pub fn toggle_saved_pack(pack: domain::StickerPack, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || pack.id <= 0 {
        return;
    }
    let lang = reg.lang(cx);
    let already_saved = reg
        .picker
        .read(cx)
        .saved_packs
        .iter()
        .any(|p| p.id == pack.id);
    if already_saved {
        reg.picker.update(cx, |p, _| {
            p.saved_packs.retain(|x| x.id != pack.id);
        });
        let engine = Arc::clone(&reg.engine);
        let pack_id = pack.id;
        spawn_bg(async move {
            let _ = engine.stickers().unsave_pack(pack_id);
        });
    } else {
        reg.picker.update(cx, |p, _| {
            p.saved_packs.insert(0, pack.clone());
        });
        let engine = Arc::clone(&reg.engine);
        spawn_bg(async move {
            let _ = engine.stickers().save_pack(&pack);
        });
    }
    sync_picker_packs(&reg, cx);
    let msg = if already_saved {
        t(lang, "Đã xoá bộ sticker", "Sticker pack removed")
    } else {
        t(lang, "Đã thêm bộ sticker", "Sticker pack added")
    };
    reg.show_toast(msg, false, cx);
}

pub fn remove_sticker_pack(pack_id: i64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if pack_id <= 0 {
        return;
    }
    reg.picker.update(cx, |p, _| {
        p.saved_packs.retain(|x| x.id != pack_id);
    });
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = engine.stickers().unsave_pack(pack_id);
    });
    sync_picker_packs(&reg, cx);
}

pub fn reorder_sticker_packs(from_idx: usize, to_idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let updated = reg.picker.update(cx, |p, _| {
        if from_idx >= p.saved_packs.len() || to_idx >= p.saved_packs.len() || from_idx == to_idx {
            return None;
        }
        let item = p.saved_packs.remove(from_idx);
        p.saved_packs.insert(to_idx, item);
        Some(p.saved_packs.clone())
    });
    if let Some(packs) = updated {
        let engine = Arc::clone(&reg.engine);
        spawn_bg(async move {
            let _ = engine.stickers().reorder_saved_packs(&packs);
        });
        sync_picker_packs(&reg, cx);
    }
}

pub fn note_sticker_recent(hit: &domain::StickerHit, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let hit_id = hit.id;
    let cat_id = hit.cat_id;
    let kind = hit.kind;
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let Ok(next) = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                if engine.current_session_gen() == guard.session_gen {
                    Some(engine.stickers().note_recent(hit_id, cat_id, kind))
                } else {
                    None
                }
            })
            .await
            .ok()
            .flatten()
        })
        .await
        else {
            return;
        };
        if let Some(next_list) = next {
            cx.update(|cx| {
                if !guard.is_valid(reg.session.read(cx)) {
                    return;
                }
                reg.picker.update(cx, |p, cx| {
                    p.sticker_recent = next_list;
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

pub fn picker_open_pack(cat_id: i64, from_store: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.picker.update(cx, |p, cx| {
        p.pick_pack_view = Some(cat_id);
        p.pick_pack_from_store = from_store;
        cx.notify();
    });
    load_pack_stickers_async(cat_id, cx);
}

pub fn picker_back_from_pack(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.picker.update(cx, |p, cx| {
        p.pick_pack_view = None;
        p.pick_store_view = p.pick_pack_from_store;
        p.pick_pack_from_store = false;
        cx.notify();
    });
}

pub fn picker_back_to_main(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.picker.update(cx, |p, cx| {
        p.pick_pack_view = None;
        p.pick_store_view = false;
        p.pick_pack_from_store = false;
        cx.notify();
    });
}

pub fn picker_open_store(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.picker.update(cx, |p, cx| {
        p.pick_store_view = true;
        p.pick_pack_view = None;
        cx.notify();
    });
    open_stickers(cx);
}

pub fn run_sticker_search(kw: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let q = kw.trim().to_string();
    let search_gen = reg.picker.update(cx, |p, cx| {
        p.sticker_kw = kw;
        p.sticker_search_gen = p.sticker_search_gen.wrapping_add(1);
        p.sticker_search_err.clear();
        if q.is_empty() {
            p.sticker_hits.clear();
            p.sticker_searching = false;
        } else {
            p.sticker_searching = true;
        }
        cx.notify();
        p.sticker_search_gen
    });
    if q.is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.stickers().search_stickers(&q).await }).await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.picker.update(cx, |p, cx| {
                if p.sticker_search_gen != search_gen {
                    return;
                }
                p.sticker_searching = false;
                match res {
                    Ok(Ok(hits)) => p.sticker_hits = hits,
                    Ok(Err(e)) => p.sticker_search_err = e,
                    Err(e) => p.sticker_search_err = e.to_string(),
                }
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn open_sticker_pack_preview(cat_id: i64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if cat_id <= 0 {
        return;
    }
    let detail = reg
        .picker
        .read(cx)
        .sticker_packs
        .iter()
        .chain(reg.picker.read(cx).sticker_store_packs.iter())
        .find(|p| p.id == cat_id)
        .cloned();
    reg.picker.update(cx, |p, _| {
        p.sticker_preview_detail = detail;
    });
    reg.overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::StickerPreview(cat_id));
        cx.notify();
    });
    load_pack_stickers_async(cat_id, cx);
}

pub fn send_sticker_now(hit: domain::StickerHit, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    send_sticker_to_thread(tid, hit, cx);
}

pub fn send_sticker_to_thread(tid: String, hit: domain::StickerHit, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || tid.trim().is_empty() {
        return;
    }
    if !crate::actions::chat_send::ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    note_sticker_recent(&hit, cx);
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            engine
                .stickers()
                .send_sticker(&tid_bg, hit.id, hit.cat_id, hit.kind)
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx))
                        && reg.conversation.read(cx).active.as_deref() == Some(tid.as_str())
                    {
                        reload_chat_keep_scroll(tid, cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn load_greeting_stickers(cat_id: i64, cx: &mut App) -> Vec<domain::StickerHit> {
    let reg = AppRegistry::cloned(cx);
    let mut out = Vec::new();
    let (spawn_hello, spawn_pack) = reg.picker.update(cx, |p, _| {
        if let Some(h) = &p.greeting_hello {
            out.extend(h.iter().cloned());
        }
        if cat_id > 0
            && let Some(pk) = p.greeting_packs.get(&cat_id)
        {
            out.extend(pk.iter().cloned());
        }
        let sh = p.greeting_hello.is_none() && !p.greeting_hello_inflight;
        if sh {
            p.greeting_hello_inflight = true;
        }
        let sp = cat_id > 0
            && !p.greeting_packs.contains_key(&cat_id)
            && p.greeting_packs_inflight.insert(cat_id);
        (sh, sp)
    });

    if (spawn_hello || spawn_pack) && reg.logged_in(cx) {
        let guard = reg.session_guard(cx);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let engine = Arc::clone(&reg.engine);
            let res = spawn_bg(async move {
                let h = if spawn_hello {
                    Some(engine.stickers().greeting_stickers().await)
                } else {
                    None
                };
                let p = if spawn_pack {
                    Some(
                        engine
                            .stickers()
                            .pack_stickers(cat_id)
                            .await
                            .unwrap_or_default(),
                    )
                } else {
                    None
                };
                (h, p)
            })
            .await;
            cx.update(|cx| {
                reg.picker.update(cx, |p, cx| {
                    if spawn_hello {
                        p.greeting_hello_inflight = false;
                    }
                    if spawn_pack {
                        p.greeting_packs_inflight.remove(&cat_id);
                    }
                    if guard.is_valid(reg.session.read(cx))
                        && let Ok((h_opt, p_opt)) = res
                    {
                        if let Some(h) = h_opt {
                            p.greeting_hello = Some(h);
                        }
                        if let Some(pk) = p_opt {
                            p.greeting_packs.insert(cat_id, pk);
                        }
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    let mut seen = HashSet::new();
    out.retain(|s| seen.insert(s.id));
    out
}

pub fn suggest_stickers_debounced(
    kw: String,
    delay_ms: u64,
    on_done: impl FnOnce(Vec<domain::StickerHit>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let guard = reg.session_guard(cx);
    let seq = reg.picker.update(cx, |p, _| {
        p.sticker_suggest_seq = p.sticker_suggest_seq.wrapping_add(1);
        p.sticker_suggest_seq
    });
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(crate::actions::sleep_ms_bg(delay_ms)).await;
        let still_current = cx.update(|cx| {
            let s = reg.session.read(cx);
            guard.is_valid(s) && !s.app_locked && reg.picker.read(cx).sticker_suggest_seq == seq
        });
        if !still_current {
            return;
        }
        let hits = spawn_bg(async move { engine.stickers().suggest_stickers(&kw).await })
            .await
            .unwrap_or_default();
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if guard.is_valid(s) && !s.app_locked && reg.picker.read(cx).sticker_suggest_seq == seq
            {
                on_done(hits, cx);
            }
        });
    })
    .detach();
}
