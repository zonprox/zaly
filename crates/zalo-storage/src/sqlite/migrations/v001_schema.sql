CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    thread_id TEXT NOT NULL,
    direction TEXT NOT NULL,
    sender TEXT,
    text TEXT NOT NULL,
    ts INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS user_names (
    uid TEXT PRIMARY KEY,
    name TEXT NOT NULL
);

-- Synced conversation registry (sync-v2 / preload / cache). Contains no secrets;
-- `last_text` is only a short sidebar display preview.
CREATE TABLE IF NOT EXISTS conversations (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    avatar TEXT NOT NULL DEFAULT '',
    conv_type TEXT NOT NULL DEFAULT 'unknown',
    hidden INTEGER NOT NULL DEFAULT 0,
    muted INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0,
    last_ts INTEGER NOT NULL DEFAULT 0,
    last_msg_id TEXT NOT NULL DEFAULT '',
    last_cli_msg_id TEXT NOT NULL DEFAULT '',
    last_text TEXT NOT NULL DEFAULT '',
    last_msg_type TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL DEFAULT 0
);

-- Per-recipient delivered/seen watermarks by conversation
-- (tracked by the highest globalMsgId per member).
CREATE TABLE IF NOT EXISTS conv_msg_status (
    thread_id TEXT NOT NULL,
    uid TEXT NOT NULL,
    seen_msg_id INTEGER NOT NULL DEFAULT 0,
    deliver_msg_id INTEGER NOT NULL DEFAULT 0,
    updated_ts INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (thread_id, uid)
);

-- Local task/to-do fallback table when server board-wpa returns -69.
CREATE TABLE IF NOT EXISTS local_todos (
    id TEXT PRIMARY KEY,
    content TEXT NOT NULL,
    done INTEGER NOT NULL DEFAULT 0,
    thread_id TEXT NOT NULL DEFAULT '',
    due_ms INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT 0
);

-- Incremental sync watermarks per conversation partition_key.
CREATE TABLE IF NOT EXISTS sync_watermarks (
    partition_key TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL DEFAULT '',
    synced_min_ts INTEGER NOT NULL DEFAULT 0,
    synced_max_ts INTEGER NOT NULL DEFAULT 0,
    full_synced INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);

-- Reaction event ledger (prevents double-counting action_id across restarts and preserves
-- reactions arriving before the target message is synced into `messages`).
CREATE TABLE IF NOT EXISTS reaction_actions (
    action_id TEXT PRIMARY KEY,
    msg_id TEXT NOT NULL DEFAULT '',
    cli_msg_id TEXT NOT NULL DEFAULT '',
    icon TEXT NOT NULL DEFAULT '',
    uid TEXT NOT NULL DEFAULT '',
    removed INTEGER NOT NULL DEFAULT 0,
    ts INTEGER NOT NULL DEFAULT 0
);

-- Account-scoped local file/media cache index (`accounts/<uid>/files/...`)
-- for collision avoidance, CDN token reuse, and per-thread storage accounting.
CREATE TABLE IF NOT EXISTS local_files (
    file_key TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL DEFAULT '',
    msg_id TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL DEFAULT 'file',
    file_name TEXT NOT NULL DEFAULT '',
    local_path TEXT NOT NULL DEFAULT '',
    size_bytes INTEGER NOT NULL DEFAULT 0,
    downloaded_at INTEGER NOT NULL DEFAULT 0,
    last_accessed_at INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_lf_thread ON local_files(thread_id);
CREATE INDEX IF NOT EXISTS idx_lf_kind ON local_files(kind);

-- Deleted message tombstones pruned by `deleted_at DESC`
-- (replaces legacy `settings['deleted_msg_ids']` JSON array).
CREATE TABLE IF NOT EXISTS deleted_tombstones (
    tomb_key TEXT PRIMARY KEY,
    deleted_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_deleted_tombstones_at ON deleted_tombstones(deleted_at DESC);

-- Local deletion cutoffs per thread (prevents preload/sync resurrection of older messages/OAs).
CREATE TABLE IF NOT EXISTS deleted_threads (
    thread_id TEXT PRIMARY KEY,
    deleted_at_ms INTEGER NOT NULL
);

-- Per-thread composer drafts persisted across thread switches and restarts.
CREATE TABLE IF NOT EXISTS thread_drafts (
    thread_id TEXT PRIMARY KEY,
    draft_text TEXT NOT NULL,
    fmt_json TEXT NOT NULL,
    quote_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

-- Persisted saved album folder paths across restarts.
CREATE TABLE IF NOT EXISTS saved_albums (
    album_key TEXT PRIMARY KEY,
    saved_dir TEXT NOT NULL,
    saved_at INTEGER NOT NULL
);

-- Persisted offline WS sync gap intervals (epoch ms) for Sync-v2 gap recovery.
CREATE TABLE IF NOT EXISTS sync_gaps (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    from_ts INTEGER NOT NULL,
    to_ts INTEGER NOT NULL
);

-- Persisted Sync-v2 failed partition checkpoints for bounded retries across restarts.
CREATE TABLE IF NOT EXISTS sync_failed_partitions (
    partition_key TEXT PRIMARY KEY,
    from_ts INTEGER NOT NULL DEFAULT 0,
    err_code INTEGER NOT NULL DEFAULT 0,
    retries INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);
