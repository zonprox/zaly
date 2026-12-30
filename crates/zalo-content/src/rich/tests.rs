//! Core `rich_from_content`, `deep_decode`, `fill_spans`, and `sanitize_url` tests.

use serde_json::json;

use super::model::{deep_decode, find_key_string, parse_jsonish};
use super::*;

fn escape_once(s: &str) -> String {
    json!(s).to_string()
}

#[test]
fn deep_decode_unwraps_multi_layer_nested_json() {
    let inner = json!({"customMsg": {"msg": {"vi": "xin chào"}}});
    let layer1 = inner.to_string();
    let layer2 = json!({"params": layer1}).to_string();
    let layer3 = json!({"root": escape_once(&layer2)}).to_string();
    let parsed = parse_jsonish(&layer3).expect("parseable");
    let decoded = deep_decode(&parsed);
    let text = find_key_string(&decoded, &["vi"], 0).expect("found msg.vi");
    assert_eq!(text, "xin chào");
}

#[test]
fn rich_from_content_params_double_escaped() {
    let custom = json!({
        "msg": {"vi": "Cảm ơn bạn đã quan tâm %1$s."},
        "highLightsV2": [{"dpn": "Zalo OA"}],
        "iconUrl": "https://cdn.zadn.vn/icon.png"
    })
    .to_string();
    let params = json!({ "customMsg": custom }).to_string();
    let content = json!({ "action": "oa.follow", "params": params }).to_string();
    let content = escape_once(&content);

    let rich = rich_from_content("chat.webcontent", &content).expect("decodable");
    let RichBlock::Paragraph(p) = &rich.blocks[0] else {
        panic!("expected paragraph: {:?}", rich.blocks);
    };
    assert_eq!(p.plain(), "Cảm ơn bạn đã quan tâm Zalo OA.");
    assert!(p.0.iter().any(|s| s.bold && s.text == "Zalo OA"));
    assert_eq!(
        rich.oa.as_ref().expect("iconUrl into oa.icons").icons,
        vec!["https://cdn.zadn.vn/icon.png".to_string()]
    );
    assert_ne!(rich.source, RichSource::ZinstantHtml);
}

#[test]
fn rich_from_content_actionlist_highlights() {
    let content = json!({
        "action": "msginfo.actionlist",
        "params": {
            "msg": {"vi": "%1$s đã ghim tin nhắn %2$s."},
            "highLightsV2": [{"dpn": "An"}, {"dpn": "Họp 9:00"}]
        }
    })
    .to_string();
    let rich = rich_from_content("webchat", &content).expect("decodable");
    assert_eq!(rich.source, RichSource::ActionText);
    let RichBlock::Paragraph(p) = &rich.blocks[0] else {
        panic!("wrong block: {:?}", rich.blocks);
    };
    assert_eq!(p.plain(), "An đã ghim tin nhắn Họp 9:00.");
    let bold: Vec<&str> =
        p.0.iter()
            .filter(|s| s.bold)
            .map(|s| s.text.as_str())
            .collect();
    assert_eq!(bold, vec!["An", "Họp 9:00"]);
    assert!(rich.cards.is_empty());
}

#[test]
fn rich_from_content_actionlist_preserves_empty_highlight_slots() {
    let content = json!({
        "action": "msginfo.actionlist",
        "params": {
            "msg": {"en": "%1$s nhắc %2$s lúc %3$s"},
            "highLightsV2": [{}, {"dpn": "Bin"}, {"dpn": "9:00"}]
        }
    })
    .to_string();
    let rich = rich_from_content("webchat", &content).expect("decodable");
    let RichBlock::Paragraph(p) = &rich.blocks[0] else {
        panic!("wrong block");
    };
    assert_eq!(p.plain(), "nhắc Bin lúc 9:00");
}

#[test]
fn rich_from_content_zinstant_template_id() {
    let item = json!({
        "zinstantdata_id": "8923",
        "data_url": "https://zinst-stc.zadn.vn/zinstant/data/8923?data=html",
        "type": 1
    })
    .to_string();
    let bundle = json!({
        "broadcastId": "187450",
        "icons": ["https://cdn.zadn.vn/oa.png", "javascript:alert(1)"],
        "showReaction": 1,
        "type": "multi",
        "templateId": "tpl-77"
    })
    .to_string();
    let params = json!({ "item": item, "bundle_data": bundle }).to_string();
    let content = json!({ "action": "zinstant", "params": params }).to_string();

    let rich = rich_from_content("chat.webcontent.v2", &content).expect("decodable");
    assert_eq!(rich.source, RichSource::ZinstantLocal);
    assert_eq!(
        rich.data_url,
        "https://zinst-stc.zadn.vn/zinstant/data/8923?data=html"
    );
    let oa = rich.oa.clone().expect("oa info");
    assert_eq!(oa.broadcast_id, "187450");
    assert_eq!(oa.icons, vec!["https://cdn.zadn.vn/oa.png".to_string()]);
    assert!(oa.show_reaction);
    assert_eq!(oa.template_kind, "multi");
    assert_eq!(oa.template_id, "tpl-77");
    assert_eq!(rich.title, "Thẻ Zalo");
}

#[test]
fn rich_from_content_custommsg_en_my_fallback() {
    let content = json!({
        "params": {"customMsg": {"msg": {"my": "Min ne lay %1$s", "en": "You got %1$s"}},
                   "highLightsV2": [{"dpn": "50K"}]}
    })
    .to_string();
    let rich = rich_from_content("chat.webcontent", &content).expect("decodable");
    let RichBlock::Paragraph(p) = &rich.blocks[0] else {
        panic!("wrong block");
    };
    assert_eq!(p.plain(), "You got 50K");

    let only_my = json!({"params": {"customMsg": {"msg": {"my": "Xin chao"}}}}).to_string();
    let rich = rich_from_content("chat.webcontent", &only_my).expect("decodable my");
    let RichBlock::Paragraph(p) = &rich.blocks[0] else {
        panic!("wrong block");
    };
    assert_eq!(p.plain(), "Xin chao");
}

#[test]
fn rich_from_content_returns_none_for_plain_or_empty_json() {
    assert!(rich_from_content("webchat", "hello anh").is_none());
    assert!(rich_from_content("webchat", "{}").is_none());
    assert!(rich_from_content("chat.webcontent", r#"{"action":"x"}"#).is_none());
}

#[test]
fn fill_spans_handles_percent_and_dollar_placeholders() {
    let args = vec![
        RichArg {
            text: "An".into(),
            bold: true,
        },
        RichArg {
            text: "hợp đồng".into(),
            bold: false,
        },
    ];
    let spans = fill_spans("$1$s gửi %2$s cho bạn", &args);
    let joined: String = spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(joined, "An gửi hợp đồng cho bạn");
    assert!(spans[0].bold);
    assert!(!spans[1].bold);
    let spans = fill_spans("ok $9$s nhé", &args);
    let joined: String = spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(joined.trim(), "ok nhé");
}

#[test]
fn sanitize_url_allows_only_http_and_https() {
    assert_eq!(
        sanitize_url("HTTPS://OA.ZALO.ME/x"),
        Some("https://oa.zalo.me/x".into())
    );
    assert_eq!(
        sanitize_url("https://zadn.vn/a?b=1&c=2"),
        Some("https://zadn.vn/a?b=1&c=2".into())
    );
    for bad in [
        "",
        "   ",
        "javascript:alert(1)",
        "data:text/html,<script>",
        "ftp://x/y.jpg",
        "/relative/path.png",
        "//protocol-relative",
        "http://",
        "file:///etc/passwd",
        "https://exa mple.com/x",
        "https://exa\tmple.com",
    ] {
        assert_eq!(sanitize_url(bad), None, "must reject: {bad:?}");
    }
}

#[test]
fn rich_from_content_rejects_untrusted_data_url_hosts_and_schemes() {
    for bad in [
        "https://evil.example.com/zinstant",
        "http://zinst-stc.zadn.vn/zinstant",
        "https://user@zinst-stc.zadn.vn/zinstant",
        "https://zinst-stc.zadn.vn.evil.com/zinstant",
        "javascript:alert(1)",
    ] {
        let content = json!({
            "title": "Valid Title",
            "params": { "item": { "data_url": bad } }
        })
        .to_string();
        let rich = rich_from_content("chat.webcontent.v2", &content).expect("title kept");
        assert!(
            rich.data_url.is_empty(),
            "must reject untrusted data_url {bad:?}, got {:?}",
            rich.data_url
        );
    }
}

#[test]
fn fill_spans_bounds_output_bytes_and_substitutions() {
    let tpl = "%1$s".repeat(1_000);
    let args = vec![RichArg {
        text: "A".repeat(2_048),
        bold: true,
    }];
    let spans = fill_spans(&tpl, &args);
    let total_bytes: usize = spans.iter().map(|s| s.text.len()).sum();
    assert!(total_bytes <= 64 * 1024);
    assert!(spans.len() <= 256);
}

#[test]
fn decode_zinstant_data_blob_rejects_gzip_and_zlib_bombs() {
    use base64::Engine as _;
    use flate2::Compression;
    use flate2::write::{GzEncoder, ZlibEncoder};
    use std::io::Write as _;

    let payload = vec![b'A'; 2 * 1024 * 1024 + 4096];
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&payload).unwrap();
    let gz_b64 = base64::engine::general_purpose::STANDARD.encode(gz.finish().unwrap());
    assert!(
        super::model::decode_zinstant_data_blob(&json!({ "data": gz_b64 })).is_null(),
        "gzip bomb must return Value::Null"
    );

    let mut zl = ZlibEncoder::new(Vec::new(), Compression::fast());
    zl.write_all(&payload).unwrap();
    let zl_b64 = base64::engine::general_purpose::STANDARD.encode(zl.finish().unwrap());
    assert!(
        super::model::decode_zinstant_data_blob(&json!({ "data": zl_b64 })).is_null(),
        "zlib bomb must return Value::Null"
    );
}
