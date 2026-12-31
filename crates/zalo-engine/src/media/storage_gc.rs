//! Per-account local file accounting, legacy download migration, and non-destructive cleanup.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use zalo_domain::model::{AccountStorageSummary, LocalFileRow, ThreadStorageRow};

use super::{
    infer_media_kind, media_file_key, now_ms, sanitize_download_name, sanitize_thread_dir,
    short_key_hash,
};
use crate::context::EngineContext;

pub(crate) fn migrate_legacy_downloads(ctx: &EngineContext) -> usize {
    let Ok(acc_dir) = ctx.try_account_data_dir() else {
        return 0;
    };
    let legacy_dl = acc_dir.join("downloads");
    if !legacy_dl.is_dir() {
        return 0;
    }
    let entries: Vec<std::fs::DirEntry> = match std::fs::read_dir(&legacy_dl) {
        Ok(rd) => rd.flatten().filter(|e| e.path().is_file()).collect(),
        Err(_) => return 0,
    };
    if entries.is_empty() {
        return 0;
    }
    let name_map = build_legacy_download_thread_map(ctx);
    if name_map.is_empty() {
        return 0;
    }
    let Ok(files_root) = ctx.try_account_files_dir() else {
        return 0;
    };
    let now = now_ms();
    let mut moved = 0usize;

    for ent in entries {
        let src = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        let Some((tid, href)) = name_map.get(&name) else {
            continue;
        };
        let fk = if !href.is_empty() {
            media_file_key(href)
        } else {
            format!("legacy://{tid}/{name}")
        };
        let thread_seg = sanitize_thread_dir(tid);
        let key_seg = short_key_hash(&fk);
        let dest_dir = files_root.join(&thread_seg).join(&key_seg);
        if std::fs::create_dir_all(&dest_dir).is_err() {
            continue;
        }
        let dest = dest_dir.join(&name);
        let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
        let ok = if dest.is_file() && std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0) > 0 {
            let _ = std::fs::remove_file(&src);
            true
        } else if std::fs::rename(&src, &dest).is_ok() {
            true
        } else if std::fs::copy(&src, &dest).is_ok() {
            let _ = std::fs::remove_file(&src);
            true
        } else {
            false
        };
        if ok {
            let kind = infer_media_kind(&name, href);
            ctx.db.upsert_local_file(&LocalFileRow {
                file_key: fk,
                thread_id: tid.clone(),
                msg_id: String::new(),
                kind: kind.to_string(),
                file_name: name,
                local_path: dest.to_string_lossy().to_string(),
                size_bytes: sz,
                downloaded_at: now,
                last_accessed_at: now,
            });
            moved += 1;
        }
    }
    moved
}

const MAX_STAT_WORKERS: usize = 6;
const PARALLEL_STAT_THRESHOLD: usize = 16;

/// Batch `std::fs::symlink_metadata` file-size lookups with bounded thread concurrency
/// to reduce NTFS / cold-cache stat latency without holding any SQLite lock.
pub(crate) fn batch_symlink_file_sizes(paths: &[PathBuf]) -> HashMap<PathBuf, u64> {
    if paths.is_empty() {
        return HashMap::new();
    }
    if paths.len() < PARALLEL_STAT_THRESHOLD {
        let mut out = HashMap::with_capacity(paths.len());
        for p in paths {
            if let Ok(md) = std::fs::symlink_metadata(p)
                && md.file_type().is_file()
            {
                out.insert(p.clone(), md.len());
            }
        }
        return out;
    }

    let hw = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let workers = hw.clamp(2, MAX_STAT_WORKERS).min(paths.len());
    let chunk_size = paths.len().div_ceil(workers);

    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in paths.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                let mut local = HashMap::with_capacity(chunk.len());
                for p in chunk {
                    if let Ok(md) = std::fs::symlink_metadata(p)
                        && md.file_type().is_file()
                    {
                        local.insert(p.clone(), md.len());
                    }
                }
                local
            }));
        }
        let mut merged = HashMap::with_capacity(paths.len());
        for h in handles {
            if let Ok(part) = h.join() {
                merged.extend(part);
            }
        }
        merged
    })
}

pub(crate) fn storage_summary(ctx: &EngineContext) -> AccountStorageSummary {
    let Ok(acc_dir) = ctx.try_account_data_dir() else {
        return AccountStorageSummary {
            account_uid: String::new(),
            disk_total_bytes: 0,
            disk_free_bytes: 0,
            db_bytes: 0,
            thumbs_bytes: 0,
            thumbs_count: 0,
            files_bytes: 0,
            files_count: 0,
            legacy_bytes: 0,
            legacy_count: 0,
            legacy_samples: Vec::new(),
            legacy_dir: String::new(),
            thumbs_dir: String::new(),
            threads: Vec::new(),
        };
    };
    let uid = ctx.current_uid().unwrap_or_default();
    let files_root = acc_dir.join("files");
    let thumbs_dir = acc_dir.join("thumbs");
    let legacy_dl = acc_dir.join("downloads");

    // Take non-overlapping read-only SQLite snapshots upfront before any filesystem walks/stats
    // so writer transactions are never blocked behind cold disk metadata calls.
    let local_file_rows = ctx.db.list_local_files();
    let legacy_name_to_thread = if legacy_dl.is_dir() {
        build_legacy_download_thread_map(ctx)
    } else {
        HashMap::new()
    };

    let disk = ctx.disk_space.disk_space_of(&acc_dir);

    let db_path = acc_dir.join("zaly.db");
    let db_bytes = file_len(&db_path)
        + file_len(&acc_dir.join("zaly.db-wal"))
        + file_len(&acc_dir.join("zaly.db-shm"));

    let (thumbs_bytes, thumbs_count) = dir_usage(&thumbs_dir, false);

    let mut by_thread: HashMap<String, ThreadStorageRow> = HashMap::new();
    let mut thread_samples: HashMap<String, Vec<(u64, String)>> = HashMap::new();
    let mut tracked_paths: HashSet<PathBuf> = HashSet::new();
    let mut files_bytes: u64 = 0;
    let mut files_count: usize = 0;

    let mut add_thread_file =
        |tid: String, kind: &str, name: String, sz: u64, folder_hint: String| {
            files_bytes = files_bytes.saturating_add(sz);
            files_count += 1;
            let entry = by_thread
                .entry(tid.clone())
                .or_insert_with(|| ThreadStorageRow {
                    thread_id: tid.clone(),
                    image_bytes: 0,
                    file_bytes: 0,
                    image_count: 0,
                    file_count: 0,
                    total_bytes: 0,
                    sample_files: Vec::new(),
                    folder_path: folder_hint.clone(),
                });
            if entry.folder_path.is_empty() && !folder_hint.is_empty() {
                entry.folder_path = folder_hint;
            }
            if matches!(kind, "image" | "video") {
                entry.image_bytes = entry.image_bytes.saturating_add(sz);
                entry.image_count += 1;
            } else {
                entry.file_bytes = entry.file_bytes.saturating_add(sz);
                entry.file_count += 1;
            }
            entry.total_bytes = entry.image_bytes.saturating_add(entry.file_bytes);
            if !name.is_empty() {
                thread_samples.entry(tid).or_default().push((sz, name));
            }
        };

    let tracked_candidates: Vec<PathBuf> = local_file_rows
        .iter()
        .map(|row| PathBuf::from(&row.local_path))
        .filter(|p| p.starts_with(&files_root))
        .collect();
    let tracked_sizes = batch_symlink_file_sizes(&tracked_candidates);

    for row in local_file_rows {
        let p = PathBuf::from(&row.local_path);
        let Some(&actual) = tracked_sizes.get(&p) else {
            continue;
        };
        tracked_paths.insert(p.clone());
        let tid = if row.thread_id.trim().is_empty() {
            "_general".to_string()
        } else {
            row.thread_id.clone()
        };
        let folder_hint = files_root
            .join(sanitize_thread_dir(&tid))
            .to_string_lossy()
            .to_string();
        let nm = if !row.file_name.is_empty() {
            row.file_name.clone()
        } else {
            p.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        add_thread_file(tid, &row.kind, nm, actual, folder_hint);
    }

    if let Ok(rd) = std::fs::read_dir(&files_root) {
        let mut untracked_entries: Vec<(String, String, PathBuf)> = Vec::new();
        for ent in rd.flatten() {
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let tdir = ent.path();
            let tid = ent.file_name().to_string_lossy().to_string();
            let folder_hint = tdir.to_string_lossy().to_string();
            let mut stack = vec![tdir];
            while let Some(cur) = stack.pop() {
                if let Ok(sub) = std::fs::read_dir(&cur) {
                    for item in sub.flatten() {
                        let Ok(ift) = item.file_type() else {
                            continue;
                        };
                        let p = item.path();
                        if ift.is_dir() {
                            stack.push(p);
                        } else if ift.is_file() && !tracked_paths.contains(&p) {
                            untracked_entries.push((tid.clone(), folder_hint.clone(), p));
                        }
                    }
                }
            }
        }
        let untracked_paths: Vec<PathBuf> = untracked_entries
            .iter()
            .map(|(_, _, p)| p.clone())
            .collect();
        let untracked_sizes = batch_symlink_file_sizes(&untracked_paths);
        for (tid, folder_hint, p) in untracked_entries {
            let sz = untracked_sizes.get(&p).copied().unwrap_or(0);
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let kind = infer_media_kind(&name, &name);
            add_thread_file(tid, kind, name, sz, folder_hint);
        }
    }

    let mut legacy_bytes: u64 = 0;
    let mut legacy_count: usize = 0;
    let mut legacy_samples_raw: Vec<(u64, String)> = Vec::new();
    if legacy_dl.is_dir() {
        let legacy_dl_str = legacy_dl.to_string_lossy().to_string();
        if let Ok(rd) = std::fs::read_dir(&legacy_dl) {
            let mut legacy_paths: Vec<PathBuf> = Vec::new();
            for ent in rd.flatten() {
                if ent.file_type().is_ok_and(|ft| ft.is_file()) {
                    legacy_paths.push(ent.path());
                }
            }
            let legacy_sizes = batch_symlink_file_sizes(&legacy_paths);
            for p in legacy_paths {
                let sz = legacy_sizes.get(&p).copied().unwrap_or(0);
                let name = p
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let kind = infer_media_kind(&name, &name);
                if let Some((tid, _)) = legacy_name_to_thread.get(&name) {
                    add_thread_file(tid.clone(), kind, name, sz, legacy_dl_str.clone());
                } else {
                    legacy_bytes = legacy_bytes.saturating_add(sz);
                    legacy_count += 1;
                    legacy_samples_raw.push((sz, name));
                }
            }
        }
    }

    for (tid, mut items) in thread_samples {
        items.sort_by_key(|b| std::cmp::Reverse(b.0));
        if let Some(row) = by_thread.get_mut(&tid) {
            row.sample_files = items.into_iter().take(3).map(|(_, n)| n).collect();
        }
    }
    legacy_samples_raw.sort_by_key(|b| std::cmp::Reverse(b.0));
    let legacy_samples: Vec<String> = legacy_samples_raw
        .into_iter()
        .take(3)
        .map(|(_, n)| n)
        .collect();

    let mut threads: Vec<ThreadStorageRow> = by_thread.into_values().collect();
    threads.sort_by_key(|b| std::cmp::Reverse(b.total_bytes));

    AccountStorageSummary {
        account_uid: uid,
        disk_total_bytes: disk.total_bytes,
        disk_free_bytes: disk.free_bytes,
        db_bytes,
        thumbs_bytes,
        thumbs_count,
        files_bytes,
        files_count,
        legacy_bytes,
        legacy_count,
        legacy_samples,
        legacy_dir: legacy_dl.to_string_lossy().to_string(),
        thumbs_dir: thumbs_dir.to_string_lossy().to_string(),
        threads,
    }
}

pub(crate) fn clear_account_storage(
    ctx: &EngineContext,
    thread_ids: &[String],
    scope: &str,
    clear_thumbs: bool,
    clear_legacy: bool,
) -> (usize, u64) {
    let mut removed: usize = 0;
    let mut freed: u64 = 0;

    let kind_filter = match scope {
        "images" => Some("images"),
        "files" => Some("files"),
        _ => None,
    };

    let mut db_tids: Vec<String> = Vec::new();
    for t in thread_ids {
        if t == "_general" {
            db_tids.push(String::new());
            db_tids.push("_general".to_string());
        } else {
            db_tids.push(t.clone());
        }
    }

    let Ok(acc_dir) = ctx.try_account_data_dir() else {
        return (0, 0);
    };
    let files_root = acc_dir.join("files");
    let deleted_rows =
        match ctx
            .db
            .try_delete_local_files_for_threads(&db_tids, kind_filter, Some(&files_root))
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!("[storage_gc] delete_local_files_for_threads failed: {err}");
                Vec::new()
            }
        };
    for (lp, fallback_sz) in deleted_rows {
        let p = PathBuf::from(&lp);
        if !p.starts_with(&files_root) {
            continue;
        }
        let sz = std::fs::metadata(&p)
            .map(|m| m.len())
            .unwrap_or(fallback_sz);
        if std::fs::remove_file(&p).is_ok() {
            removed += 1;
            freed = freed.saturating_add(sz);
            prune_empty_parents(&p, &files_root);
        }
    }

    for tid in thread_ids {
        let tdir = files_root.join(sanitize_thread_dir(tid));
        if !tdir.is_dir() {
            continue;
        }
        let (r, f) = remove_matching_files_in_dir(&tdir, kind_filter);
        removed += r;
        freed = freed.saturating_add(f);
        prune_empty_dir_tree(&tdir);
    }

    let legacy_dl = acc_dir.join("downloads");
    if legacy_dl.is_dir() && (!thread_ids.is_empty() || clear_legacy) {
        let selected_set: HashSet<&str> = thread_ids.iter().map(String::as_str).collect();
        let name_to_thread = build_legacy_download_thread_map(ctx);
        if let Ok(rd) = std::fs::read_dir(&legacy_dl) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                let name = ent.file_name().to_string_lossy().to_string();
                let k = infer_media_kind(&name, &name);
                let kind_ok = match kind_filter {
                    Some("images") => matches!(k, "image" | "video"),
                    Some("files") => !matches!(k, "image" | "video"),
                    _ => true,
                };
                let should_del = match name_to_thread.get(&name) {
                    Some((tid, _)) => kind_ok && selected_set.contains(tid.as_str()),
                    None => clear_legacy,
                };
                if should_del {
                    let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    if std::fs::remove_file(&p).is_ok() {
                        removed += 1;
                        freed = freed.saturating_add(sz);
                    }
                }
            }
        }
    }

    if clear_thumbs {
        let thumbs_dir = acc_dir.join("thumbs");
        let (r, f) = clear_dir_files(&thumbs_dir, false);
        removed += r;
        freed = freed.saturating_add(f);
    }

    (removed, freed)
}

pub(crate) fn run_background_storage_maintenance(ctx: &EngineContext) {
    let moved = migrate_legacy_downloads(ctx);
    if moved > 0 {
        tracing::info!("[storage] migrated {moved} legacy files into per-thread folders");
    }
    let compacted = super::thumb_cache::compact_legacy_png_thumbs(ctx);
    if compacted > 0 {
        tracing::info!("[storage] compacted {compacted} legacy PNG thumbnails to JPEG");
    }
    if let Some((before, after)) = ctx.db.optimize_storage_if_needed() {
        tracing::info!(
            "[db] background storage optimization complete: {:.1} MB -> {:.1} MB (saved {:.1} MB)",
            before as f64 / 1_048_576.0,
            after as f64 / 1_048_576.0,
            before.saturating_sub(after) as f64 / 1_048_576.0
        );
    }
}

fn build_legacy_download_thread_map(ctx: &EngineContext) -> HashMap<String, (String, String)> {
    let mut map: HashMap<String, (String, String)> = HashMap::new();
    let rows = ctx.db.legacy_download_message_rows();
    for (tid, text, content) in rows {
        if tid.trim().is_empty() {
            continue;
        }
        let c =
            serde_json::from_str::<serde_json::Value>(&content).unwrap_or(serde_json::Value::Null);
        let href = c.get("href").and_then(|x| x.as_str()).unwrap_or("");
        let thumb = c.get("thumb").and_then(|x| x.as_str()).unwrap_or("");
        let title = c
            .get("title")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&text);

        for url_cand in [href, thumb] {
            if url_cand.is_empty() {
                continue;
            }
            let url_path = url::Url::parse(url_cand)
                .ok()
                .map(|u| u.path().to_string())
                .unwrap_or_default();
            let by_title = sanitize_download_name(title, &url_path);
            if !by_title.is_empty() {
                map.entry(by_title)
                    .or_insert_with(|| (tid.clone(), url_cand.to_string()));
            }
            if let Some(seg) = url_path.rsplit('/').next().filter(|s| !s.is_empty()) {
                let by_seg = sanitize_download_name(seg, &url_path);
                if !by_seg.is_empty() {
                    map.entry(by_seg)
                        .or_insert_with(|| (tid.clone(), url_cand.to_string()));
                }
            }
        }
    }
    map
}

fn file_len(path: &Path) -> u64 {
    std::fs::symlink_metadata(path)
        .map(|m| if m.file_type().is_file() { m.len() } else { 0 })
        .unwrap_or(0)
}

fn is_protected_asset(name: &str) -> bool {
    name.starts_with("zalo-emoji-") && name.ends_with(".ttf")
}

fn dir_usage(dir: &Path, skip_protected: bool) -> (u64, usize) {
    if !dir.is_dir() {
        return (0, 0);
    }
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&cur) {
            for ent in rd.flatten() {
                let Ok(ft) = ent.file_type() else {
                    continue;
                };
                if ft.is_dir() {
                    stack.push(ent.path());
                } else if ft.is_file() {
                    if skip_protected {
                        let nm = ent.file_name().to_string_lossy().to_string();
                        if is_protected_asset(&nm) {
                            continue;
                        }
                    }
                    files.push(ent.path());
                }
            }
        }
    }
    let sizes = batch_symlink_file_sizes(&files);
    let bytes: u64 = sizes.values().copied().fold(0u64, u64::saturating_add);
    (bytes, sizes.len())
}

fn clear_dir_files(dir: &Path, skip_protected: bool) -> (usize, u64) {
    if !dir.is_dir() {
        return (0, 0);
    }
    let mut removed = 0usize;
    let mut freed = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&cur) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.is_file() {
                    if skip_protected {
                        let nm = ent.file_name().to_string_lossy().to_string();
                        if is_protected_asset(&nm) {
                            continue;
                        }
                    }
                    let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    if std::fs::remove_file(&p).is_ok() {
                        removed += 1;
                        freed = freed.saturating_add(sz);
                    }
                }
            }
        }
    }
    (removed, freed)
}

fn remove_matching_files_in_dir(dir: &Path, kind_filter: Option<&str>) -> (usize, u64) {
    let mut removed = 0usize;
    let mut freed = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&cur) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.is_file() {
                    let nm = ent.file_name().to_string_lossy().to_string();
                    let k = infer_media_kind(&nm, &nm);
                    let ok = match kind_filter {
                        Some("images") => matches!(k, "image" | "video"),
                        Some("files") => !matches!(k, "image" | "video"),
                        _ => true,
                    };
                    if ok {
                        let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                        if std::fs::remove_file(&p).is_ok() {
                            removed += 1;
                            freed = freed.saturating_add(sz);
                        }
                    }
                }
            }
        }
    }
    (removed, freed)
}

fn prune_empty_parents(file_path: &Path, stop_at: &Path) {
    let mut cur = file_path.parent();
    while let Some(dir) = cur {
        if dir == stop_at || !dir.starts_with(stop_at) {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

fn prune_empty_dir_tree(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                prune_empty_dir_tree(&p);
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}
