//! Account storage summary and cache-cleanup actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::runtime::spawn_bg;

pub fn load_storage_summary(
    on_done: impl FnOnce(Option<domain::AccountStorageSummary>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.media().storage_summary())
                .await
                .ok()
        })
        .await
        .ok()
        .flatten();
        cx.update(|cx| {
            let valid_res = if guard.is_valid(reg.session.read(cx)) {
                res
            } else {
                None
            };
            on_done(valid_res, cx);
        });
    })
    .detach();
}

pub fn clear_account_storage(
    tids: Vec<String>,
    scope: String,
    clear_thumbs: bool,
    clear_legacy: bool,
    on_done: impl FnOnce(Option<(usize, u64)>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine
                    .media()
                    .clear_account_storage(&tids, &scope, clear_thumbs, clear_legacy)
            })
            .await
            .ok()
        })
        .await
        .ok()
        .flatten();
        cx.update(|cx| {
            let out = if guard.is_valid(reg.session.read(cx)) {
                if clear_thumbs {
                    crate::media_cache::MediaCache::clear_on_app(cx);
                }
                reg.chat.update(cx, |c, cx| {
                    c.saved_files
                        .retain(|_, p| !p.trim().is_empty() && std::path::Path::new(p).exists());
                    cx.notify();
                });
                res
            } else {
                None
            };
            on_done(out, cx);
        });
    })
    .detach();
}
