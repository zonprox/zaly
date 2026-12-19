//! Migrated sticker/emoji/gif mapper & cache tests from `apps/zaly-desktop/src/api.rs`.

use std::collections::HashMap;

use serde_json::{Value, json};
use zalo_domain::i18n::Lang;
use zalo_domain::model::sticker::{
    EmojiEntry, StickerHit, StickerPack, StickerSpriteMeta, sticker_url,
};

use super::cache::{STICKER_SPRITE_CACHE_MAX, StickerSpriteCache};
use super::emoji::{
    emoji_group_label_with_lang, emoji_lookup, pick_sprite_asset, sprite_bg_size, sprite_grid,
    zalo_emoji_rows,
};
use super::local_store::{
    group_hits_by_pack, note_recent_in_list, pack_display_name, toggle_pack_in_list,
};
use crate::media::image_dims;
use crate::wire_mappers::sticker::{merge_packs, packs_file_from_json, parse_gif_items};

fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut v = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A].to_vec();
    v.extend(13u32.to_be_bytes());
    v.extend(b"IHDR");
    v.extend(w.to_be_bytes());
    v.extend(h.to_be_bytes());
    v.extend([8u8, 6, 0, 0, 0]);
    v.extend([0u8; 4]);
    v
}

fn webp_vp8x_bytes(w: u32, h: u32) -> Vec<u8> {
    let mut v = b"RIFF\x00\x00\x00\x00WEBPVP8X".to_vec();
    v.extend(10u32.to_le_bytes());
    v.extend([0u8; 4]);
    let enc = |n: u32| [n as u8, (n >> 8) as u8, (n >> 16) as u8];
    v.extend(enc(w - 1));
    v.extend(enc(h - 1));
    v
}

#[test]
fn sticker_url_uses_zalo_cdn() {
    assert!(sticker_url(1, 130).contains("zalo-api.zadn.vn"));
    assert_eq!(
        sticker_url(12345, 130),
        "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=12345&size=130"
    );
    assert_eq!(
        sticker_url(9, 100),
        "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=9&size=100"
    );
}

#[test]
fn merge_packs_dedupes_no_double_count() {
    let saved = vec![
        StickerPack {
            id: 3,
            name: "Ba".into(),
            icon: "https://stk.zdn.vn/i3.png".into(),
            price: 0,
            total: 3,
            ..Default::default()
        },
        StickerPack {
            id: 1,
            name: "Một".into(),
            icon: "https://stk.zdn.vn/i1.png".into(),
            price: 0,
            total: 1,
            ..Default::default()
        },
    ];
    let owned = [1, 2, 0, -5];
    let store = vec![
        StickerPack {
            id: 2,
            name: "Hai".into(),
            icon: "https://stk.zdn.vn/i2.png".into(),
            price: 0,
            total: 2,
            ..Default::default()
        },
        StickerPack {
            id: 1,
            name: "Hai-mỉa-mai".into(),
            icon: String::new(),
            price: 0,
            total: 0,
            ..Default::default()
        },
    ];
    let out = merge_packs(&saved, &owned, &store);
    let ids: Vec<i64> = out.iter().map(|p| p.id).collect();
    assert_eq!(ids, vec![3, 1, 2]);
    assert_eq!(out.len(), 3, "no double count for duplicate pack ids");
    assert_eq!(out[2].name, "Hai");
    assert_eq!(out[2].icon, "https://stk.zdn.vn/i2.png");
}

#[test]
fn merge_packs_numbers_owned_packs_missing_name() {
    let owned = [77];
    let out = merge_packs(&[], &owned, &[]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].name, "Bộ 77");
    assert!(out[0].icon.is_empty());
}

#[test]
fn merge_packs_hydrates_placeholder_meta_from_store() {
    let saved = vec![StickerPack {
        id: 9,
        name: "Bộ 9".into(),
        ..Default::default()
    }];
    let store = vec![StickerPack {
        id: 9,
        name: "Mèo Cảnh".into(),
        icon: "https://stk.zdn.vn/i9.png".into(),
        total: 24,
        ..Default::default()
    }];
    let out = merge_packs(&saved, &[], &store);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].name, "Mèo Cảnh");
    assert_eq!(out[0].icon, "https://stk.zdn.vn/i9.png");
    assert_eq!(out[0].total, 24);

    let real = vec![StickerPack {
        id: 9,
        name: "Tên đã lưu".into(),
        icon: "https://stk.zdn.vn/old.png".into(),
        total: 5,
        ..Default::default()
    }];
    let out = merge_packs(&real, &[], &store);
    assert_eq!(out[0].name, "Tên đã lưu");
    assert_eq!(out[0].total, 5);

    let out = merge_packs(&saved, &[], &[]);
    assert_eq!(out[0].name, "Bộ 9");
}

#[test]
fn recent_kind_serde_roundtrip_preserves_original_type() {
    let txt = r#"{"packs":[],"recent":[{"id":5,"cat_id":9},{"id":6,"cat_id":9,"kind":2}]}"#;
    let f = packs_file_from_json(txt).expect("parse recent");
    assert_eq!(f.recent[0].kind, 0, "legacy file defaults kind to 0");
    assert_eq!(f.recent[1].kind, 2);
    let txt2 = serde_json::to_string(&f).unwrap();
    let f2 = packs_file_from_json(&txt2).expect("roundtrip");
    assert_eq!(f2.recent[1].kind, 2, "kind survives persistence");
}

#[test]
fn sprite_selects_highest_resolution_variant() {
    let cands = vec![
        ("image/webp".to_string(), webp_vp8x_bytes(683, 549)),
        ("image/png".to_string(), png_bytes(3264, 2624)),
    ];
    let (i, mime, dims) = pick_sprite_asset(&cands).expect("selected");
    assert_eq!(i, 1, "PNG 3264x2624 beats downscaled webp");
    assert_eq!(mime, "image/png");
    assert_eq!(dims, (3264, 2624));

    let cands = vec![("image/png".to_string(), b"junk".to_vec())];
    assert!(pick_sprite_asset(&cands).is_some());
    assert!(pick_sprite_asset(&[]).is_none());
}

#[test]
fn sprite_grid_and_bg_size_match_map() {
    let mut entries: Vec<EmojiEntry> = Vec::new();
    for col in 0..51usize {
        for row in 0..41usize {
            entries.push(EmojiEntry {
                code: format!("e{col}-{row}"),
                pos: format!("{}% {}%", col as f64 * 2.0, row as f64 * 2.5),
                index: entries.len() + 1,
            });
        }
    }
    let (cols, rows) = sprite_grid(&entries);
    assert_eq!(cols, 51);
    assert_eq!(rows, 41);
    assert_eq!(sprite_bg_size(51), "5100% auto");

    let small: Vec<EmojiEntry> = [0.0, 100.0 / 3.0, 200.0 / 3.0, 100.0]
        .iter()
        .map(|x| EmojiEntry {
            code: "e".into(),
            pos: format!("{x}% 0%"),
            index: 1,
        })
        .collect();
    let (cols, _) = sprite_grid(&small);
    assert_eq!(cols, 4);
    assert_eq!(sprite_bg_size(4), "400% auto");
    assert_eq!(sprite_grid(&[]), (51, 41));
    assert_eq!(sprite_bg_size(1), "5100% auto");
}

#[test]
fn real_sprite_map_and_asset_align_51_cols_64px() {
    let map = zaly_assets::emoji::MAP_JSON_STR;
    let v: Value = serde_json::from_str(map).expect("map json");
    let entries: Vec<EmojiEntry> = v
        .as_object()
        .expect("map object")
        .into_iter()
        .enumerate()
        .map(|(i, (code, pos))| EmojiEntry {
            code: code.clone(),
            pos: pos.as_str().unwrap_or_default().to_string(),
            index: i + 1,
        })
        .collect();
    let (cols, rows) = sprite_grid(&entries);
    assert_eq!(cols, 51, "inferred column count from map must be 51");
    assert_eq!(rows, 41);
    let png = zaly_assets::emoji::SPRITE_PNG;
    let (w, h) = image_dims(png).expect("png dims");
    assert_eq!((w, h), (3264, 2624));
    assert_eq!(sprite_bg_size(cols), "5100% auto");

    let webp_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/emoji/emoji-sprite.webp");
    let webp = std::fs::read(&webp_path).expect("emoji-sprite.webp");
    assert_eq!(image_dims(&webp), Some((683, 549)));
}

#[test]
fn emoji_lookup_matches_raw_and_trimmed_keys() {
    let mut map = HashMap::new();
    map.insert(":-((".to_string(), "84% 2.5%".to_string());
    map.insert("/-heart".to_string(), "84% 72.5%".to_string());

    let mut spaced = HashMap::new();
    spaced.insert(":-(( ".to_string(), "84% 2.5%".to_string());
    for m in [&map, &spaced] {
        assert_eq!(emoji_lookup(m, ":-(( ").as_deref(), Some("84% 2.5%"));
        assert_eq!(emoji_lookup(m, ":-((").as_deref(), Some("84% 2.5%"));
    }
    assert_eq!(emoji_lookup(&map, "/-heart").as_deref(), Some("84% 72.5%"));
    assert_eq!(emoji_lookup(&map, "/-kiss2"), None);
    assert_eq!(emoji_lookup(&map, ""), None);
    assert_eq!(emoji_lookup(&map, ":- (("), None);

    let mut m2 = HashMap::new();
    m2.insert("x".to_string(), "  ".to_string());
    assert_eq!(emoji_lookup(&m2, "x"), None);
}

#[test]
fn toggle_pack_never_creates_duplicates() {
    let pack = StickerPack {
        id: 5,
        name: "Năm".into(),
        ..Default::default()
    };
    let (list, added) = toggle_pack_in_list(Vec::new(), &pack);
    assert!(added);
    assert_eq!(list.len(), 1);

    let (list, added) = toggle_pack_in_list(list, &pack);
    assert!(!added);
    assert!(list.is_empty());

    let (list, _) = toggle_pack_in_list(Vec::new(), &pack);
    let (list, added) = toggle_pack_in_list(list, &pack);
    assert!(!added);
    assert!(list.is_empty());
}

#[test]
fn recent_dedupes_and_caps_at_24_newest_first() {
    let mut list = Vec::new();
    for id in 1..=30 {
        list = note_recent_in_list(list, id, 100 + id, 7);
    }
    assert_eq!(list.len(), 24);
    assert_eq!(list[0].id, 30);
    assert_eq!(list[23].id, 7);

    let len = list.len();
    list = note_recent_in_list(list, 22, 122, 2);
    assert_eq!(list.len(), len);
    assert_eq!(list[0].id, 22);
    assert_eq!(list[0].kind, 2);

    assert_eq!(note_recent_in_list(list.clone(), 0, 0, 7), list);
    assert_eq!(note_recent_in_list(list, -3, 0, 7).len(), 24);
}

#[test]
fn packs_file_reads_both_legacy_and_new_formats() {
    let old = r#"[{"id": 10, "name": "Mèo", "icon": "i.png"}]"#;
    let f = packs_file_from_json(old).expect("parse legacy array");
    assert_eq!(f.packs.len(), 1);
    assert_eq!(f.packs[0].id, 10);
    assert!(f.recent.is_empty());

    let new = r#"{
        "packs": [{"id": 11, "name": "Chó", "icon": "", "price": 0, "total": 0}],
        "recent": [{"id": 5, "cat_id": 9}]
    }"#;
    let f = packs_file_from_json(new).expect("parse v2");
    assert_eq!(f.packs[0].id, 11);
    assert_eq!(f.recent.len(), 1);
    assert_eq!(f.recent[0].cat_id, 9);

    let bad = r#"[
        {"id": 0, "name": "a"}, {"id": -1, "name": "b"},
        {"id": 3, "name": "c"}, {"id": 3, "name": "d"}
    ]"#;
    let f = packs_file_from_json(bad).expect("parse filtered");
    assert_eq!(f.packs.len(), 1);
    assert_eq!(f.packs[0].name, "c");
    assert!(packs_file_from_json("junk").is_none());
}

#[test]
fn group_hits_by_pack_preserves_order_without_double_count() {
    let hits = vec![
        StickerHit {
            id: 1,
            cat_id: 10,
            kind: 7,
            url: String::new(),
            ..Default::default()
        },
        StickerHit {
            id: 2,
            cat_id: 11,
            kind: 7,
            url: String::new(),
            ..Default::default()
        },
        StickerHit {
            id: 1,
            cat_id: 10,
            kind: 7,
            url: String::new(),
            ..Default::default()
        },
        StickerHit {
            id: 3,
            cat_id: 10,
            kind: 7,
            url: String::new(),
            ..Default::default()
        },
        StickerHit {
            id: 0,
            cat_id: 12,
            kind: 7,
            url: String::new(),
            ..Default::default()
        },
    ];
    let groups = group_hits_by_pack(&hits);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].0, 10);
    assert_eq!(groups[0].1.len(), 2);
    assert_eq!(groups[1].0, 11);
    assert_eq!(groups[1].1.len(), 1);
}

#[test]
fn pack_display_name_prefers_saved_then_store() {
    let mine = vec![StickerPack {
        id: 1,
        name: "Của tôi".into(),
        ..Default::default()
    }];
    let store = vec![
        StickerPack {
            id: 1,
            name: "Kho-trùng".into(),
            ..Default::default()
        },
        StickerPack {
            id: 2,
            name: "Trong kho".into(),
            ..Default::default()
        },
    ];
    assert_eq!(pack_display_name(1, &mine, &store), "Của tôi");
    assert_eq!(pack_display_name(2, &mine, &store), "Trong kho");
    assert_eq!(pack_display_name(3, &mine, &store), "Bộ 3");

    let empty = vec![StickerPack {
        id: 2,
        name: String::new(),
        ..Default::default()
    }];
    assert_eq!(pack_display_name(2, &empty, &store), "Trong kho");
}

#[test]
fn emoji_rows_skips_group_87_145_and_caps_1440() {
    let mut entries: Vec<EmojiEntry> = Vec::new();
    for i in 1..=1500usize {
        entries.push(EmojiEntry {
            code: format!("e{i}"),
            pos: "0% 0%".to_string(),
            index: i,
        });
    }
    entries[86].code = ":-|".into();
    entries[87].code = ":+".into();
    entries[88].code = ";8".into();
    entries[1439].code = "/-jj".into();
    let rows = zalo_emoji_rows(&entries);
    assert_eq!(rows.len(), 1380);
    let idxs: Vec<usize> = rows.iter().map(|(i, _, _)| *i).collect();
    assert!(idxs.contains(&86));
    assert!(!idxs.contains(&87));
    assert!(!idxs.contains(&145));
    assert!(idxs.contains(&146));
    assert!(!idxs.contains(&1440));
    assert!(!idxs.contains(&1441));

    let with_empty = vec![EmojiEntry {
        code: "x".into(),
        pos: String::new(),
        index: 5,
    }];
    assert!(zalo_emoji_rows(&with_empty).is_empty());
}

#[test]
fn emoji_group_label_matches_zalo_categories() {
    assert_eq!(emoji_group_label_with_lang(1, Lang::Vi), "Cảm xúc");
    assert_eq!(emoji_group_label_with_lang(86, Lang::Vi), "Con người");
    assert_eq!(emoji_group_label_with_lang(290, Lang::Vi), "Tự nhiên");
    assert_eq!(emoji_group_label_with_lang(437, Lang::Vi), "Đồ ăn");
    assert_eq!(emoji_group_label_with_lang(504, Lang::Vi), "Hoạt động");
    assert_eq!(emoji_group_label_with_lang(561, Lang::Vi), "Du lịch");
    assert_eq!(emoji_group_label_with_lang(676, Lang::Vi), "Đồ vật");
    assert_eq!(emoji_group_label_with_lang(854, Lang::Vi), "Biểu tượng");
    assert_eq!(emoji_group_label_with_lang(1124, Lang::Vi), "Quốc gia");
    assert_eq!(emoji_group_label_with_lang(1440, Lang::Vi), "Quốc gia");

    assert_eq!(emoji_group_label_with_lang(1, Lang::En), "Smileys");
    assert_eq!(emoji_group_label_with_lang(86, Lang::En), "People");
    assert_eq!(emoji_group_label_with_lang(290, Lang::En), "Nature");
    assert_eq!(emoji_group_label_with_lang(437, Lang::En), "Food & Drink");
    assert_eq!(emoji_group_label_with_lang(504, Lang::En), "Activities");
    assert_eq!(emoji_group_label_with_lang(561, Lang::En), "Travel");
    assert_eq!(emoji_group_label_with_lang(676, Lang::En), "Objects");
    assert_eq!(emoji_group_label_with_lang(854, Lang::En), "Symbols");
    assert_eq!(emoji_group_label_with_lang(1124, Lang::En), "Flags");
    assert_eq!(emoji_group_label_with_lang(1440, Lang::En), "Flags");
}

#[test]
fn emoji_map_preserves_insertion_order() {
    let v = serde_json::from_str::<Value>(r#"{"b":1,"a":2,"c":3}"#).unwrap();
    let keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, vec!["b", "a", "c"]);
}

#[test]
fn parse_gif_items_zalo_data_list() {
    let payload = json!({
        "data_list": [{
            "id": "3000000000000000001",
            "original": {"width": 461, "height": 498, "url": "https://zgif-v2.zdn.vn/a2334ca777e29ebcc7f3.gif"},
            "normal": {"width": 230, "height": 249, "url": "https://zgif-v2.zdn.vn/small.gif"},
            "hd": {"width": 461, "height": 498, "url": "https://zgif-v2.zdn.vn/hd.gif"}
        }]
    });
    let items = parse_gif_items(&payload);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "3000000000000000001");
    assert_eq!(
        items[0].url,
        "https://zgif-v2.zdn.vn/a2334ca777e29ebcc7f3.gif"
    );
    assert_eq!(items[0].preview, "https://zgif-v2.zdn.vn/small.gif");
    assert_eq!(items[0].width, 461);
    assert_eq!(items[0].height, 498);
}

#[test]
fn sticker_sprite_cache_is_bounded_at_256() {
    let mut cache = StickerSpriteCache::new();
    for id in 1..=((STICKER_SPRITE_CACHE_MAX as i64) + 50) {
        cache.insert(
            id,
            Some(StickerSpriteMeta {
                uri: format!("zasset://localhost/thumb/s{id}.png"),
                frames: 4,
            }),
        );
        assert!(cache.len() <= STICKER_SPRITE_CACHE_MAX);
    }
    assert_eq!(cache.len(), STICKER_SPRITE_CACHE_MAX);
    assert!(cache.get(&1).is_none());
    assert!(
        cache
            .get(&((STICKER_SPRITE_CACHE_MAX as i64) + 50))
            .is_some()
    );
}

#[test]
fn emoji_runtime_first_byte_index_matches_longest_key_per_leading_byte() {
    let mut rt = super::cache::EmojiRuntime::default();
    rt.map.insert(":)".into(), "0px 0px".into());
    rt.map.insert(":-)))".into(), "-64px 0px".into());
    rt.map.insert("😀".into(), "-128px 0px".into());
    rt.rebuild_first_byte_index();

    assert_eq!(rt.first_byte_max_len[b':' as usize], 5);
    assert_eq!(rt.first_byte_max_len[b'a' as usize], 0);
    assert_eq!(rt.first_byte_max_len["😀".as_bytes()[0] as usize], 4);
}

#[test]
fn sanitize_pack_url_enforces_https_and_zalo_host_allowlist() {
    use crate::wire_mappers::sticker::sanitize_pack_url;

    assert_eq!(
        sanitize_pack_url("http://stk.zdn.vn/a b.png"),
        "https://stk.zdn.vn/a%20b.png"
    );
    assert_eq!(
        sanitize_pack_url("https://zalo-api.zadn.vn/stk/1.webp"),
        "https://zalo-api.zadn.vn/stk/1.webp"
    );
    assert!(sanitize_pack_url("https://evil.example/stk.png").is_empty());
    assert!(sanitize_pack_url("https://user@stk.zdn.vn/a.png").is_empty());
    assert!(sanitize_pack_url("javascript:alert(1)").is_empty());
    assert!(sanitize_pack_url("file:///etc/passwd").is_empty());

    let json = r#"[{"id": 9, "name": "Test", "icon": "https://evil.example/x.png", "cover": "http://stk.zdn.vn/c.png"}]"#;
    let pf = packs_file_from_json(json).expect("packs");
    assert!(pf.packs[0].icon.is_empty());
    assert_eq!(pf.packs[0].cover, "https://stk.zdn.vn/c.png");
}

#[test]
fn send_sticker_and_gif_session_guard_reject_stale_session_writes() {
    let dir = std::env::temp_dir().join(format!("zaly-sticker-guard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = crate::context::EngineContext::new_headless(dir.clone()).expect("ctx");
    ctx.db
        .switch_account_with_master_key(&dir, "u_stk_a", &[0x21u8; 32])
        .expect("switch");
    let guard = ctx.session_guard();

    // Simulate logout/account switch bumping session_gen before post-await DB/cache writes.
    ctx.bump_session_gen();

    assert!(
        super::packs::record_sent_sticker_if_same_session(
            &ctx,
            &guard,
            super::packs::SentStickerRecord {
                thread_id: "t_stk",
                is_group: false,
                sticker_id: 10,
                cat_id: 20,
                sticker_type: 7,
                client_id: 1000,
                msg_id: Some("m1"),
                cli_id: "c1",
            },
        )
        .is_err()
    );
    assert!(
        super::gif::record_sent_gif_if_same_session(
            &ctx,
            &guard,
            super::gif::SentGifRecord {
                thread_id: "t_stk",
                gif_url: "https://zgif-v2.zdn.vn/a.gif",
                thumb: "https://zgif-v2.zdn.vn/t.gif",
                w: 240,
                h: 180,
                client_id: 1001,
            },
        )
        .is_err()
    );
    assert!(
        ctx.db.history("t_stk", None, None, 10).unwrap().is_empty(),
        "stale session must not write sticker or gif messages into SQLite"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sticker_hits_from_val_preserves_sprite_url_frame_count_and_duration() {
    use crate::wire_mappers::sticker::{sticker_hits_from_val, sticker_search_hits_from_val};

    let raw = serde_json::json!({
        "stickers": [
            {
                "id": 50400,
                "catId": 1001,
                "type": 7,
                "url": "http://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=50400&size=130",
                "sprite": "http://zalo-api.zadn.vn/api/emoticon/sprite?eid=50400&size=130&v=2",
                "frames": 45,
                "duration": 4500
            },
            {
                "id": 50401,
                "catId": 1001,
                "type": 7,
                "sprite": "https://evil.example/sprite.png",
                "frames": 10,
                "duration": 1000
            }
        ]
    });
    for hits in [
        sticker_hits_from_val(&raw, 16),
        sticker_search_hits_from_val(&raw),
    ] {
        assert_eq!(hits.len(), 2);

        let h0 = &hits[0];
        assert_eq!(h0.id, 50400);
        assert_eq!(
            h0.sprite_url,
            "https://zalo-api.zadn.vn/api/emoticon/sprite?eid=50400&size=130&v=2"
        );
        assert_eq!(h0.total_frames, 45);
        assert_eq!(h0.duration_ms, 4500);

        let hint0 = h0.fetch_hint();
        assert_eq!(hint0.sprite_url, h0.sprite_url);
        assert_eq!(hint0.total_frames, 45);
        assert_eq!(hint0.duration_ms, 4500);

        // Non-Zalo host must be rejected by URL sanitization.
        assert!(hits[1].sprite_url.is_empty());
    }
}
