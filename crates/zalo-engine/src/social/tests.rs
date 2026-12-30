//! Migrated unit tests for social profiles, groups, friends, and requests (`zalo-app/src/chat.rs` + `api.rs`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use zalo_domain::model::conversation::ConversationRow;
use zalo_storage::Db;

use super::friends::{normalize_incoming_requests, parse_related_group_ids};
use super::groups::{build_group_setting_params, normalize_group_info, normalize_group_info_map};
use super::profile::{merge_profile_extra, normalize_own_profile, normalize_user_profile_json};
use crate::context::EngineContext;
use crate::messaging::threads::build_friend_thread_row;
use crate::messaging::threads_enrich::collect_getlg_groups;
use crate::messaging::threads_merge::{MergeSourcesInput, merge_thread_sources};
use crate::wire_mappers::social::me_profile_from;

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("zaly-social-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn normalize_group_info_map_matches_each_grid_key() {
    // Batched getmg-v2: each gid must map to its corresponding group.
    let raw = json!({
        "data": {
            "gridInfoMap": {
                "2000000000000000001": {"name": "Group A", "totalMember": 3},
                "1234567890123456789": {"name": "Group B", "avt": "https://avt/b.jpg"}
            }
        }
    });
    let map = normalize_group_info_map(&raw);
    assert_eq!(map.len(), 2);
    assert_eq!(
        map.get("2000000000000000001").unwrap()["name"],
        json!("Group A")
    );
    assert_eq!(
        map.get("1234567890123456789").unwrap()["avatar"],
        json!("https://avt/b.jpg")
    );
    // Variant `groupInfoMap` shape (server field rename) remains readable.
    let alt = json!({
        "data": {"groupInfoMap": {"g9": {"name": "Group C"}}}
    });
    let map = normalize_group_info_map(&alt);
    assert_eq!(map.get("g9").unwrap()["name"], json!("Group C"));
    // Malformed shape returns empty map without panicking.
    assert!(normalize_group_info_map(&json!({"error_code": 999})).is_empty());
}

#[test]
fn normalizes_members_and_puts_admins_first() {
    let raw = json!({
        "data": {
            "gridInfoMap": {
                "123": {
                    "name": "Test Group",
                    "avt": "https://example.test/g.jpg",
                    "totalMember": 3,
                    "creatorId": "u1",
                    "adminIds": ["u1"],
                    "members": [
                        {"id": "u2", "dName": "Bob", "avatar": "a2"},
                        {"id": "u1", "dName": "Alice", "avatar": "a1"},
                        {"id": "u3"}
                    ]
                }
            }
        }
    });
    let out = normalize_group_info(&raw, "123");
    assert_eq!(out["name"], "Test Group");
    assert_eq!(out["total"], 3);
    let members = out["members"].as_array().unwrap();
    assert_eq!(members.len(), 3);
    assert_eq!(members[0]["uid"], "u1");
    assert_eq!(members[0]["admin"], true);
    assert_eq!(members[1]["admin"], false);
    assert_eq!(members[2]["name"], "u3");
}

#[test]
fn rejects_mismatched_grid_key_without_cross_contamination() {
    let raw = json!({
        "data": {"gridInfoMap": {"999": {"name": "Other", "members": []}}}
    });
    let out = normalize_group_info(&raw, "123");
    assert_eq!(out["name"], "");
    assert_eq!(out["id"], "123");
    assert!(out["members"].as_array().unwrap().is_empty());
}

#[test]
fn normalize_group_info_extracts_creator_admins_setting_and_member_avatars() {
    let raw = json!({
        "data": {
            "gridInfoMap": {
                "g55": {
                    "name": "Settings Group",
                    "avt": "",
                    "totalMember": 5,
                    "creatorId": "u1",
                    "adminIds": ["u1", "u2"],
                    "setting": {
                        "blockName": 1,
                        "signAdminMsg": 1,
                        "setTopicOnly": 0,
                        "enableMsgHistory": 1,
                        "lockCreatePost": true,
                        "lockCreatePoll": 0,
                        "lockSendMsg": 1,
                        "joinAppr": 1,
                        "addMemberOnly": 0,
                        "bannFeature": 0,
                        "dirtyMedia": 1,
                        "banDuration": 24
                    },
                    "linkDetail": { "enabled": 1 },
                    "currentMems": [
                        {"id": "u1", "dName": "A", "avatar": "https://avt/1.jpg"},
                        {"id": "u2", "dName": "B", "avatar": "https://avt/default"},
                        {"id": "u3", "dName": "C", "avatar": "https://avt/2.jpg"},
                        {"id": "u4", "dName": "D", "avatar": "https://avt/3.jpg"},
                        {"id": "u5", "dName": "E", "avatar": "https://avt/4.jpg"},
                        {"id": "u6", "dName": "F", "avatar": "https://avt/5.jpg"}
                    ]
                }
            }
        }
    });
    let out = normalize_group_info(&raw, "g55");
    assert_eq!(out["creator_id"], "u1");
    assert_eq!(out["admin_ids"], json!(["u1", "u2"]));
    assert_eq!(out["setting"]["blockName"], true);
    assert_eq!(out["setting"]["signAdminMsg"], true);
    assert_eq!(out["setting"]["setTopicOnly"], false);
    assert_eq!(out["setting"]["enableMsgHistory"], true);
    assert_eq!(out["setting"]["lockCreatePost"], true);
    assert_eq!(out["setting"]["lockCreatePoll"], false);
    assert_eq!(out["setting"]["lockSendMsg"], true);
    assert_eq!(out["setting"]["joinAppr"], true);
    assert_eq!(out["setting"]["addMemberOnly"], false);
    assert_eq!(out["setting"]["enableLink"], true);
    assert_eq!(out["setting"]["dirtyMedia"], true);
    assert_eq!(out["setting"]["banDuration"], 24);
    assert_eq!(
        out["member_avatars"],
        json!([
            "https://avt/1.jpg",
            "https://avt/2.jpg",
            "https://avt/3.jpg",
            "https://avt/4.jpg"
        ])
    );
}

#[test]
fn build_group_setting_params_merges_single_toggle_without_clobbering() {
    let current = json!({
        "blockName": true,
        "signAdminMsg": true,
        "addMemberOnly": false,
        "setTopicOnly": true,
        "enableMsgHistory": true,
        "lockCreatePost": false,
        "lockCreatePoll": true,
        "joinAppr": true,
        "lockSendMsg": false,
        "bannFeature": false,
        "dirtyMedia": true,
        "banDuration": 12
    });
    let patch = json!({
        "lockSendMsg": true
    });
    let params = build_group_setting_params("g77", &current, &patch);
    assert_eq!(params["grid"], "g77");
    assert_eq!(params["lockSendMsg"], 1);
    assert_eq!(params["blockName"], 1);
    assert_eq!(params["signAdminMsg"], 1);
    assert_eq!(params["addMemberOnly"], 0);
    assert_eq!(params["setTopicOnly"], 1);
    assert_eq!(params["enableMsgHistory"], 1);
    assert_eq!(params["lockCreatePost"], 0);
    assert_eq!(params["lockCreatePoll"], 1);
    assert_eq!(params["joinAppr"], 1);
    assert_eq!(params["dirtyMedia"], 1);
    assert_eq!(params["banDuration"], 12);
}

#[test]
fn collect_getlg_groups_leaves_last_empty_and_extracts_member_avatars() {
    let dir = temp_dir("getlg");
    let ctx = EngineContext::new_headless(dir.clone()).expect("headless ctx");
    let arr = vec![
        json!({
            "groupId": "g_str_list",
            "name": "String Avatar Group",
            "totalMember": 12,
            "avt": "",
            "avtList": [
                "https://avt/a.jpg",
                "https://avt/default",
                "",
                "https://avt/b.jpg",
                "https://avt/c.jpg",
                "https://avt/d.jpg",
                "https://avt/e.jpg"
            ]
        }),
        json!({
            "groupId": "g_obj_list",
            "name": "Object Avatar Group",
            "totalMember": 4,
            "avt": "https://avt/g.jpg",
            "memList": [
                {"avatar": "https://avt/m1.jpg"},
                {"avt": "https://avt/m2.jpg"},
                {"avt": "https://avt/default"}
            ]
        }),
    ];
    let mut out = Vec::new();
    let ids = collect_getlg_groups(&ctx, &arr, &mut out);
    assert_eq!(ids, vec!["g_str_list", "g_obj_list"]);
    assert_eq!(out.len(), 2);
    assert_eq!(
        out[0]["last"], "",
        "must not synthesize a fake member-count preview"
    );
    assert_eq!(out[0]["member"], 12);
    assert_eq!(out[0]["isFriend"], false);
    assert_eq!(
        out[0]["memberAvatars"],
        json!([
            "https://avt/a.jpg",
            "https://avt/b.jpg",
            "https://avt/c.jpg",
            "https://avt/d.jpg"
        ])
    );
    assert_eq!(out[1]["last"], "");
    assert_eq!(
        out[1]["memberAvatars"],
        json!(["https://avt/m1.jpg", "https://avt/m2.jpg"])
    );
    let rows = ctx.db.conversations();
    let g1 = rows
        .iter()
        .find(|r| r.id == "g_str_list")
        .expect("g_str_list in db");
    assert_eq!(g1.member_avatars.len(), 4);
    assert_eq!(g1.member_avatars[0], "https://avt/a.jpg");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn friend_rows_and_merge_set_is_friend_and_overlay_member_avatars() {
    let dir = temp_dir("isfriend");
    let db = Db::open(&dir).expect("db");

    let friend_row = build_friend_thread_row(
        &json!({"status": "online"}),
        "u_friend",
        "Alice",
        "https://avt/an.jpg",
        0,
        false,
        false,
    );
    let oa_row = build_friend_thread_row(
        &json!({}),
        "u_oa",
        "News OA",
        "https://avt/oa.jpg",
        5,
        true,
        false,
    );
    let cloud_row =
        build_friend_thread_row(&json!({}), "u_cloud", "My Documents", "", 0, false, true);
    assert_eq!(friend_row["isFriend"], true);
    assert_eq!(oa_row["isFriend"], false);
    assert_eq!(cloud_row["isFriend"], false);

    let g_reg = ConversationRow {
        id: "g_persisted".into(),
        name: "Persisted Group".into(),
        conv_type: "group".into(),
        last_text: "Hello group".into(),
        last_ts: 5000,
        member_count: 5,
        member_avatars: vec!["https://avt/1.jpg".into(), "https://avt/2.jpg".into()],
        pinned: false,
        ..Default::default()
    };
    let stranger_reg = ConversationRow {
        id: "u_stranger".into(),
        name: "Stranger User".into(),
        conv_type: "user".into(),
        last_text: "Hello".into(),
        last_ts: 4000,
        pinned: false,
        ..Default::default()
    };
    let registry = vec![g_reg, stranger_reg];

    let mut out = vec![
        friend_row,
        oa_row,
        cloud_row,
        json!({"id": "g_persisted", "name": "Persisted Group", "group": true, "last": ""}),
    ];
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &Default::default(),
        unread: &Default::default(),
        watermarks: &Default::default(),
        registry: &registry,
        db: &db,
        me_uid: "me1",
        names: &Default::default(),
        group_ids: &Default::default(),
    });
    let g = out.iter().find(|t| t["id"] == "g_persisted").unwrap();
    assert_eq!(
        g["memberAvatars"],
        json!(["https://avt/1.jpg", "https://avt/2.jpg"])
    );
    let s = out.iter().find(|t| t["id"] == "u_stranger").unwrap();
    assert_eq!(s["isFriend"], false);
    assert_eq!(s["derived"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reads_data_profile_fields() {
    let raw = json!({
        "error_message": "Successful",
        "data": {"profile": {
            "userId": "8812345678901234567",
            "globalId": "g-abc",
            "displayName": "Alice Nguyen",
            "avatar": "https://s120-ava-talk.zadn.vn/ava.jpg",
            "status": "Good morning",
        }}
    });
    let out = normalize_own_profile(&raw, "000");
    assert_eq!(out["uid"], "8812345678901234567");
    assert_eq!(out["global"], "g-abc");
    assert_eq!(out["name"], "Alice Nguyen");
    assert_eq!(out["avatar"], "https://s120-ava-talk.zadn.vn/ava.jpg");
    assert_eq!(out["status"], "Good morning");
}

#[test]
fn falls_back_to_session_uid_and_zalo_name() {
    // Missing displayName falls back to zaloName; missing userId falls back to session uid.
    let raw = json!({
        "data": {"profile": {"zaloName": "Bob", "avt": "https://a.zdn.vn/b.jpg"}}
    });
    let out = normalize_own_profile(&raw, "sess-uid");
    assert_eq!(out["uid"], "sess-uid");
    assert_eq!(out["name"], "Bob");
    assert_eq!(out["avatar"], "https://a.zdn.vn/b.jpg");
    assert_eq!(out["global"], "");
    assert_eq!(out["status"], "");
}

#[test]
fn empty_profile_keeps_all_fields_empty() {
    let out = normalize_own_profile(&json!({}), "u1");
    assert_eq!(out["uid"], "u1");
    assert_eq!(out["name"], "u1");
    assert_eq!(out["avatar"], "");
    assert_eq!(out["global"], "");
    assert_eq!(out["status"], "");
}

#[test]
fn sanitizes_default_avatar_and_epoch_sdob() {
    let raw = json!({
        "data": {"profile": {
            "userId": "636",
            "displayName": "Dollar",
            "avatar": "https://s160-ava-talk.zadn.vn/default",
            "cover": "https://cover-talk.zadn.vn/default",
            "dob": 0,
            "sdob": "01/01/1970"
        }}
    });
    let out = normalize_own_profile(&raw, "636");
    assert_eq!(out["avatar"], "");
    assert_eq!(out["cover"], "");
    assert_eq!(out["sdob"], "");
}

#[test]
fn detects_my_documents_as_cloud_and_oa_with_oainfo() {
    let my_docs = json!({
        "userId": "4511173271240897382",
        "displayName": "My Documents",
        "zaloName": "Truyền File",
        "username": "t_m7e0gb8n8z",
        "avatar": "https://res-zalo.zadn.vn/zds/v1.0.158/zds_cic_my_documents_container_56.png",
        "type": 0
    });
    let (p_doc, _) = normalize_user_profile_json(&my_docs, "");
    assert_eq!(p_doc["cloud"], true);
    assert_eq!(p_doc["oa"], false);
    assert_eq!(p_doc["name"], "My Documents");

    let oa_account = json!({
        "userId": "3598357340985395475",
        "displayName": "Daily News OA",
        "avatar": "https://s120-ava-talk.zadn.vn/oa.jpg",
        "type": 5,
        "oaInfo": {"cateName": "News"}
    });
    let (p_oa, _) = normalize_user_profile_json(&oa_account, "");
    assert_eq!(p_oa["oa"], true);
    assert_eq!(p_oa["cloud"], false);
    assert_eq!(p_oa["name"], "Daily News OA");
}

#[test]
fn incoming_requests_distinguish_recomm_type_2_from_suggestions() {
    let raw = json!({
        "data": {
            "recommItems": [
                {
                    "dataInfo": {
                        "userId": "111",
                        "displayName": "Suggested Contact",
                        "recommType": 1,
                        "isSeenFriendReq": false
                    }
                },
                {
                    "dataInfo": {
                        "userId": "222",
                        "displayName": "Actual Inviter",
                        "recommType": 2,
                        "isSeenFriendReq": false,
                        "recommInfo": {"message": "Let's connect"}
                    }
                }
            ]
        }
    });
    let list = normalize_incoming_requests(&raw);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["incoming"], false);
    assert_eq!(list[1]["incoming"], true);
    assert_eq!(list[1]["msg"], "Let's connect");
}

#[test]
fn normalize_profile_handles_phone_bgavatar_and_missing_gender() {
    let raw = json!({
        "userId": "12345",
        "displayName": "Minh",
        "bgavatar": "https://cover.zdn.vn/c1.jpg",
        "phoneNumber": "0901234567",
        "personalSignature": "Hello there"
    });
    let (p, _) = normalize_user_profile_json(&raw, "12345");
    assert_eq!(p["cover"], "https://cover.zdn.vn/c1.jpg");
    assert_eq!(p["phone"], "0901234567");
    assert_eq!(p["status"], "Hello there");
    assert_eq!(p["gender"], -1);
}

#[test]
fn merge_profile_extra_fills_only_missing_fields() {
    let mut prof = json!({
        "uid": "u1",
        "cover": "",
        "status": "Old bio",
        "sdob": "",
        "phone": ""
    });
    let extra = json!({
        "data": {
            "profile": {
                "cover": "https://cover.zdn.vn/new.jpg",
                "status": "New bio",
                "sdob": "15/08/1995",
                "phone": "0912345678"
            }
        }
    });
    merge_profile_extra(&mut prof, &extra);
    assert_eq!(prof["cover"], "https://cover.zdn.vn/new.jpg");
    assert_eq!(prof["status"], "Old bio");
    assert_eq!(prof["sdob"], "15/08/1995");
    assert_eq!(prof["phone"], "0912345678");
}

#[test]
fn parse_related_group_ids_extracts_unique_ids() {
    let resp = json!({
        "data": {
            "groupRelateds": {
                "u99": ["g1", 2002, {"groupId": "g3"}, "g1"]
            }
        }
    });
    let ids = parse_related_group_ids(&resp, "u99");
    assert_eq!(ids, vec!["g1", "2002", "g3"]);
}

#[test]
fn me_profile_reads_fields_without_uid_name_fallback() {
    let v =
        json!({"uid": "u1", "global": "g1", "name": "Alice", "avatar": "a.png", "status": "hi"});
    let me = me_profile_from(&v);
    assert_eq!(me.uid, "u1");
    assert_eq!(me.name, "Alice");
    assert_eq!(me.avatar, "a.png");
    assert_eq!(me.status, "hi");
    assert_eq!(me.global, "g1");
    // Missing field stays empty; UI falls back to initials rather than uid.
    let me = me_profile_from(&json!({"uid": "u2"}));
    assert_eq!(me.uid, "u2");
    assert_eq!(me.name, "");
    assert_eq!(me.avatar, "");
    assert_eq!(me.status, "");
}

#[test]
fn seed_user_mini_rejects_non_global_id_collision_keys() {
    let caches = super::presence::PresenceCaches::new();
    let valid_gid = "0123456789ABCDEF0123456789ABCDEF";
    caches.seed_user_mini("1001", "1002", "Spoofed", "https://ava.zdn.vn/x.jpg");
    assert!(
        caches.cached_user_mini("1002").is_none(),
        "numeric non-globalId string must never overwrite another user's cache entry"
    );
    assert!(caches.cached_user_mini("1001").is_some());

    caches.seed_user_mini("1001", valid_gid, "Alice", "https://ava.zdn.vn/a.jpg");
    assert_eq!(
        caches.cached_user_mini(valid_gid).map(|m| m.name),
        Some("Alice".to_string())
    );
}

#[tokio::test]
async fn send_friend_request_rejects_self_uid() {
    let dir = std::env::temp_dir().join(format!("zaly-self-fr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let engine = crate::ZaloEngine::new_headless(dir.clone()).expect("engine");
    {
        let mut g = engine.context().ctx.lock().unwrap();
        g.uid = Some("99887766".into());
        g.secret_key = Some("dGVzdC1zZWNyZXQ=".into());
    }
    let err = engine
        .social()
        .send_friend_request("99887766", "hi")
        .await
        .expect_err("self friend request must be rejected");
    assert_eq!(err, "cannot send friend request to yourself");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parse_blocked_friends_response_handles_objects_and_uid_arrays() {
    let from_objs = json!({
        "data": {
            "blockedUsers": [
                {
                    "userId": "1001",
                    "displayName": "Bob",
                    "zaloName": "BobZ",
                    "avatar": "https://ava.zdn.vn/b.jpg"
                },
                { "uid": "1001", "displayName": "Dup" },
                { "uid": 1002, "zaloName": "Charlie" }
            ]
        }
    });
    let parsed = super::friends::parse_blocked_friends_response(&from_objs);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].uid, "1001");
    assert_eq!(parsed[0].name, "Bob");
    assert_eq!(parsed[0].avatar, "https://ava.zdn.vn/b.jpg");
    assert_eq!(parsed[1].uid, "1002");
    assert_eq!(parsed[1].name, "Charlie");

    let from_ids = json!({ "data": ["2001", 2002, "0", ""] });
    let parsed_ids = super::friends::parse_blocked_friends_response(&from_ids);
    assert_eq!(parsed_ids.len(), 2);
    assert_eq!(parsed_ids[0].uid, "2001");
    assert_eq!(parsed_ids[1].uid, "2002");
}
