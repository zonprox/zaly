//! ZInstant HTML, CSS banner, entity decoding, and merge unit tests.

use serde_json::json;

use super::html_dom::{HN, decode_entities, parse_html};
use super::*;

fn sample_template() -> &'static str {
    r#"<!DOCTYPE html><html><head><meta charset="utf-8"><style type="text/css">
    .banner { background: url(https://cdn.zadn.vn/bg.png) no-repeat center; }
    .message::before { content: url(https://cdn.zadn.vn/banner-large.jpg); }
    .message--theme-dark::before { content:url("https://cdn.zadn.vn/banner-dark.jpg"); }
    .btn { color: #fff; }
    </style></head><body>
    <div class="content">
      <p class="message">Chào <b>bạn</b>! Ưu đãi <b>50%</b> cho đơn đầu.</p>
      <span class="btn" data-clickable="true" data-click-action="openUrl"
            data-click-data="https://shop.zadn.vn/deal?id=1&amp;t=2">Mua ngay</span>
      <img src="https://cdn.zadn.vn/photo.jpg" alt="minh hoa">
      <a href="https://oa.zalo.me/help">Trợ giúp</a>
      <ul><li>Một</li><li>hai</li></ul>
    </div>
    </body></html>"#
}

#[test]
fn parse_zinstant_html_extracts_css_content_url_banners() {
    let html = parse_zinstant_html(sample_template());
    assert_eq!(html.banner, "https://cdn.zadn.vn/banner-large.jpg");
    assert_eq!(
        html.banner_dark.as_deref(),
        Some("https://cdn.zadn.vn/banner-dark.jpg")
    );
}

#[test]
fn parse_zinstant_html_text_and_inline_bold() {
    let html = parse_zinstant_html(sample_template());
    let RichBlock::Paragraph(p) = &html.blocks[0] else {
        panic!("expected paragraph: {:?}", html.blocks);
    };
    assert_eq!(p.plain(), "Chào bạn! Ưu đãi 50% cho đơn đầu.");
    assert_eq!(p.0[0].text, "Chào ");
    assert_eq!(p.0[1].text, "bạn");
    assert!(p.0[1].bold);
    assert_eq!(html.description, "Chào bạn! Ưu đãi 50% cho đơn đầu.");
}

#[test]
fn parse_zinstant_html_button_data_click_attrs() {
    let html = parse_zinstant_html(sample_template());
    let btn = html
        .blocks
        .iter()
        .find_map(|b| match b {
            RichBlock::Button {
                label,
                url,
                action,
                payload,
            } if label == "Mua ngay" => Some((url.clone(), action.clone(), payload.clone())),
            _ => None,
        })
        .expect("button Mua ngay");
    assert_eq!(btn.0, "https://shop.zadn.vn/deal?id=1&t=2".to_string());
    assert_eq!(btn.1, "openUrl");
    assert_eq!(btn.2, "");
    assert!(!btn.0.contains("&amp;"));
    assert!(html.blocks.iter().any(|b| matches!(
        b,
        RichBlock::Image { url, alt } if url == "https://cdn.zadn.vn/photo.jpg" && alt == "minh hoa"
    )));
    assert!(
        html.links
            .iter()
            .any(|l| l.url == "https://oa.zalo.me/help" && l.label == "Trợ giúp")
    );
    assert!(
        html.blocks
            .iter()
            .any(|b| matches!(b, RichBlock::List(items) if items.len() == 2))
    );
}

#[test]
fn parse_zinstant_html_zinstant_attr_theme_blob() {
    let html = r#"<div class="zin">
        <p class="message">Nhắn tin để nhận <b>quà</b></p>
        <zinstant-attr-theme>{"theme":{"light":{"banner":"https://cdn.zadn.vn/t-light.jpg"},
        "dark":{"banner":"https://cdn.zadn.vn/t-dark.jpg"}},
        "buttons":[{"label":"Xem chi tiết","data-click-action":"openUrl",
        "data-click-data":"{\"url\":\"https://shop.zadn.vn/detail?id=9\"}"}]}</zinstant-attr-theme>
    </div>"#;
    let out = parse_zinstant_html(html);
    assert_eq!(out.banner, "https://cdn.zadn.vn/t-light.jpg");
    assert_eq!(
        out.banner_dark.as_deref(),
        Some("https://cdn.zadn.vn/t-dark.jpg")
    );
    let btn = out
        .blocks
        .iter()
        .find_map(|b| match b {
            RichBlock::Button {
                label,
                url,
                action,
                payload,
            } => Some((label.clone(), url.clone(), action.clone(), payload.clone())),
            _ => None,
        })
        .expect("button from theme blob");
    assert_eq!(btn.0, "Xem chi tiết");
    assert_eq!(btn.1, "https://shop.zadn.vn/detail?id=9");
    assert_eq!(btn.2, "openUrl");
    assert_eq!(btn.3, "");
}

#[test]
fn parse_zinstant_html_never_panics_on_malformed_html() {
    let nest = "<h1><h2><p>".repeat(50);
    let cases = [
        "",
        "<div",
        "<p title=abc>x",
        "a < b > c",
        "<b><i>x</p></b>",
        "<<tag>>",
        "</>",
        "<!-- unclosed",
        "<style>.a{content:url(",
        "<img src=\"unclosed",
        "<a href='https://x'",
        "&&&unknown; &amp;lt; &#not;",
        "<zinstant-attr-theme>{\"broken\":",
        "<zinstant-attr-theme>not json</zinstant-attr-theme>",
        nest.as_str(),
        "🎉 unicode <b>đậm</b> &#77;&#x4E;2;",
        "<button data-click-data=\"\"",
    ];
    for src in cases {
        let _ = parse_zinstant_html(src);
    }
    let out = parse_zinstant_html("<script>var x='<p>';</script><p>ok</p>");
    assert_eq!(out.blocks.len(), 1);
    assert_eq!(out.description, "ok");
}

#[test]
fn parse_zinstant_html_italic_tags() {
    let html = r#"<p>Điều <i>nghiêng</i> và <em>nhấn</em> thường <b>và đậm</b></p>"#;
    let out = parse_zinstant_html(html);
    let RichBlock::Paragraph(p) = &out.blocks[0] else {
        panic!("expected paragraph: {:?}", out.blocks);
    };
    assert_eq!(p.plain(), "Điều nghiêng và nhấn thường và đậm");
    let italic: Vec<&str> =
        p.0.iter()
            .filter(|s| s.italic && !s.bold)
            .map(|s| s.text.as_str())
            .collect();
    assert_eq!(italic, vec!["nghiêng", "nhấn"]);
    assert!(
        p.0.iter()
            .any(|s| s.bold && !s.italic && s.text == "và đậm")
    );
    assert!(
        p.0.iter()
            .any(|s| !s.bold && !s.italic && s.text.contains("thường"))
    );
}

#[test]
fn parse_zinstant_html_rejects_non_http_urls() {
    let html = r#"<div>
        <img src="javascript:alert(1)" alt="x">
        <img src="/relative.png">
        <img src="https://cdn.zadn.vn/ok.png" alt="ok">
        <a href="ftp://x/y">ftp</a>
        <a href="data:text/html,<b>">data</a>
        <a href="https://x.vn/z">z</a>
        <span class="btn" data-click-data="javascript:evil()" data-click-action="go">Bấm</span>
    </div>"#;
    let out = parse_zinstant_html(html);
    let images: Vec<&str> = out
        .blocks
        .iter()
        .filter_map(|b| match b {
            RichBlock::Image { url, .. } => Some(url.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(images, vec!["https://cdn.zadn.vn/ok.png"]);
    assert_eq!(out.links.len(), 1);
    assert_eq!(out.links[0].url, "https://x.vn/z");
    let btn = out
        .blocks
        .iter()
        .find_map(|b| match b {
            RichBlock::Button {
                label,
                url,
                action,
                payload,
            } => Some((label.clone(), url.clone(), action.clone(), payload.clone())),
            _ => None,
        })
        .expect("button kept");
    assert_eq!(btn.0, "Bấm");
    assert_eq!(btn.1, "");
    assert_eq!(btn.2, "go");
    assert_eq!(btn.3, "");
}

#[test]
fn parse_zinstant_payload_escaped_json_meta() {
    let body = json!({
        "meta": json!({"actionList":[{"name":"Nhận quà","url":"https://go.zadn.vn/gift"}],"broadcastId":"99"}).to_string(),
        "html": "<p class=\"message\">Nhắn <b>quan tâm</b> để nhận quà</p>"
    })
    .to_string();
    let out = parse_zinstant_payload(&body);
    assert!(
        out.blocks.iter().any(
            |b| matches!(b, RichBlock::Paragraph(p) if p.plain() == "Nhắn quan tâm để nhận quà")
        )
    );
    assert!(out.blocks.iter().any(|b| matches!(
        b,
        RichBlock::Button { label, url, .. } if label == "Nhận quà" && url == "https://go.zadn.vn/gift"
    )));
}

#[test]
fn merge_zinstant_keeps_local_fallbacks() {
    let local = RichMessage {
        title: "Khuyến mãi".into(),
        subtitle: "Mô tả từ bundle_data".into(),
        blocks: vec![
            RichBlock::Paragraph(RichInline::from_text("Nhắn quan tâm")),
            RichBlock::Button {
                label: "Xem".into(),
                url: "https://x.vn/1".into(),
                action: "openUrl".into(),
                payload: String::new(),
            },
        ],
        data_url: "https://x.vn/data?data=html".into(),
        source: RichSource::ZinstantLocal,
        ..Default::default()
    };
    let html = ZinstantHtml {
        banner: "https://cdn/banner.jpg".into(),
        banner_dark: Some("https://cdn/banner-d.jpg".into()),
        blocks: vec![
            RichBlock::Paragraph(RichInline::from_text("Nội dung template")),
            RichBlock::Button {
                label: "Xem".into(),
                url: "https://x.vn/1".into(),
                action: "openUrl".into(),
                payload: String::new(),
            },
        ],
        links: vec![RichLink {
            label: "help".into(),
            url: "https://x.vn/help".into(),
        }],
        ..Default::default()
    };
    let merged = merge_zinstant(&local, &html);
    assert_eq!(merged.title, "Khuyến mãi");
    assert_eq!(merged.subtitle, "Mô tả từ bundle_data");
    assert_eq!(merged.banner, "https://cdn/banner.jpg");
    assert_eq!(
        merged.banner_dark.as_deref(),
        Some("https://cdn/banner-d.jpg")
    );
    assert_eq!(merged.source, RichSource::ZinstantHtml);
    let paras: Vec<String> = merged
        .blocks
        .iter()
        .filter_map(|b| match b {
            RichBlock::Paragraph(p) => Some(p.plain()),
            _ => None,
        })
        .collect();
    assert!(paras.contains(&"Nhắn quan tâm".to_string()));
    assert!(paras.contains(&"Nội dung template".to_string()));
    let btns = merged
        .blocks
        .iter()
        .filter(|b| matches!(b, RichBlock::Button { .. }))
        .count();
    assert_eq!(btns, 1);
    assert_eq!(merged.links.len(), 1);
}

#[test]
fn parse_html_attribute_edge_cases() {
    let nodes = parse_html(r#"<img src="a.png" data-x='b' disabled>"#);
    let HN::El(el) = &nodes[0] else {
        panic!("expected img");
    };
    assert_eq!(el.tag, "img");
    assert_eq!(el.attr("src"), Some("a.png"));
    assert_eq!(el.attr("data-x"), Some("b"));
    assert!(el.attrs.iter().any(|(k, _)| k == "disabled"));
}

#[test]
fn decode_entities_basic() {
    assert_eq!(decode_entities("a&amp;b"), "a&b");
    assert_eq!(decode_entities("&lt;tag&gt;"), "<tag>");
    assert_eq!(decode_entities("&#65;&#x42;&nbsp;"), "AB ");
    assert_eq!(decode_entities("&nope;"), "&nope;");
}

#[test]
fn fallback_image_picks_first_non_empty_image_block() {
    let blocks = vec![
        RichBlock::Paragraph(RichInline::from_text("không phải ảnh")),
        RichBlock::Image {
            url: "https://cdn.zadn.vn/one.jpg".into(),
            alt: "một".into(),
        },
        RichBlock::Image {
            url: "https://cdn.zadn.vn/two.jpg".into(),
            alt: String::new(),
        },
    ];
    assert_eq!(
        fallback_image(&blocks).as_deref(),
        Some("https://cdn.zadn.vn/one.jpg")
    );
    assert_eq!(
        fallback_image(&[RichBlock::Heading(RichInline::from_text("a"))]),
        None
    );
    assert_eq!(fallback_image(&[]), None);
    let empty_img = vec![RichBlock::Image {
        url: String::new(),
        alt: "x".into(),
    }];
    assert_eq!(fallback_image(&empty_img), None);
}

#[test]
fn banner_for_theme_selects_dark_variant() {
    assert_eq!(
        banner_for_theme(
            "https://cdn.zadn.vn/light.jpg",
            Some("https://cdn.zadn.vn/dark.jpg".into()),
            true
        ),
        "https://cdn.zadn.vn/dark.jpg"
    );
    assert_eq!(
        banner_for_theme("https://cdn.zadn.vn/light.jpg", None, true),
        "https://cdn.zadn.vn/light.jpg"
    );
    assert_eq!(
        banner_for_theme(
            "https://cdn.zadn.vn/light.jpg",
            Some("https://cdn.zadn.vn/dark.jpg".into()),
            false
        ),
        "https://cdn.zadn.vn/light.jpg"
    );
    assert_eq!(
        banner_for_theme("light.jpg", Some("  ".into()), true),
        "light.jpg"
    );
}

#[test]
fn parse_zinstant_html_preserves_image_inside_anchor() {
    let html = r#"<div>
        <a href="https://shop.zadn.vn/km"><img src="https://cdn.zadn.vn/km.jpg" alt="khuyen mai"></a>
        <p>Chi tiết <a href="https://oa.zalo.me/h">tại đây</a></p>
    </div>"#;
    let out = parse_zinstant_html(html);
    assert!(out.blocks.iter().any(|b| matches!(
        b,
        RichBlock::Image { url, alt } if url == "https://cdn.zadn.vn/km.jpg" && alt == "khuyen mai"
    )));
    assert!(out.links.iter().any(|l| l.url == "https://shop.zadn.vn/km"));
    assert!(
        out.links
            .iter()
            .any(|l| l.url == "https://oa.zalo.me/h" && l.label == "tại đây")
    );
    assert!(
        out.blocks
            .iter()
            .any(|b| matches!(b, RichBlock::Paragraph(p) if p.plain().contains("Chi tiết")))
    );
}

#[test]
fn merge_zinstant_drops_duplicate_local_paragraph_and_preserves_banner() {
    let local = RichMessage {
        banner: "https://cdn.zadn.vn/bundle-banner.jpg".into(),
        blocks: vec![
            RichBlock::Paragraph(RichInline::from_text("Chào bạn! Ưu đãi 50% cho đơn đầu.")),
            RichBlock::Paragraph(RichInline::from_text("Điều kiện áp dụng riêng.")),
        ],
        data_url: "https://x.vn/data?data=html".into(),
        source: RichSource::ZinstantLocal,
        ..Default::default()
    };
    let html = ZinstantHtml {
        blocks: vec![RichBlock::Paragraph(RichInline::from_text(
            "Chào bạn! Ưu đãi 50% cho đơn đầu.",
        ))],
        ..Default::default()
    };
    let merged = merge_zinstant(&local, &html);
    assert_eq!(merged.banner, "https://cdn.zadn.vn/bundle-banner.jpg");
    let paras: Vec<String> = merged
        .blocks
        .iter()
        .filter_map(|b| match b {
            RichBlock::Paragraph(p) => Some(p.plain()),
            _ => None,
        })
        .collect();
    assert_eq!(
        paras,
        vec![
            "Điều kiện áp dụng riêng.".to_string(),
            "Chào bạn! Ưu đãi 50% cho đơn đầu.".to_string()
        ]
    );
}

#[test]
fn slider_stickers_and_merged_blocks_are_capped() {
    let mut html = String::from(r#"<div target=new_friend>"#);
    for i in 1..=60 {
        html.push_str(&format!(r#"<div><div id="{i}" class="slider_item"></div>"#));
    }
    for _ in 1..=60 {
        html.push_str("</div>");
    }
    html.push_str("</div>");
    let parsed = parse_zinstant_payload(&html);
    let greeting = parsed.greeting.expect("greeting parsed");
    assert_eq!(greeting.stickers.len(), 32);

    let mut many_blocks = String::from("<div>");
    for i in 0..250 {
        many_blocks.push_str(&format!("<p>Paragraph {i}</p>"));
    }
    many_blocks.push_str("</div>");
    let z = parse_zinstant_payload(&many_blocks);
    assert_eq!(z.blocks.len(), 128);
}

#[test]
fn zinstant_attr_theme_enforces_max_theme_json_bytes() {
    let pad_len = MAX_THEME_JSON_BYTES + 64;
    let oversized = format!(
        r#"<div>
            <button class="oa_cta">Confirm</button>
            <zinstant-attr-theme>{{"oa_cta":{{"data-click-action":"push_act","data-click-data":"{}"}}}}</zinstant-attr-theme>
        </div>"#,
        "x".repeat(pad_len)
    );
    let out = parse_zinstant_html(&oversized);
    let btn = out
        .blocks
        .iter()
        .find_map(|b| match b {
            RichBlock::Button {
                label,
                url,
                action,
                payload,
            } => Some((label.clone(), url.clone(), action.clone(), payload.clone())),
            _ => None,
        })
        .expect("button element still parsed");
    assert_eq!(btn.0, "Confirm");
    assert_eq!(btn.1, "");
    assert_eq!(btn.2, "");
    assert_eq!(btn.3, "");
}

#[test]
fn zinstant_extracts_oa_payload_from_direct_attr_and_theme_class() {
    let html = r#"<div>
        <button class="btn_direct" data-click-action="action.query"
                data-click-data='{"cmd":"confirm","order":"ORD-1"}'>Xác nhận</button>
        <span class="btn_theme">Đánh giá</span>
        <button class="btn_cal" data-click-action="action.open.calendar.event"
                data-click-data='{"eventId":99}'>Xem lịch</button>
        <zinstant-attr-theme>{
            "btn_theme": {
                "data-click-action": "push_act",
                "data-click-data": "{\"rate\":5,\"ticket\":\"T-42\"}"
            }
        }</zinstant-attr-theme>
    </div>"#;
    let out = parse_zinstant_html(html);
    let buttons: Vec<(String, String, String, String)> = out
        .blocks
        .iter()
        .filter_map(|b| match b {
            RichBlock::Button {
                label,
                url,
                action,
                payload,
            } => Some((label.clone(), url.clone(), action.clone(), payload.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(buttons.len(), 3, "expected 3 buttons, got {buttons:?}");

    assert_eq!(buttons[0].0, "Xác nhận");
    assert_eq!(buttons[0].1, "");
    assert_eq!(buttons[0].2, "action.query");
    assert_eq!(buttons[0].3, r#"{"cmd":"confirm","order":"ORD-1"}"#);
    assert!(is_interactive_oa_query(
        &buttons[0].1,
        &buttons[0].2,
        &buttons[0].3
    ));

    assert_eq!(buttons[1].0, "Đánh giá");
    assert_eq!(buttons[1].1, "");
    assert_eq!(buttons[1].2, "push_act");
    assert_eq!(buttons[1].3, r#"{"rate":5,"ticket":"T-42"}"#);
    assert!(is_interactive_oa_query(
        &buttons[1].1,
        &buttons[1].2,
        &buttons[1].3
    ));

    assert_eq!(buttons[2].0, "Xem lịch");
    assert_eq!(buttons[2].1, "");
    assert_eq!(buttons[2].2, "action.open.calendar.event");
    assert_eq!(buttons[2].3, "");
    assert!(!is_interactive_oa_query(
        &buttons[2].1,
        &buttons[2].2,
        &buttons[2].3
    ));
}

#[test]
fn is_interactive_oa_query_rules() {
    assert!(is_interactive_oa_query("", "push_act", ""));
    assert!(is_interactive_oa_query("", "", r#"{"id":1}"#));
    assert!(is_interactive_oa_query("", "action.query", r#"{"id":1}"#));

    assert!(!is_interactive_oa_query("", "", ""));
    assert!(!is_interactive_oa_query("   ", "  ", "\t"));
    assert!(!is_interactive_oa_query(
        "https://zalo.me",
        "action.query",
        r#"{"id":1}"#
    ));
    assert!(!is_interactive_oa_query(
        "",
        "action.open.calendar.event",
        r#"{"id":1}"#
    ));
    assert!(!is_interactive_oa_query(
        "",
        "action.group.create.reminder",
        ""
    ));
    assert!(!is_interactive_oa_query("", "action.open.GroupTopic", ""));
}

#[test]
fn zinstant_rejects_oversized_theme_and_forbidden_scheme_action_or_json_payload() {
    let huge_padding = "a".repeat(MAX_THEME_JSON_BYTES + 128);
    let oversized_html = format!(
        r#"<div>
            <zinstant-attr-theme>{{"btn":{{"data-click-data":"{huge_padding}"}}}}</zinstant-attr-theme>
            <span class="btn" data-click-action="push_act">OK</span>
        </div>"#
    );
    let oversized_out = parse_zinstant_html(&oversized_html);
    let ok_btn = oversized_out
        .blocks
        .iter()
        .find_map(|b| match b {
            RichBlock::Button {
                label,
                url,
                action,
                payload,
            } if label == "OK" => Some((url.clone(), action.clone(), payload.clone())),
            _ => None,
        })
        .expect("sibling button parsed");
    assert_eq!(ok_btn.0, "");
    assert_eq!(ok_btn.1, "push_act");
    assert_eq!(ok_btn.2, "");

    // Forbidden URL schemes in `data-click-action` or JSON-wrapped `data-click-data` must be rejected.
    let bad_html = r#"<div>
        <button data-click-action="javascript:alert(1)">BadAction</button>
        <button data-click-action="oa.open" data-click-data='{"url":"javascript:alert(1)"}'>BadJsonUrl</button>
        <button class="b" data-click-action="oa.open">ThemeBad</button>
        <zinstant-attr-theme>{"b":{"data-click-data":{"url":"data:text/html,<script>"}}}</zinstant-attr-theme>
    </div>"#;
    let bad_out = parse_zinstant_html(bad_html);
    for b in &bad_out.blocks {
        if let RichBlock::Button {
            label,
            url,
            action,
            payload,
        } = b
        {
            if label == "BadAction" {
                assert!(
                    !is_interactive_oa_query(url, action, payload),
                    "forbidden scheme in action must not be interactive OA query: action={action:?}"
                );
            } else {
                assert!(
                    payload.is_empty(),
                    "JSON-wrapped forbidden scheme must not survive in payload for {label:?}: payload={payload:?}"
                );
            }
        }
    }
}
