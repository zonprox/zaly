//! Migrated sticker and emoji unit tests from `zalo-app/src/stickers.rs`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::emoji::{copy_emoji_assets, read_emoji_pack};
use super::local_store::scan_local_packs;
use super::packs::{
    extract_cat_ids, map_pack_stickers, map_search_stickers, map_store_packs, send_sticker_payload,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let p = std::env::temp_dir().join(format!(
        "zalo-engine-stickers-{tag}-{}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn search_mapping_shape_and_filter() {
    let v = json!({"data": [
        {"sticker_id": 1, "cate_id": 10, "type": 7},
        {"sticker_id": 2, "cate_id": 10},
        {"cate_id": 10},
        {"sticker_id": 3},
    ]});
    let out = map_search_stickers(&v);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0], json!({"id": 1, "catId": 10, "type": 7}));
    assert_eq!(out[1], json!({"id": 2, "catId": 10, "type": 7}));
}

#[test]
fn pack_mapping_shape_and_defaults() {
    let v = json!({"data": [{
        "id": 5,
        "cateId": 10,
        "totalFrames": 12,
        "duration": 900,
        "stickerUrl": "https://a.zdn.vn/s.png",
        "stickerSpriteUrl": "https://a.zdn.vn/sp.png"
    }, {
        "id": 6,
        "cateId": 10
    }, {
        "cateId": 10
    }]});
    let out = map_pack_stickers(&v);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["id"], 5);
    assert_eq!(out[0]["frames"], 12);
    assert_eq!(out[0]["url"], "https://a.zdn.vn/s.png");
    assert_eq!(out[1]["type"], 7);
    assert_eq!(out[1]["frames"], 0);
    assert!(out[1]["url"].is_null());
}

#[test]
fn store_mapping_shape() {
    let v = json!([{
        "id": 1, "name": "Mèo", "iconUrl": "https://a.zdn.vn/i.png",
        "thumbImg": "https://a.zdn.vn/c.png", "price": 0, "totalImage": 24,
        "version": 3
    }]);
    let out = map_store_packs(&v);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["id"], 1);
    assert_eq!(out[0]["name"], "Mèo");
    assert_eq!(out[0]["icon"], "https://a.zdn.vn/i.png");
    assert_eq!(out[0]["cover"], "https://a.zdn.vn/c.png");
    assert_eq!(out[0]["total"], 24);
    assert_eq!(out[0]["version"], 3);
}

#[test]
fn store_mapping_dedupes_and_skips_invalid_ids() {
    let v = json!([
        {"id": 7, "name": "A"},
        {"id": 7, "name": "A-trùng"},
        {"id": 0, "name": "id 0"},
        {"id": -3, "name": "âm"},
        {"name": "thiếu id"},
        {"id": "9", "name": "id chuỗi"},
    ]);
    let out = map_store_packs(&v);
    let ids: Vec<i64> = out.iter().map(|p| p["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, vec![7, 9]);
    assert_eq!(out[0]["name"], "A", "duplicate id keeps first entry");
}

#[test]
fn search_mapping_dedupes_same_id_and_cat() {
    let v = json!({"data": [
        {"sticker_id": 1, "cate_id": 10, "type": 7},
        {"sticker_id": 1, "cate_id": 10},
        {"sticker_id": 1, "cate_id": 11},
        {"sticker_id": 2, "cate_id": 10},
    ]});
    let out = map_search_stickers(&v);
    assert_eq!(out.len(), 3);
    assert_eq!(out[0]["catId"], 10);
    assert_eq!(out[1]["catId"], 11);
    assert_eq!(out[2]["id"], 2);
}

#[test]
fn cat_ids_dedup_and_positive() {
    let pt = json!({"data": {"sticker_cates": [
        10, {"cate_id": 11}, {"cateId": 11}, 0, -2, {"cate_id": 12}
    ]}});
    assert_eq!(extract_cat_ids(&pt), vec![10, 11, 12]);
    assert!(extract_cat_ids(&json!({})).is_empty());
}

#[test]
fn read_emoji_pack_prefers_data_dir_pair() {
    let dir = temp_dir("emoji");
    assert!(read_emoji_pack(&dir).is_none());
    std::fs::write(dir.join("emoji-sprite.png"), b"png").unwrap();
    assert!(
        read_emoji_pack(&dir).is_none(),
        "missing map must return None"
    );
    std::fs::write(dir.join("emoji-map.json"), r#"{"a":1}"#).unwrap();
    let v = read_emoji_pack(&dir).expect("pack");
    assert_eq!(v["map"], r#"{"a":1}"#);
    assert!(v["sprite"].as_str().unwrap().ends_with("emoji-sprite.png"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn copy_emoji_assets_into_data_dir() {
    let src = temp_dir("emoji-src");
    let data = temp_dir("emoji-data");
    std::fs::write(src.join("emoji-sprite.png"), b"png").unwrap();
    std::fs::write(src.join("emoji-map.json"), r#"{"b":2}"#).unwrap();
    let dir = copy_emoji_assets(&src, &data).expect("copy");
    assert_eq!(dir, data);
    let v = read_emoji_pack(&data).expect("pack");
    assert_eq!(v["map"], r#"{"b":2}"#);
    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn scan_local_packs_groups_by_category() {
    let base = temp_dir("local-packs");
    let cat = base.join("acc1/sticker/42");
    std::fs::create_dir_all(cat.join("7")).unwrap();
    std::fs::create_dir_all(cat.join("8")).unwrap();
    std::fs::create_dir_all(base.join("acc1/sticker/9")).unwrap();
    std::fs::create_dir_all(base.join("acc1/sticker/not-a-cat")).unwrap();
    let packs = scan_local_packs(&base);
    assert_eq!(packs.len(), 1);
    assert_eq!(packs[0]["catId"], 42);
    let ids = packs[0]["stickers"].as_array().unwrap();
    assert_eq!(ids, &vec![json!(7), json!(8)]);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn send_sticker_payload_uses_cate_id_for_group_and_dm() {
    let grp = send_sticker_payload(
        true,
        "g559422071561687871",
        46984,
        12003,
        3,
        1700000000000,
        "imei-1",
        86_400_000,
    );
    assert_eq!(grp["cateId"], 12003);
    assert!(grp.get("catId").is_none());
    assert_eq!(grp["grid"], "559422071561687871");
    assert!(grp.get("toid").is_none());
    assert!(grp.get("visibility").is_none());
    assert_eq!(grp["zsource"], -1);
    assert_eq!(grp["ttl"], 86_400_000);

    let dm = send_sticker_payload(
        false,
        "1199030532497728607",
        46984,
        12003,
        7,
        1700000000000,
        "imei-1",
        0,
    );
    assert_eq!(dm["cateId"], 12003);
    assert_eq!(dm["toid"], "1199030532497728607");
    assert!(dm.get("grid").is_none());
    assert_eq!(dm["ttl"], 0);
}
