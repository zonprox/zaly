//! Schema initialization, backward-compatible column migrations, FTS5 triggers, and maintenance.

pub mod optimize;

use crate::sqlite::Db;
use crate::sqlite::repos::{record_deleted_tombstones_in_conn, update_message_reactions_by_ids};

pub(crate) use optimize::{
    FTS5_CREATE_BG_TRIGGERS_DDL, FTS5_CREATE_MAIN_TRIGGERS_DDL, FTS5_DROP_BG_TRIGGERS_DDL,
    FTS5_DROP_MAIN_TRIGGERS_DDL, PARTIAL_INDEX_DDLS, cleanup_duplicate_messages,
    cleanup_recalled_notices, ensure_archive_partial_index_in_conn, load_fts_ready_from_conn,
    load_partial_idx_ready_from_conn, prune_empty_synced_conversations_in_conn,
    repair_synced_message_labels_in_conn,
};

const V001_SCHEMA_SQL: &str = include_str!("v001_schema.sql");

pub(crate) fn init_schema(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch(V001_SCHEMA_SQL)
        .map_err(|e| e.to_string())?;

    // Ensure CR-07 sync recovery tables and indexes exist on pre-existing databases too.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sync_gaps (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             from_ts INTEGER NOT NULL,
             to_ts INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_sync_gaps_from_to ON sync_gaps(from_ts, to_ts);
         CREATE TABLE IF NOT EXISTS sync_failed_partitions (
             partition_key TEXT PRIMARY KEY,
             from_ts INTEGER NOT NULL DEFAULT 0,
             err_code INTEGER NOT NULL DEFAULT 0,
             retries INTEGER NOT NULL DEFAULT 0,
             updated_at INTEGER NOT NULL DEFAULT 0
         );",
    )
    .map_err(|e| e.to_string())?;

    // One-time migration of the legacy `settings['deleted_msg_ids']` array into `deleted_tombstones`.
    if let Ok(raw_legacy_del) = conn.query_row(
        "SELECT value FROM settings WHERE key = 'deleted_msg_ids'",
        [],
        |r| r.get::<_, String>(0),
    ) {
        if let Ok(legacy_list) = serde_json::from_str::<Vec<String>>(&raw_legacy_del) {
            let _ = record_deleted_tombstones_in_conn(conn, &legacy_list);
        }
        let _ = conn.execute("DELETE FROM settings WHERE key = 'deleted_msg_ids'", []);
    }

    // Auto-upgrade legacy `reaction_actions` table (which only had 1 `action_id` column):
    // recreate all 7 columns + clear double-counted legacy `messages.reactions`.
    let ra_has_msg_id: bool = conn
        .prepare("PRAGMA table_info(reaction_actions)")
        .and_then(|mut s| {
            let cols: Vec<String> = s
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            Ok(cols.iter().any(|c| c == "msg_id"))
        })
        .unwrap_or(true);
    if !ra_has_msg_id {
        let _ = conn.execute_batch(
            "DROP TABLE IF EXISTS reaction_actions;
             CREATE TABLE reaction_actions (
                 action_id TEXT PRIMARY KEY,
                 msg_id TEXT NOT NULL DEFAULT '',
                 cli_msg_id TEXT NOT NULL DEFAULT '',
                 icon TEXT NOT NULL DEFAULT '',
                 uid TEXT NOT NULL DEFAULT '',
                 removed INTEGER NOT NULL DEFAULT 0,
                 ts INTEGER NOT NULL DEFAULT 0
             );
             UPDATE messages SET reactions = NULL;",
        );
    }
    let _ = conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_ra_msg ON reaction_actions(msg_id);
         CREATE INDEX IF NOT EXISTS idx_ra_cli ON reaction_actions(cli_msg_id);",
    );
    let _ = conn.execute(
        "ALTER TABLE reaction_actions ADD COLUMN thread_id TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_ra_thread_msg ON reaction_actions(thread_id, msg_id);
         CREATE INDEX IF NOT EXISTS idx_ra_thread_cli ON reaction_actions(thread_id, cli_msg_id);",
    );
    let _ = conn.execute(
        "ALTER TABLE deleted_tombstones ADD COLUMN thread_id TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = conn.execute(
        "ALTER TABLE deleted_tombstones ADD COLUMN is_remote INTEGER NOT NULL DEFAULT 0",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_dt_thread_at ON deleted_tombstones(thread_id, is_remote, deleted_at DESC)",
        [],
    );

    // Deduplicate historical records where older versions stored both `actionId` (`18...` from WS 612)
    // and `msgId` (`85...` from queue 610/611) for the same reaction event, then recompute `messages.reactions`.
    {
        let affected: Vec<(String, String)> = conn
            .prepare(
                "SELECT DISTINCT a.msg_id, a.cli_msg_id FROM reaction_actions a
                 WHERE a.action_id LIKE '18%'
                   AND EXISTS (
                       SELECT 1 FROM reaction_actions b
                       WHERE b.msg_id = a.msg_id
                         AND b.uid = a.uid
                         AND b.icon = a.icon
                         AND b.removed = a.removed
                         AND b.action_id NOT LIKE '18%'
                   )",
            )
            .and_then(|mut s| {
                Ok(
                    s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                        .filter_map(Result::ok)
                        .collect(),
                )
            })
            .unwrap_or_default();
        if !affected.is_empty() {
            let _ = conn.execute(
                "DELETE FROM reaction_actions
                 WHERE action_id LIKE '18%'
                   AND EXISTS (
                       SELECT 1 FROM reaction_actions b
                       WHERE b.msg_id = reaction_actions.msg_id
                         AND b.uid = reaction_actions.uid
                         AND b.icon = reaction_actions.icon
                         AND b.removed = reaction_actions.removed
                         AND b.action_id NOT LIKE '18%'
                   )",
                [],
            );
            for (mid, cid) in affected {
                if let Some(map) = Db::recompute_reactions_from_ledger(conn, &mid, &cid) {
                    let json = serde_json::to_string(&map).unwrap_or_else(|_| "{}".into());
                    let _ = update_message_reactions_by_ids(conn, &mid, &cid, &json);
                }
            }
        }
    }

    // Backward-compatible columns added across schema versions (ignore duplicate-column errors).
    for ddl in [
        "ALTER TABLE messages ADD COLUMN msg_id TEXT",
        "ALTER TABLE messages ADD COLUMN cli_msg_id TEXT",
        "ALTER TABLE messages ADD COLUMN starred INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE messages ADD COLUMN msg_type TEXT",
        "ALTER TABLE messages ADD COLUMN content TEXT",
        "ALTER TABLE messages ADD COLUMN reactions TEXT",
        "ALTER TABLE messages ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE messages ADD COLUMN trashed INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE messages ADD COLUMN sender_uid TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE conversations ADD COLUMN last_seen_ts INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE conversations ADD COLUMN last_seen_msg_id TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE conversations ADD COLUMN member_count INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE conversations ADD COLUMN pin_salt TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE conversations ADD COLUMN pin_hash TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE conversations ADD COLUMN member_avatars TEXT NOT NULL DEFAULT ''",
        "ALTER TABLE conversations ADD COLUMN replied INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE local_files ADD COLUMN pinned_recall INTEGER NOT NULL DEFAULT 0",
    ] {
        let _ = conn.execute(ddl, []);
    }
    let _ = conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_lf_thread_msg ON local_files(thread_id, msg_id);
         CREATE INDEX IF NOT EXISTS idx_lf_pinned_lru ON local_files(pinned_recall, last_accessed_at ASC);",
    );

    // Drop redundant/overlapping indexes.
    let _ = conn.execute("DROP INDEX IF EXISTS idx_messages_thread", []);
    let _ = conn.execute("DROP INDEX IF EXISTS idx_messages_thread_msgid", []);
    let _ = conn.execute("DROP INDEX IF EXISTS idx_messages_thread_climid", []);

    let partial_idx_v2 = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'partial_idx_v2'",
            [],
            |r| r.get::<_, String>(0),
        )
        .map(|v| v == "1")
        .unwrap_or(false);
    if !partial_idx_v2 {
        let _ = conn.execute("DROP INDEX IF EXISTS idx_messages_thread_type_ts", []);
    }
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_messages_msgid_only ON messages(msg_id) WHERE msg_id IS NOT NULL",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_messages_climid_only ON messages(cli_msg_id) WHERE cli_msg_id IS NOT NULL",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_messages_thread_type_ts ON messages(thread_id, msg_type, ts DESC) WHERE msg_type IS NOT NULL",
        [],
    );
    if !partial_idx_v2 {
        let _ = conn.execute(
            "INSERT INTO settings (key, value) VALUES ('partial_idx_v2', '1')
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        );
    }
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_messages_thread_ts_id ON messages(thread_id, ts DESC, id DESC)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_messages_sender ON messages(sender)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_messages_sender_uid ON messages(sender_uid)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_messages_ts ON messages(ts DESC)",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_messages_reminders_ts ON messages(ts DESC) WHERE msg_type IN ('chat.ecard', 'webchat')",
        [],
    );
    ensure_archive_partial_index_in_conn(conn);

    // One-time backfill of `sender_uid` from `sender` for rows storing a numeric UID or 32-char globalId.
    let sender_uid_done = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'sender_uid_v1'",
            [],
            |r| r.get::<_, String>(0),
        )
        .map(|v| v == "1")
        .unwrap_or(false);
    if !sender_uid_done {
        let _ = conn.execute(
            "UPDATE messages
             SET sender_uid = trim(sender)
             WHERE sender_uid = ''
               AND sender IS NOT NULL
               AND trim(sender) != ''
               AND trim(sender) != '0'
               AND (
                   (length(trim(sender)) >= 4 AND trim(sender) NOT GLOB '*[^0-9]*')
                   OR (length(trim(sender)) = 32 AND trim(sender) NOT GLOB '*[^0-9A-Za-z]*')
               )",
            [],
        );
        let _ = conn.execute(
            "INSERT INTO settings (key, value) VALUES ('sender_uid_v1', '1')
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        );
    }

    // Run full-table cleanup only once for large DBs (> 2,000 messages) for fast startup.
    let msg_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
        .unwrap_or(0);
    let maint_done: bool = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'db_maint_done_v1'",
            [],
            |r| r.get::<_, String>(0),
        )
        .map(|v| v == "1")
        .unwrap_or(false);
    if msg_count <= 2000 || !maint_done {
        cleanup_duplicate_messages(conn);
        cleanup_recalled_notices(conn);
        optimize::cleanup_delete_notices(conn);
        prune_empty_synced_conversations_in_conn(conn);
        repair_synced_message_labels_in_conn(conn);
        if msg_count > 2000 {
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES ('db_maint_done_v1', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            );
        }
    }

    // FTS5 v2 external-content index (`text`, `thread_id`).
    let fts_v2_schema = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'fts5_schema_v2'",
            [],
            |r| r.get::<_, String>(0),
        )
        .map(|v| v == "1")
        .unwrap_or(false);
    if !fts_v2_schema {
        let _ = conn.execute_batch(
            "DROP TRIGGER IF EXISTS messages_ai;
             DROP TRIGGER IF EXISTS messages_ad;
             DROP TRIGGER IF EXISTS messages_au;
             DROP TRIGGER IF EXISTS messages_fts_bg_ad;
             DROP TRIGGER IF EXISTS messages_fts_bg_au;
             DROP TABLE IF EXISTS messages_fts;
             DELETE FROM settings WHERE key IN ('fts5_ready_v1', 'fts5_ready_v2', 'fts5_cursor_id');",
        );
    }
    let _ = conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
             text,
             thread_id,
             content='messages',
             content_rowid='id',
             tokenize='unicode61 remove_diacritics 2'
         );",
    );
    if !fts_v2_schema {
        let _ = conn.execute(
            "INSERT INTO settings (key, value) VALUES ('fts5_schema_v2', '1')
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        );
    }

    // FTS5 trigger state machine: avoid duplicate rowid inserts during large DB backfill.
    if msg_count <= 5000 {
        if !load_partial_idx_ready_from_conn(conn) {
            for ddl in PARTIAL_INDEX_DDLS {
                let _ = conn.execute(ddl, []);
            }
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES ('partial_idx_v1', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            );
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES ('partial_idx_archive_v1', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            );
        }
        let _ = conn.execute_batch(FTS5_DROP_BG_TRIGGERS_DDL);
        if !load_fts_ready_from_conn(conn)
            && conn
                .execute(
                    "INSERT INTO messages_fts(messages_fts) VALUES('rebuild')",
                    [],
                )
                .is_ok()
        {
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES ('fts5_ready_v2', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            );
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES ('fts5_cursor_id', '0')
                 ON CONFLICT(key) DO UPDATE SET value = '0'",
                [],
            );
        }
        let _ = conn.execute_batch(FTS5_CREATE_MAIN_TRIGGERS_DDL);
    } else if load_fts_ready_from_conn(conn) {
        let _ = conn.execute_batch(FTS5_DROP_BG_TRIGGERS_DDL);
        let _ = conn.execute_batch(FTS5_CREATE_MAIN_TRIGGERS_DDL);
    } else {
        let _ = conn.execute_batch(FTS5_DROP_MAIN_TRIGGERS_DDL);
        let cur: i64 = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'fts5_cursor_id'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        if cur <= 0 {
            let _ = conn.execute(
                "INSERT INTO messages_fts(messages_fts) VALUES('delete-all')",
                [],
            );
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES ('fts5_cursor_id', '0')
                 ON CONFLICT(key) DO UPDATE SET value = '0'",
                [],
            );
        }
        let _ = conn.execute_batch(FTS5_CREATE_BG_TRIGGERS_DDL);
    }

    // Ensure `sqlite_stat1` is populated so the query planner uses single-column ID indexes.
    let analyzed_done = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'analyzed_v1'",
            [],
            |r| r.get::<_, String>(0),
        )
        .map(|v| v == "1")
        .unwrap_or(false);
    let stat1_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM sqlite_stat1", [], |r| r.get(0))
        .unwrap_or(0);
    if msg_count > 0 && (!analyzed_done || stat1_rows == 0) {
        let _ = conn.execute_batch("ANALYZE;");
        let _ = conn.execute(
            "INSERT INTO settings (key, value) VALUES ('analyzed_v1', '1')
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        );
    }
    Ok(())
}
