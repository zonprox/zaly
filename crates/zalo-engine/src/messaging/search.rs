//! Local FTS5 search and global message filtering (`mentions` / `reactions`).

use zalo_domain::model::message::{ChatSearchFilter, Message, SearchHit};
use zalo_domain::ports::storage::SearchRepository;

use crate::context::EngineContext;
use crate::wire_mappers::message::message_from_search_row;

pub(crate) async fn search_messages(
    ctx: &EngineContext,
    tid: Option<&str>,
    query: &str,
    limit: usize,
) -> Vec<SearchHit> {
    let db = ctx.db.clone();
    let tid = tid.map(str::to_string);
    let q = query.to_string();
    tokio::task::spawn_blocking(move || {
        db.search_message_hits(tid.as_deref(), &q, limit)
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

pub(crate) async fn search_messages_filtered(
    ctx: &EngineContext,
    tid: &str,
    query: &str,
    filter: &ChatSearchFilter,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let db = ctx.db.clone();
    let tid = tid.to_string();
    let q = query.to_string();
    let filter = filter.clone();
    tokio::task::spawn_blocking(move || {
        SearchRepository::search_messages_filtered(&db, &tid, &q, &filter, limit)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("filtered search join: {e}"))?
}

pub(crate) async fn list_thread_senders(ctx: &EngineContext, tid: &str) -> Vec<(String, String)> {
    let db = ctx.db.clone();
    let tid = tid.to_string();
    tokio::task::spawn_blocking(move || SearchRepository::list_thread_senders(&db, &tid))
        .await
        .unwrap_or_default()
}

pub(crate) fn search_messages_global(
    ctx: &EngineContext,
    query: &str,
    limit: usize,
) -> Vec<(String, Message)> {
    let Ok(rows) = ctx.db.search_message_rows(None, query, limit) else {
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|row| {
            if row.thread_id.is_empty() {
                return None;
            }
            let tid = row.thread_id.clone();
            Some((tid, message_from_search_row(row)))
        })
        .collect()
}

pub(crate) fn filter_messages_global(
    ctx: &EngineContext,
    mode: &str,
    own_uid: &str,
    own_name: &str,
    limit: usize,
) -> Vec<(String, Message)> {
    let Ok(rows) = ctx
        .db
        .filter_message_rows_global(mode, own_uid, own_name, limit)
    else {
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|row| {
            if row.thread_id.is_empty() {
                return None;
            }
            let tid = row.thread_id.clone();
            Some((tid, message_from_search_row(row)))
        })
        .collect()
}
