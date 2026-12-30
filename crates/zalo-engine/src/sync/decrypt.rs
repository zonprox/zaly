//! Bounded zstd decompression, chunk range splitting, Zproto decryption, and query planning.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use zalo_protocol::sync::{self as core_sync, proto::Conversation, zproto::Zproto};

use super::manager::{MAX_SYNC_REQ_BYTES, PAGE_LIMIT, SINGLE_PASS_RECENT, SyncManager, slog_error};
use crate::context::EngineContext;

pub(crate) const MAX_SYNC_BLOB_BYTES: usize = 64 * 1024 * 1024;
const MAX_DECOMPRESSED_CHUNK_BYTES: usize = 32 * 1024 * 1024;
const MAX_DECOMPRESSED_BATCH_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const DIFF_OVERLAP_MS: i64 = 60_000;

/// Packed parameters for building a byte-capped `CMD_SYNC_REQUEST` message query frame.
pub(crate) struct MessageRequestSpec<'a> {
    pub(crate) sync_id: &'a str,
    pub(crate) ek_pub: &'a [u8],
    pub(crate) ik_pub: &'a [u8],
    pub(crate) device: &'a str,
    pub(crate) priority: i32,
    pub(crate) queries: Vec<core_sync::SyncQuery>,
    pub(crate) ussidx: i64,
    pub(crate) req_id: &'a str,
    pub(crate) sync_type: i32,
    pub(crate) temp_key: &'a str,
    pub(crate) max_bytes: usize,
}

pub(crate) fn split_chunk_ranges(buf: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while let Some(hdr_end) = off.checked_add(4) {
        if hdr_end > buf.len() {
            break;
        }
        let n = u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as usize;
        let Some(end) = hdr_end.checked_add(n) else {
            break;
        };
        if n == 0 || end > buf.len() {
            break;
        }
        out.push((hdr_end, end));
        off = end;
    }
    out
}

fn zstd_declared_content_size(frame: &[u8]) -> Option<u64> {
    if frame.len() < 5 || frame[..4] != [0x28, 0xB5, 0x2F, 0xFD] {
        return None;
    }
    let fhd = frame[4];
    let fcs_flag = fhd >> 6;
    let single_segment = (fhd & 0x20) != 0;
    let dict_id_flag = fhd & 0x03;
    let win_len = if single_segment { 0usize } else { 1usize };
    let dict_len = match dict_id_flag {
        0 => 0usize,
        1 => 1usize,
        2 => 2usize,
        _ => 4usize,
    };
    let fcs_off = 5 + win_len + dict_len;
    match fcs_flag {
        0 if single_segment => frame.get(fcs_off).map(|&b| b as u64),
        0 => None,
        1 => {
            let b = frame.get(fcs_off..fcs_off + 2)?;
            Some(u16::from_le_bytes([b[0], b[1]]) as u64 + 256)
        }
        2 => {
            let b = frame.get(fcs_off..fcs_off + 4)?;
            Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64)
        }
        _ => {
            let b = frame.get(fcs_off..fcs_off + 8)?;
            Some(u64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ]))
        }
    }
}

pub(crate) fn decompress_bounded(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() > MAX_DECOMPRESSED_CHUNK_BYTES {
        return Err(format!(
            "sync zstd compressed chunk too large ({} B)",
            data.len()
        ));
    }
    if let Some(declared) = zstd_declared_content_size(data)
        && declared > MAX_DECOMPRESSED_CHUNK_BYTES as u64
    {
        return Err(format!(
            "sync zstd declared decompressed size exceeds 32 MiB limit ({declared} B)"
        ));
    }
    let plain = core_sync::decompress(data).map_err(|e| e.to_string())?;
    if plain.len() > MAX_DECOMPRESSED_CHUNK_BYTES {
        return Err(format!(
            "sync zstd decompressed size exceeds 32 MiB limit ({} B)",
            plain.len()
        ));
    }
    Ok(plain)
}

#[derive(Debug)]
pub(crate) struct DecryptedBlobChunks {
    pub(crate) record: Option<Vec<u8>>,
    pub(crate) peer_identity: Option<Vec<u8>>,
    pub(crate) plains: Vec<Vec<u8>>,
}

pub(crate) fn decrypt_blob_chunks(
    blob: Vec<u8>,
    chunk_ranges: &[(usize, usize)],
    batch_type: i64,
    ik_pub: &[u8],
    ik_priv: &[u8],
    ek_priv: &[u8],
    mut rec: Option<Vec<u8>>,
    expected_peer_identity: Option<&[u8]>,
) -> Result<DecryptedBlobChunks, String> {
    let mut zp = Zproto::new().map_err(|e| e.to_string())?;
    let mut plains = Vec::with_capacity(chunk_ranges.len());
    let mut total_plain_bytes = 0usize;
    let mut pinned_peer = expected_peer_identity.map(|s| s.to_vec());
    for &(start, end) in chunk_ranges {
        let chunk = &blob[start..end];
        let plain = if batch_type == core_sync::BATCH_METADATA {
            let m = zp
                .decrypt_metadata(chunk, ik_pub, ik_priv, ek_priv)
                .map_err(|e| e.to_string())?;
            if m.sender_identity.len() != 33 || m.sender_identity.as_slice() == ik_pub {
                return Err("sync peer identity verification failed".into());
            }
            if let Some(expected) = pinned_peer.as_deref()
                && expected != m.sender_identity.as_slice()
            {
                return Err("sync peer identity mismatch: unexpected linked device key".into());
            }
            pinned_peer = Some(m.sender_identity);
            rec = Some(m.session_record);
            decompress_bounded(&m.plaintext)?
        } else {
            let rec_ref = rec
                .as_ref()
                .ok_or_else(|| "missing session record".to_string())?;
            let decrypted = zp
                .decrypt_message(chunk, rec_ref)
                .map_err(|e| e.to_string())?;
            decompress_bounded(&decrypted)?
        };
        total_plain_bytes = total_plain_bytes.saturating_add(plain.len());
        if total_plain_bytes > MAX_DECOMPRESSED_BATCH_BYTES {
            drop(blob);
            return Err(format!(
                "batch total decompressed payload exceeds 64 MiB ({total_plain_bytes} B)"
            ));
        }
        plains.push(plain);
    }
    drop(blob);
    Ok(DecryptedBlobChunks {
        record: rec,
        peer_identity: pinned_peer,
        plains,
    })
}

pub(crate) fn record_decode_failed_batch(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    batch: &core_sync::UploadBatch,
    err_code: i64,
    detail: &str,
) {
    let mut recorded: Vec<(String, i64)> = Vec::new();
    if let Ok(mut st) = mgr.lock() {
        if !batch.scopes.is_empty() {
            for sc in &batch.scopes {
                let key = normalize_partition(&sc.partition);
                if !key.is_empty() && key != "0" {
                    st.decode_failed_partitions.insert(key.clone());
                    let from_ts = st
                        .sessions
                        .get(&batch.sync_id)
                        .and_then(|s| {
                            s.queries
                                .iter()
                                .find(|q| normalize_partition(&q.partition) == key)
                                .map(|q| q.from)
                        })
                        .unwrap_or(0);
                    recorded.push((key, from_ts));
                }
            }
        } else if let Some(queries) = st.sessions.get(&batch.sync_id).map(|s| s.queries.clone()) {
            for q in queries {
                let key = normalize_partition(&q.partition);
                if !key.is_empty() && key != "0" {
                    st.decode_failed_partitions.insert(key.clone());
                    recorded.push((key, q.from));
                }
            }
        }
    }
    for (key, from_ts) in recorded {
        ctx.db.upsert_sync_failed_partition(&key, from_ts, err_code);
        slog_error(
            ctx,
            format!(
                "DECODE_FAIL sid={} idx={} partition={key} from_ts={from_ts} code={err_code}: {detail}",
                batch.sync_id, batch.idx
            ),
        );
    }
}

pub(crate) fn normalize_partition(partition: &str) -> String {
    partition
        .trim()
        .strip_prefix("oneone/")
        .or_else(|| partition.trim().strip_prefix("group/"))
        .or_else(|| partition.trim().strip_prefix("oa/"))
        .or_else(|| partition.trim().strip_prefix("page/"))
        .unwrap_or(partition.trim())
        .to_string()
}

#[cfg(test)]
pub(crate) fn build_queries(
    convs: &[Conversation],
    oldest: &HashMap<String, i64>,
    finished: &HashSet<String>,
    max_convs: usize,
) -> Vec<core_sync::SyncQuery> {
    let empty_wm = HashMap::new();
    build_queries_with_watermarks(convs, oldest, finished, &empty_wm, max_convs).0
}

/// Returns `true` when incremental sync can fast-skip without waking the mobile device.
pub(crate) fn should_fast_skip_incremental(
    initial_sync_done: bool,
    full_mode: bool,
    recent_convs: &[(String, i64)],
    watermarks: &HashMap<String, (i64, i64, bool)>,
    sync_gaps: &[(i64, i64)],
    failed_partitions: &HashMap<String, i64>,
) -> bool {
    if !initial_sync_done
        || full_mode
        || !sync_gaps.is_empty()
        || !failed_partitions.is_empty()
        || watermarks.is_empty()
    {
        return false;
    }
    for (key, last_ts) in recent_convs {
        let clean = normalize_partition(key);
        if clean.is_empty() || clean == "0" || *last_ts <= 0 {
            continue;
        }
        let Some(&(_wm_min, wm_max, wm_full)) = watermarks.get(&clean) else {
            return false;
        };
        if !wm_full || *last_ts > wm_max {
            return false;
        }
    }
    true
}

#[cfg(test)]
pub(crate) fn build_queries_with_watermarks(
    convs: &[Conversation],
    oldest: &HashMap<String, i64>,
    finished: &HashSet<String>,
    watermarks: &HashMap<String, (i64, i64, bool)>,
    max_convs: usize,
) -> (Vec<core_sync::SyncQuery>, Vec<String>, usize) {
    let empty_gaps: Vec<(i64, i64)> = Vec::new();
    let empty_failed: HashMap<String, i64> = HashMap::new();
    build_queries_with_recovery(
        convs,
        oldest,
        finished,
        watermarks,
        &empty_gaps,
        &empty_failed,
        max_convs,
    )
}

pub(crate) fn build_queries_with_recovery(
    convs: &[Conversation],
    oldest: &HashMap<String, i64>,
    finished: &HashSet<String>,
    watermarks: &HashMap<String, (i64, i64, bool)>,
    sync_gaps: &[(i64, i64)],
    failed_partitions: &HashMap<String, i64>,
    max_convs: usize,
) -> (Vec<core_sync::SyncQuery>, Vec<String>, usize) {
    let mut skipped_keys = Vec::new();
    let mut delta_count = 0usize;
    let mut candidates: Vec<(u64, &str, core_sync::SyncQuery)> = convs
        .iter()
        .filter_map(|c| {
            let key = normalize_partition(&c.conv_id);
            if key.is_empty() || key == "0" || finished.contains(&key) {
                return None;
            }
            let to = match oldest.get(&key) {
                Some(v) => v - 1,
                None => c.last_ts as i64,
            };
            if to <= 0 {
                return None;
            }
            let gap_from_opt = sync_gaps
                .iter()
                .filter(|&&(g_from, _g_to)| to >= g_from)
                .map(|&(g_from, _)| g_from)
                .min();
            let from = if let Some(&failed_from) = failed_partitions.get(&key) {
                if failed_from > 0 {
                    delta_count += 1;
                    (failed_from - DIFF_OVERLAP_MS).max(0)
                } else {
                    0
                }
            } else if let Some(&(_wm_min, wm_max, wm_full)) = watermarks.get(&key) {
                if wm_full && wm_max > 0 {
                    if let Some(gap_from) = gap_from_opt {
                        delta_count += 1;
                        (wm_max.min(gap_from) - DIFF_OVERLAP_MS).max(0)
                    } else if to <= wm_max {
                        skipped_keys.push(key);
                        return None;
                    } else {
                        delta_count += 1;
                        (wm_max - DIFF_OVERLAP_MS).max(0)
                    }
                } else {
                    0
                }
            } else {
                0
            };
            let raw = c.conv_id.trim();
            let partition = if raw.starts_with("oneone/")
                || raw.starts_with("group/")
                || raw.starts_with("oa/")
                || raw.starts_with("page/")
            {
                raw.to_string()
            } else if c.conv_type == 2 {
                format!("group/{raw}")
            } else {
                format!("oneone/{raw}")
            };
            Some((
                c.last_ts,
                c.conv_id.as_str(),
                core_sync::SyncQuery {
                    partition,
                    from,
                    to,
                    limit: PAGE_LIMIT,
                },
            ))
        })
        .collect();
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    candidates.truncate(max_convs);
    (
        candidates.into_iter().map(|(_, _, q)| q).collect(),
        skipped_keys,
        delta_count,
    )
}

pub(crate) fn mark_round_finished(
    round_to: &HashMap<String, i64>,
    counts: &HashMap<String, u64>,
    oldest: &HashMap<String, i64>,
    finished: &mut HashSet<String>,
) {
    for (key, prev) in round_to {
        let got = counts.get(key).copied().unwrap_or(0);
        let cur = oldest.get(key).copied().unwrap_or(*prev);
        if SINGLE_PASS_RECENT
            || PAGE_LIMIT >= i32::MAX as i64
            || got == 0
            || got < PAGE_LIMIT as u64
            || cur >= *prev
        {
            finished.insert(key.clone());
        }
    }
}

pub(crate) fn cap_recent_conversations(
    convs: &mut Vec<Conversation>,
    max_convs: usize,
    full_mode: bool,
) {
    convs.retain(|c| {
        let key = normalize_partition(&c.conv_id);
        c.last_ts > 0 && !key.is_empty() && key != "0"
    });
    convs.sort_by(|a, b| {
        b.last_ts
            .cmp(&a.last_ts)
            .then_with(|| a.conv_id.cmp(&b.conv_id))
    });
    if !full_mode {
        convs.truncate(max_convs);
    }
}

pub(crate) fn build_capped_message_request(
    mut spec: MessageRequestSpec<'_>,
) -> (Vec<core_sync::SyncQuery>, String) {
    let cap = spec.max_bytes.clamp(512, MAX_SYNC_REQ_BYTES);
    loop {
        let body = core_sync::request_body_full(&core_sync::SyncRequestParams {
            sync_id: spec.sync_id,
            ek: spec.ek_pub,
            ik: spec.ik_pub,
            device_name: spec.device,
            req_type: "message",
            priority: spec.priority,
            queries: &spec.queries,
            ussidx: spec.ussidx,
            req_id: spec.req_id,
            sync_type: spec.sync_type,
            temp_key: spec.temp_key,
        });
        let body_str = body.to_string();
        if body_str.len() <= cap || spec.queries.len() <= 1 {
            return (spec.queries, body_str);
        }
        spec.queries.pop();
    }
}
