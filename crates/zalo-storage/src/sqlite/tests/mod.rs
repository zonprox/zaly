//! Migrated SQLCipher, schema, FTS5, and storage invariant tests (`TempDir` shared fixture).

mod critical_invariants;
mod hardening_m4;
mod m2a_invariants;
mod maintenance_and_metadata;
mod messages_and_dedupe;
mod regression_invariants;
mod schema_and_conversations;
mod search_and_security;
mod search_filtered_and_keyring;
mod sync_and_reactions;

use std::sync::Arc;

use zalo_domain::ports::storage::{
    ConversationLastPatch, ConversationRepository, LocalFileRepository, MessageRepository,
    SearchRepository, SettingsRepository, StorageLifecyclePort, StoredMessageRow,
    SyncStateRepository, TodoRepository,
};

use crate::sqlite::Db;
use crate::sqlite::testutil::TempDir;
use crate::vault::Vault;
use zalo_domain::model::LocalFileRow;
use zalo_domain::ports::vault::SecretVaultPort;

#[test]
fn storage_and_vault_port_traits_work_through_trait_objects() {
    let dir = TempDir::new("port-traits");
    let db = Arc::new(Db::open(&dir.0).expect("open db"));

    let lifecycle: &dyn StorageLifecyclePort = db.as_ref();
    let messages: &dyn MessageRepository = db.as_ref();
    let convs: &dyn ConversationRepository = db.as_ref();
    let search: &dyn SearchRepository = db.as_ref();
    let sync: &dyn SyncStateRepository = db.as_ref();
    let files: &dyn LocalFileRepository = db.as_ref();
    let settings: &dyn SettingsRepository = db.as_ref();
    let todos: &dyn TodoRepository = db.as_ref();
    let vault_port: &dyn SecretVaultPort = &Vault;

    assert_eq!(lifecycle.current_owner_uid(), None);
    assert!(lifecycle.current_db_gen() >= 1);
    settings.set_setting("theme", "dark");
    assert_eq!(settings.setting("theme").as_deref(), Some("dark"));

    convs.remember_conversation("u1", "Alice", "", "user");
    let inserted = messages
        .cache_message(&StoredMessageRow {
            thread_id: "u1".into(),
            direction: "them".into(),
            sender: "Alice".into(),
            sender_uid: "u1".into(),
            text: "Hello port trait world".into(),
            ts: 1000,
            msg_id: Some("m1".into()),
            cli_msg_id: Some("c1".into()),
            msg_type: "webchat".into(),
            content: String::new(),
        })
        .expect("cache_message");
    assert!(inserted);
    assert_eq!(messages.message_count(), 1);
    assert_eq!(messages.history("u1", None, 10).len(), 1);
    assert_eq!(
        search.search_messages(Some("u1"), "port trait", 10).len(),
        1
    );

    convs.update_conversation_last(&ConversationLastPatch {
        id: "u1".into(),
        conv_type: "user".into(),
        text: "Hello port trait world".into(),
        msg_type: "webchat".into(),
        ts: 1000,
        msg_id: "m1".into(),
        cli_msg_id: "c1".into(),
    });
    assert!(convs.bump_unread("u1", 2000));
    convs.mark_thread_read("u1");
    convs.set_conversation_pin("u1", Some("2468"));
    assert!(convs.verify_conversation_pin_status("u1", "2468"));
    assert!(!convs.verify_conversation_pin_status("u1", "0000"));
    assert_eq!(convs.is_conversation_hidden("u1"), Ok(false));

    sync.upsert_sync_watermark("u1", 100, 1000, true);
    assert_eq!(
        sync.get_sync_watermarks().get("u1"),
        Some(&(100, 1000, true))
    );

    let todo = todos
        .insert_todo("Verify Phase 2B", 0, "u_public")
        .expect("todo");
    assert_eq!(todos.list_todos().len(), 1);
    todos.toggle_todo(&todo.id, true).expect("toggle");
    todos.delete_todo(&todo.id).expect("delete");
    assert!(todos.list_todos().is_empty());

    let local_path = dir.0.join("sample.txt");
    std::fs::write(&local_path, b"hello").expect("write sample");
    files.upsert_local_file(&LocalFileRow {
        file_key: "k1".into(),
        thread_id: "u1".into(),
        msg_id: "m1".into(),
        kind: "file".into(),
        file_name: "sample.txt".into(),
        local_path: local_path.to_string_lossy().into_owned(),
        size_bytes: 5,
        downloaded_at: 1000,
        last_accessed_at: 1000,
    });
    assert!(files.lookup_local_file("k1").is_some());
    assert_eq!(files.delete_local_files_for_threads(&["u1".into()]), 1);

    vault_port.harden_data_dir(&dir.0);
    lifecycle.shrink_memory();
    lifecycle.run_pragma_optimize();
}
