//! Sync state machine, buffer management, progress snapshots, and sync log utilities.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use zalo_domain::events::DomainEvent;
use zalo_domain::model::SyncProgress;
use zalo_protocol::sync::{
    self as core_sync,
    proto::Conversation,
    zproto::{Keypair, Zproto},
};

use crate::context::EngineContext;

pub(crate) const PAGE_LIMIT: i64 = i32::MAX as i64;
pub(crate) const SINGLE_PASS_RECENT: bool = true;
pub(crate) const SINGLE_MESSAGE_ROUND: bool = false;
pub(crate) const FIRST_CHUNK_CONVS: usize = 28;
pub(crate) const MAX_OPEN_MESSAGE_SIDS: usize = 4;
pub(crate) const MAX_SYNC_CONVS: usize = 250;
pub(crate) const MAX_TOTAL_SYNC_CONVS: usize = 50_000;
pub(crate) const MAX_PENDING_UPLOAD_BATCHES: usize = 512;
pub(crate) const MAX_DEFERRED_BATCHES: usize = 32;
pub(crate) const MAX_SYNC_REQ_BYTES: usize = 3_600;
pub(crate) const FIRST_CHUNK_PRIORITY: i32 = 1;
pub(crate) const EMIT_THROTTLE_MS: u64 = 250;
pub(crate) const IDLE_TIMEOUT_SECS: u64 = 120;
pub(crate) const IDLE_TIMEOUT_MOBILE_IDLE_SECS: u64 = 180;
pub(crate) const IDLE_TIMEOUT_PREPARING_SECS: u64 = 300;
pub(crate) const IDLE_TIMEOUT_CONFIRM_SECS: u64 = 900;
pub(crate) const WAKEUP_INTERVAL_SECS: u64 = 45;
pub(crate) const MAX_WAKEUPS_PER_SYNC_ID: u32 = 4;
const SYNC_LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;
const SYNC_ERROR_LOG_MAX_BYTES: u64 = 512 * 1024;
pub(crate) const SYNC_PEER_IDENTITY_SETTING: &str = "sync_peer_identity";
pub(crate) const ACTIVE_SYNC_ID_SETTING: &str = "active_sync_id";

pub(crate) struct MsgSession {
    pub(crate) chunk_idx: u32,
    pub(crate) ek: Keypair,
    pub(crate) record: Option<Vec<u8>>,
    pub(crate) queries: Vec<core_sync::SyncQuery>,
    pub(crate) round_to: HashMap<String, i64>,
    pub(crate) newest_ts: HashMap<String, i64>,
    pub(crate) counts: HashMap<String, u64>,
    pub(crate) round_last: Option<i64>,
    pub(crate) round_seen: HashSet<i64>,
    pub(crate) done: bool,
    pub(crate) released: bool,
    pub(crate) reprepared: bool,
    pub(crate) status_code: i64,
    pub(crate) last_activity: Instant,
}

#[derive(Clone)]
pub(crate) struct Friend {
    pub(crate) uid: String,
    pub(crate) name: String,
}

#[derive(Default)]
pub(crate) struct Inner {
    pub(crate) running: bool,
    pub(crate) phase: String,
    pub(crate) status: String,
    pub(crate) sync_id: String,
    pub(crate) ik: Option<Keypair>,
    pub(crate) ek: Option<Keypair>,
    pub(crate) record: Option<Vec<u8>>,
    pub(crate) peer_identity: Option<Vec<u8>>,
    pub(crate) convs: Vec<Conversation>,
    pub(crate) conv_ids_seen: HashSet<String>,
    pub(crate) batches: u64,
    pub(crate) messages: u64,
    pub(crate) done: bool,
    pub(crate) error: Option<String>,
    pub(crate) ussidx: i64,
    pub(crate) page: u32,
    pub(crate) status_code: i64,
    pub(crate) last_activity: Option<Instant>,
    pub(crate) oldest: HashMap<String, i64>,
    pub(crate) counts: HashMap<String, u64>,
    pub(crate) finished: HashSet<String>,
    pub(crate) round_to: HashMap<String, i64>,
    pub(crate) gmap: HashMap<String, Friend>,
    pub(crate) me_global: String,
    pub(crate) round_last: Option<i64>,
    pub(crate) round_seen: HashSet<i64>,
    pub(crate) sync_type: i32,
    pub(crate) temp_key: String,
    pub(crate) chunk_index: u32,
    pub(crate) retried_manual_fallback: bool,
    pub(crate) run_gen: u64,
    pub(crate) last_emit: Option<Instant>,
    pub(crate) last_chunk_done: Option<u32>,
    pub(crate) sessions: HashMap<String, MsgSession>,
    pub(crate) session_order: Vec<String>,
    pub(crate) pending_chunks: VecDeque<Vec<core_sync::SyncQuery>>,
    pub(crate) total_chunks: u32,
    pub(crate) done_chunks: u32,
    pub(crate) reprepare_attempts: u32,
    pub(crate) watermarks: HashMap<String, (i64, i64, bool)>,
    pub(crate) sync_gaps: Vec<(i64, i64)>,
    pub(crate) failed_partitions: HashMap<String, i64>,
    pub(crate) full_mode: bool,
    pub(crate) decode_failed_partitions: HashSet<String>,
    pub(crate) final_convs_count: usize,
    pub(crate) final_finished_count: usize,
}

impl Inner {
    pub(crate) fn clear_runtime_buffers(&mut self) {
        self.final_convs_count = self.final_convs_count.max(self.convs.len());
        self.final_finished_count = self.final_finished_count.max(self.finished.len());
        self.convs.clear();
        self.convs.shrink_to_fit();
        self.conv_ids_seen.clear();
        self.conv_ids_seen.shrink_to_fit();
        self.gmap.clear();
        self.gmap.shrink_to_fit();
        self.sessions.clear();
        self.sessions.shrink_to_fit();
        self.session_order.clear();
        self.session_order.shrink_to_fit();
        self.pending_chunks.clear();
        self.pending_chunks.shrink_to_fit();
        self.oldest.clear();
        self.oldest.shrink_to_fit();
        self.counts.clear();
        self.counts.shrink_to_fit();
        self.finished.clear();
        self.finished.shrink_to_fit();
        self.round_to.clear();
        self.round_to.shrink_to_fit();
        self.round_seen.clear();
        self.round_seen.shrink_to_fit();
        self.watermarks.clear();
        self.watermarks.shrink_to_fit();
        self.sync_gaps.clear();
        self.sync_gaps.shrink_to_fit();
        self.failed_partitions.clear();
        self.failed_partitions.shrink_to_fit();
        self.decode_failed_partitions.clear();
        self.decode_failed_partitions.shrink_to_fit();
        self.record = None;
        self.ek = None;
        self.peer_identity = None;
    }
}

/// Instance-owned coordinator for mobile-to-desktop history transfer sync.
pub struct SyncManager {
    pub(crate) inner: Mutex<Inner>,
    pub(crate) queue: Mutex<Option<mpsc::Sender<core_sync::UploadBatch>>>,
    pub(crate) rpc_ack_waiters: Mutex<HashMap<String, tokio::sync::oneshot::Sender<(i64, String)>>>,
    pub(crate) cancel_requested: AtomicBool,
    pub(crate) next_run_gen: AtomicU64,
}

impl Default for SyncManager {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            queue: Mutex::new(None),
            rpc_ack_waiters: Mutex::new(HashMap::new()),
            cancel_requested: AtomicBool::new(false),
            next_run_gen: AtomicU64::new(1),
        }
    }
}

impl SyncManager {
    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Inner>, String> {
        self.inner.lock().map_err(|e| format!("sync lock: {e}"))
    }

    /// Monotonically allocate a fresh sync run generation (never resets to 0 across `reset_state`).
    pub(crate) fn bump_run_gen(&self) -> u64 {
        self.next_run_gen.fetch_add(1, Ordering::SeqCst)
    }

    pub(crate) fn request_cancel(&self) {
        self.cancel_requested.store(true, Ordering::SeqCst);
    }

    pub(crate) fn clear_cancel(&self) {
        self.cancel_requested.store(false, Ordering::SeqCst);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel_requested.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
pub(crate) struct ProgressDetail {
    pub(crate) progress: SyncProgress,
    pub(crate) finished_conversations: usize,
}

pub(crate) fn progress_snapshot(st: &Inner) -> SyncProgress {
    let (done_batches, total_batches, inflight_convs) =
        if st.phase == "message" && !st.sessions.is_empty() {
            let mut done_b = 0u64;
            let mut total_b = 0u64;
            let mut inflight = 0.0f64;
            for s in st.sessions.values() {
                if s.done {
                    continue;
                }
                let sb_done = s.round_seen.len() as u64;
                let sb_tot = s
                    .round_last
                    .map(|l| (l + 1).max(1) as u64)
                    .unwrap_or_else(|| (s.round_to.len() as u64).saturating_add(1));
                done_b += sb_done;
                total_b += sb_tot;
                if sb_tot > 0 {
                    let frac = (sb_done.min(sb_tot) as f64 / sb_tot as f64).clamp(0.0, 1.0);
                    inflight += (s.round_to.len() as f64) * frac;
                }
            }
            (done_b, total_b, inflight)
        } else {
            let chunk_size = st.round_to.len() as u64;
            let total_b = st
                .round_last
                .map(|l| (l + 1).max(1) as u64)
                .unwrap_or_else(|| {
                    if st.phase == "message" && chunk_size > 0 {
                        chunk_size + 1
                    } else if st.phase == "message" && !st.convs.is_empty() {
                        st.convs.len() as u64 + 1
                    } else {
                        0
                    }
                });
            let done_b = st.round_seen.len() as u64;
            let frac = if total_b > 0 {
                (done_b.min(total_b) as f64 / total_b as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (done_b, total_b, (chunk_size as f64) * frac)
        };
    let percent: u8 = if st.done && st.error.is_none() {
        100
    } else if !st.running {
        0
    } else if st.phase == "conversation" {
        match st.status_code {
            3 => 10,
            4 => 18,
            5 => 25,
            _ => 12,
        }
    } else if st.phase == "message" {
        let total_convs = st.convs.len().max(1) as f64;
        let finished_convs = st.finished.len().min(st.convs.len()) as f64;
        let effective_convs = (finished_convs + inflight_convs).min(total_convs);
        let ratio = (effective_convs / total_convs) * 70.0;
        (28.0 + ratio).round().clamp(28.0, 98.0) as u8
    } else {
        5
    };

    SyncProgress {
        running: st.running,
        done: st.done,
        phase: st.phase.clone(),
        status: st.status.clone(),
        status_code: st.status_code,
        conversations: st.convs.len().max(st.final_convs_count) as u64,
        round_done: done_batches,
        round_total: total_batches,
        messages: st.messages,
        percent,
        error: st.error.clone(),
    }
}

#[cfg(test)]
pub(crate) fn progress_detail(st: &Inner) -> ProgressDetail {
    ProgressDetail {
        progress: progress_snapshot(st),
        finished_conversations: st.finished.len().max(st.final_finished_count),
    }
}

pub fn status(mgr: &SyncManager) -> Result<SyncProgress, String> {
    let st = mgr.lock()?;
    Ok(progress_snapshot(&st))
}

pub(crate) fn emit(ctx: &EngineContext, st: &Inner) {
    ctx.emit(DomainEvent::SyncProgress(progress_snapshot(st)));
}

pub(crate) fn emit_throttled(ctx: &EngineContext, st: &mut Inner) {
    let due = st
        .last_emit
        .map(|t| t.elapsed() >= Duration::from_millis(EMIT_THROTTLE_MS))
        .unwrap_or(true);
    if due {
        st.last_emit = Some(Instant::now());
        emit(ctx, st);
    }
}

pub(crate) fn touch(st: &mut Inner) {
    st.last_activity = Some(Instant::now());
}

pub(crate) fn collect_unreleased_sids(st: &mut Inner) -> Vec<String> {
    let mut sids = Vec::new();
    for sid in &st.session_order {
        if let Some(sess) = st.sessions.get_mut(sid)
            && !sess.released
            && !sid.is_empty()
        {
            sess.released = true;
            sids.push(sid.clone());
        }
    }
    if !st.sync_id.is_empty()
        && !sids.iter().any(|x| x == &st.sync_id)
        && st.phase == "conversation"
    {
        sids.push(st.sync_id.clone());
    }
    sids
}

pub(crate) fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

pub(crate) fn slog(ctx: &EngineContext, msg: impl AsRef<str>) {
    use std::io::Write as _;
    let Ok(dir) = ctx.try_account_data_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    zalo_storage::vault::set_dir_mode_0700(&dir);
    let log_path = dir.join("sync.log");
    if std::fs::metadata(&log_path).is_ok_and(|m| m.len() >= SYNC_LOG_MAX_BYTES) {
        let _ = std::fs::rename(&log_path, dir.join("sync.log.1"));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    if let Ok(mut f) = opts.open(&log_path) {
        let _ = writeln!(f, "[{}] {}", now_ms() % 1_000_000, msg.as_ref());
    }
}

/// Append a concise structured sync error entry to the account-scoped `sync_errors.log`
/// (`0600` permissions on Unix, rotated at `512 KiB` to `sync_errors.log.1`).
pub(crate) fn slog_error(ctx: &EngineContext, msg: impl AsRef<str>) {
    use std::io::Write as _;
    let Ok(dir) = ctx.try_account_data_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    zalo_storage::vault::set_dir_mode_0700(&dir);
    let log_path = dir.join("sync_errors.log");
    if std::fs::metadata(&log_path).is_ok_and(|m| m.len() >= SYNC_ERROR_LOG_MAX_BYTES) {
        let _ = std::fs::rename(&log_path, dir.join("sync_errors.log.1"));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    if let Ok(mut f) = opts.open(&log_path) {
        let _ = writeln!(f, "[{}] {}", now_ms(), msg.as_ref());
    }
}

pub(crate) fn new_keypair() -> Result<Keypair, String> {
    let mut zp = Zproto::new().map_err(|e| e.to_string())?;
    zp.keypair().map_err(|e| e.to_string())
}

pub(crate) fn load_ik(ctx: &EngineContext) -> Result<Keypair, String> {
    use base64::Engine as _;
    let decode = |s: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(s)
            .unwrap_or_default()
    };
    if let Some(raw) = ctx.db.setting("sync_ik")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        let pub_key = v
            .get("pub")
            .and_then(|x| x.as_str())
            .map(decode)
            .unwrap_or_default();
        let priv_key = v
            .get("priv")
            .and_then(|x| x.as_str())
            .map(decode)
            .unwrap_or_default();
        if pub_key.len() == 33 && priv_key.len() == 32 {
            return Ok(Keypair {
                public_key: pub_key,
                private_key: priv_key,
            });
        }
    }
    let kp = new_keypair()?;
    let value = serde_json::json!({
        "pub": core_sync::b64(&kp.public_key),
        "priv": core_sync::b64(&kp.private_key),
    })
    .to_string();
    ctx.db.set_setting("sync_ik", &value);
    Ok(kp)
}

pub(crate) fn device_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "Zaly".into())
}
