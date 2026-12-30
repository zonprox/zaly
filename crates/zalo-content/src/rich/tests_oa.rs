//! OA / ZNS v2 structured card, FlatBuffers, reminder, and greeting e-card tests.

use serde_json::json;

use super::*;

fn escape_once(s: &str) -> String {
    json!(s).to_string()
}

#[test]
fn bundle_cta_background_icon_click_data_extracted() {
    let item = json!({
        "data_url": "https://zinst-stc.zadn.vn/zinstant/data/1?data=html",
        "clickData": "{\"url\":\"https://shop.zadn.vn/item\"}"
    })
    .to_string();
    let bundle = json!({
        "broadcastId": "55",
        "background": "https://cdn.zadn.vn/bg-card.jpg",
        "icon": "https://cdn.zadn.vn/oa-ic.png",
        "cta": {"label": "Nhận ưu đãi", "url": "https://go.zadn.vn/ct"},
        "type": "single"
    })
    .to_string();
    let params = json!({ "item": item, "bundle_data": bundle }).to_string();
    let content = json!({ "action": "zinstant", "params": params }).to_string();

    let rich = rich_from_content("chat.webcontent.v2", &content).expect("decodable");
    assert_eq!(rich.banner, "https://cdn.zadn.vn/bg-card.jpg");
    let oa = rich.oa.clone().expect("oa");
    assert!(
        oa.icons
            .contains(&"https://cdn.zadn.vn/oa-ic.png".to_string())
    );
    assert!(rich.blocks.iter().any(|b| matches!(
        b,
        RichBlock::Button { label, url, .. }
            if label == "Nhận ưu đãi" && url == "https://go.zadn.vn/ct"
    )));
    assert!(
        rich.cards
            .iter()
            .any(|c| c.url == "https://shop.zadn.vn/item")
            || rich
                .links
                .iter()
                .any(|l| l.url == "https://shop.zadn.vn/item")
    );
}

#[test]
fn icon_only_oa_is_not_renderable() {
    let bundle = json!({
        "broadcastId": "77",
        "icon": "https://cdn.zadn.vn/oa-ic.png",
        "type": "single"
    })
    .to_string();
    let params = json!({ "bundle_data": bundle }).to_string();
    let content = json!({ "action": "zinstant", "params": params }).to_string();

    let rich = rich_from_content("chat.webcontent.v2", &content).expect("has oa metadata");
    assert!(rich.oa.is_some());
    assert!(!rich.renderable());
    let with_banner = RichMessage {
        oa: rich.oa.clone(),
        banner: "https://cdn.zadn.vn/bg.jpg".into(),
        ..Default::default()
    };
    assert!(with_banner.renderable());
    let zinstant = RichMessage {
        data_url: "https://zinst-stc.zadn.vn/zinstant/data/1?data=html".into(),
        ..Default::default()
    };
    assert!(zinstant.renderable());
    assert!(!RichMessage::default().renderable());
}

#[test]
fn content_leading_whitespace_and_double_escape_decode() {
    let inner = json!({
        "title": "Khuyến mãi 12.12",
        "description": "Giảm đến 50%",
        "href": "https://shop.zadn.vn/sale"
    })
    .to_string();
    let double_escaped = escape_once(&inner);
    let rich = rich_from_content("webchat", &double_escaped).expect("double-escaped decodes");
    assert_eq!(rich.title, "Khuyến mãi 12.12");
    assert_eq!(rich.subtitle, "Giảm đến 50%");
    assert!(
        rich.cards
            .iter()
            .any(|c| c.url == "https://shop.zadn.vn/sale")
    );

    let spaced = format!("  {inner}");
    let rich = rich_from_content("chat.webcontent", &spaced).expect("leading whitespace decodes");
    assert_eq!(rich.title, "Khuyến mãi 12.12");
    assert!(rich_from_content("webchat", "xin chào bạn").is_none());
}

#[test]
fn reminder_action_label_v2_and_flatbuffers_zinstant_decode() {
    let content = json!({
        "title": "Dô La tạo nhắc hẹn mới probe nhac hen",
        "actions": [
            {
                "actionType": "action.open.calendar.event",
                "actionLabel": "Xem",
                "actionLabelv2": { "vi": "Xem chi tiết", "en": "View" }
            },
            {
                "actionType": "action.group.create.reminder",
                "actionLabelv2": { "vi": "Tạo mới", "en": "Create" }
            }
        ]
    })
    .to_string();
    let rich = rich_from_content("chat.zinstant", &content).expect("reminder decodable");
    assert!(rich.blocks.iter().any(|b| matches!(
        b,
        RichBlock::Button { label, action, .. }
            if label == "Xem" && action == "action.open.calendar.event"
    )));
    assert!(rich.blocks.iter().any(|b| matches!(
        b,
        RichBlock::Button { label, action, .. }
            if label == "Tạo mới" && action == "action.group.create.reminder"
    )));

    let mut fb = Vec::new();
    let push_fb_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
    };
    fb.extend_from_slice(&[0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    push_fb_str(
        &mut fb,
        "https://res-zalo.zadn.vn/upload/media/2026/12/3/banner_zstyle.png",
    );
    push_fb_str(
        &mut fb,
        "Quà lớn nhất năm: Chỉ 9K dùng zStyle thả ga suốt 2 tháng!",
    );
    push_fb_str(&mut fb, "https://zalo.me/s/zstyle/promo");
    let decoded = decode_zinstant_bytes(&fb).expect("flatbuffers zinstant");
    assert!(decoded.contains("banner_zstyle.png"));
    assert!(decoded.contains("Chỉ 9K dùng zStyle"));
    assert!(decoded.contains("https://zalo.me/s/zstyle/promo"));

    let rem_ecard = json!({
        "title": "⏰ Nhớ làm",
        "description": "Thứ Bảy, 5 tháng 12 lúc 11:55",
        "href": "https://res-zalo.zadn.vn/upload/media/2018/8/3/reminder_2_1533262255293_116971.png",
        "action": "show.profile",
        "type": "8",
        "params": "{\"actions\":[{\"name\":\"\",\"actionId\":\"action.open.reminder\"}]}"
    })
    .to_string();
    let rem_rich = rich_from_content("chat.ecard", &rem_ecard).expect("reminder ecard decodable");
    assert!(rem_rich.greeting.is_none());
    assert!(rem_rich.banner.is_empty());

    let mut wfb = Vec::new();
    wfb.extend_from_slice(&[0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    push_fb_str(&mut wfb, r#"[{"hours":"6-17"}]"#);
    push_fb_str(&mut wfb, r#"const PROVINCE_ID = "29";"#);
    push_fb_str(
        &mut wfb,
        "Chúc một ngày tốt lành, thời tiết TP. Hồ Chí Minh hôm nay: Mây rải rác.",
    );
    push_fb_str(
        &mut wfb,
        "https://res-zalo.zadn.vn/upload/media/2019/6/5/ecard03_weather.jpg",
    );
    let wdec = decode_zinstant_bytes(&wfb).expect("weather flatbuffers");
    assert!(!wdec.contains("PROVINCE_ID"));
    assert!(!wdec.contains("hours"));
    assert!(wdec.contains("ecard03_weather.jpg"));
    assert!(wdec.contains("Mây rải rác"));
}

#[test]
fn reminder_templates_compact_vi_and_drop_en_noise() {
    let body = r#"<div><h3>reminder|remind</h3><p>Nhắc hẹn: Nhớ làm</p><p>Reminder: Nhớ làm</p><p>Chủ Nhật, 01 tháng 11 lúc 01:35</p><p>Sunday, November 1st at 01:35</p><p>MỞ LỊCH</p><p>OPEN CALENDAR</p><p><a class="btn">Xem</a></p></div>"#;
    let z = parse_zinstant_payload(body);
    assert_eq!(z.title, "Nhắc hẹn: Nhớ làm");
    assert!(z.description.contains("lúc 01:35"));
    let texts: Vec<String> = z
        .blocks
        .iter()
        .filter_map(|b| match b {
            RichBlock::Paragraph(i) => Some(i.plain()),
            _ => None,
        })
        .collect();
    assert!(
        !texts.iter().any(|t| t.contains("Reminder:")
            || t.contains("November")
            || t.contains("OPEN CALENDAR"))
    );
    assert!(
        !z.blocks
            .iter()
            .any(|b| matches!(b, RichBlock::Heading(h) if h.plain().contains("reminder|")))
    );

    let body_new = r#"<div><h3>reminder|new</h3><p>Bạn</p><p>Minh Anh</p><p>đã tạo một nhắc hẹn</p><p>created a reminder</p><p>THG 12</p><p>Nhớ làm</p><p>Thứ Bảy, 05 tháng 12 lúc 11:55</p><p>Saturday, December 5th at 11:55</p><p>Lặp lại hằng ngày</p><p>Repeats daily</p></div>"#;
    let z2 = parse_zinstant_payload(body_new);
    assert_eq!(z2.title, "Minh Anh đã tạo một nhắc hẹn");
    assert!(z2.description.contains("lúc 11:55"));
}

#[test]
fn greeting_ecard_new_friend_and_birthday_distinction() {
    let body = r#"<html lang="en"><head><meta name="viewport" content="target=new_friend"></head><body><div class="card_container" id="new_friend"><p class="title">Bạn và <span>.</span><i18n>You and <span>.</span></i18n></p><p class="title">&nbsp;đã trở thành bạn bè<i18n>has become friends</i18n></p><div id="19773" class="slider_item"><img class="sticker_img"></div><div id="18009" class="slider_item"><img class="sticker_img"></div><div id="23037" class="slider_item"><img class="sticker_img"></div></div></body></html>"#;
    let z = parse_zinstant_payload(body);
    let g = z.greeting.expect("new_friend greeting");
    assert_eq!(g.stickers.len(), 3);
    assert!(g.stickers.contains(&(19773, 0, 7)));
    assert!(z.blocks.is_empty());

    let content = json!({
        "params": json!({
            "item": {
                "zinstantdata_id": "templateId=16321",
                "bundle_data": "{\"friend_uid\": \"123456789\"}",
                "data_url": "https://zinst-stc.zadn.vn/static/4e/16321/sample"
            },
            "customMsg": {
                "msg": { "vi": "Bạn vừa kết bạn với Nguyễn Tiến Huy" }
            }
        }).to_string()
    })
    .to_string();
    let local = rich_from_content("chat.webcontent", &content).expect("local new_friend");
    let html = r#"<html lang="en"><head><meta name="viewport" content="target=new_friend"><style>._s1--theme-dark{background-image:url(https://res-zalo.zadn.vn/upload/media/dark.png);}<zinstant-attr-theme>[{"id":"_s13","_s13":{"data-click-data":"{&quot;id&quot;:&quot;29557&quot;,&quot;catId&quot;:&quot;10882&quot;,&quot;type&quot;:&quot;3&quot;}","data-click-action":"action.open.sendsticker"}}]</zinstant-attr-theme></style></head><body><div class="card_container _s1" id="new_friend"><p class="title">Bạn và <span id="friend_name">.</span></p><div id="28838" class="slider_item _s13"><img class="sticker_img"></div></div></body></html>"#;
    let merged = merge_zinstant(&local, &parse_zinstant_payload(html));
    let mg = merged.greeting.expect("merged greeting");
    assert_eq!(mg.friend_uid, "123456789");
    assert!(mg.stickers.contains(&(29557, 10882, 3)));
    assert!(!mg.stickers.iter().any(|(id, _, _)| *id == 28838));
    assert!(!merged.subtitle.contains("Bạn và ."));
    assert!(mg.is_new_friend && !mg.is_birthday);

    let bday_ecard = json!({
        "title": "Hôm nay là sinh nhật của Võ Như Vinh",
        "description": "Hãy gửi lời chúc mừng sinh nhật đến bạn ấy",
        "href": "https://res-zalo.zadn.vn/upload/media/2021/ecard_bd_01.png",
        "params": json!({
            "actions": [{
                "actionId": "action.open.sendsticker",
                "data": { "catId": 10651, "id": 26236, "type": 7 }
            }]
        }).to_string()
    })
    .to_string();
    let g_ec = rich_from_content("chat.ecard", &bday_ecard)
        .expect("birthday ecard")
        .greeting
        .expect("birthday greeting");
    assert!(g_ec.is_birthday && !g_ec.is_new_friend);
}

#[test]
fn rich_from_content_multi_attaches_and_zns_tables() {
    let content = json!({
        "title": "SỐT NHẸ, TƯỞNG CẢM CÚM",
        "description": "Cứu sống bệnh nhân nguy kịch do sốt xuất huyết",
        "href": "https://oa.zalo.me/longchau/main",
        "thumb": "https://cdn.zadn.vn/hero.jpg",
        "attaches": [
            {
                "title": "SỐT NHẸ, TƯỞNG CẢM CÚM",
                "href": "https://oa.zalo.me/longchau/main",
                "thumb": "https://cdn.zadn.vn/hero.jpg"
            },
            {
                "title": "LONG CHÂU CÓ ĐẦY ĐỦ VẮC XIN PHÒNG SỐT XUẤT HUYẾT",
                "href": "https://oa.zalo.me/longchau/sub1",
                "thumb": "https://cdn.zadn.vn/sub1.jpg"
            }
        ]
    })
    .to_string();
    let rich = rich_from_content("chat.list.action", &content).expect("OA multi-item");
    assert!(rich.cards.len() >= 2);

    let html = "<div><h3>Xác nhận</h3><table><tr><td>Mã</td><td>MB-01</td></tr><tr><td>Ngày</td><td>09/12/2026</td></tr></table></div>";
    let parsed = parse_zinstant_html(html);
    assert!(parsed.blocks.iter().any(|b| matches!(
        b,
        RichBlock::Table(rows) if rows.len() == 2 && rows[0] == ("Mã".to_string(), "MB-01".to_string())
    )));
}

#[test]
fn rich_from_content_decodes_gzip_base64_zinstant_v2_and_zns_sections() {
    use base64::Engine as _;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write as _;

    let encode_v2 = |bundle_val: serde_json::Value, fallback_vi: &str| -> String {
        let payload = json!({
            "item": { "zinstantdata_id": "templateId=17175", "data_type": 2, "data_url": "https://zinst-stc.zadn.vn/static/4e/17175/a" },
            "pcItem": { "zinstantdata_id": "templateId=17175", "data_type": 4, "data_url": "https://zinst-stc.zadn.vn/static/4e/17175/b" },
            "bundle_data": bundle_val.to_string(),
        })
        .to_string();
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(payload.as_bytes()).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(enc.finish().unwrap());
        json!({
            "zinstantData": { "type": 0, "data": b64 },
            "zinstantMsg": { "type": 27, "customMsg": { "msg": { "vi": fallback_vi }, "highLightsV2": [] } }
        })
        .to_string()
    };

    let lc = encode_v2(
        json!({
            "oa_id": "307728113",
            "sections": [
                { "logo": { "l": "https://stc-oa.zdn.vn/uploads/lc-light.png", "d": "https://stc-oa.zdn.vn/uploads/lc-dark.png" } },
                { "title": "QUÝ KHÁCH ĐÃ ĐẶT LỊCH HẸN THÀNH CÔNG!" },
                { "p": "Long Châu xác nhận lịch hẹn tiêm chủng của Quý khách như sau:" },
                { "table": [
                    { "k": "Người tiêm chủng:", "v": "Nguyễn Văn A" },
                    { "k": "Mã tiêm chủng:", "v": "LP5370992" }
                ] },
                { "cta": [
                    { "type": "button-primary", "text": "Liên hệ Tổng đài", "action": "oa.open.phone", "data": "18006928" }
                ] }
            ]
        }),
        "QUÝ KHÁCH ĐÃ ĐẶT LỊCH HẸN THÀNH CÔNG!",
    );
    let r_lc = rich_from_content("chat.webcontent.v2", &lc).expect("Long Chau ZNS");
    assert_eq!(r_lc.logo, "https://stc-oa.zdn.vn/uploads/lc-light.png");
    assert_eq!(
        r_lc.logo_dark.as_deref(),
        Some("https://stc-oa.zdn.vn/uploads/lc-dark.png")
    );
    assert!(r_lc.data_url.is_empty());
    assert!(r_lc.blocks.iter().any(|b| matches!(
        b,
        RichBlock::Button { label, url, action, .. }
            if label == "Liên hệ Tổng đài" && url == "tel:18006928" && action.starts_with("zns.primary")
    )));
}

#[test]
fn rich_from_content_top_level_array_and_wrapped_oa_array() {
    let arr = json!([
        {
            "title": "+20% Viettel - Thứ Năm may mắn, nạp thẻ liền tay!",
            "description": "Tặng 20% giá trị thẻ nạp trong ngày khuyến mại.",
            "href": "https://oa.zalo.me/viettel/promo",
            "thumb": "https://cdn.zadn.vn/viettel-banner.jpg"
        },
        {
            "title": "Nạp ngay trên Zalo",
            "description": "null",
            "href": "https://oa.zalo.me/viettel/topup",
            "thumb": "https://cdn.zadn.vn/topup-icon.png"
        }
    ]);
    let r1 = rich_from_content("chat.list.action", &arr.to_string()).expect("OA array");
    assert_eq!(
        r1.title,
        "+20% Viettel - Thứ Năm may mắn, nạp thẻ liền tay!"
    );
    assert_eq!(r1.banner, "https://cdn.zadn.vn/viettel-banner.jpg");
    let sub = r1
        .cards
        .iter()
        .find(|c| c.title == "Nạp ngay trên Zalo")
        .expect("sub-card");
    assert!(sub.description.is_empty());

    let wrapped = json!({ "text": arr.to_string() }).to_string();
    let r2 = rich_from_content("chat.list.action", &wrapped).expect("wrapped OA array");
    assert_eq!(r2.banner, "https://cdn.zadn.vn/viettel-banner.jpg");
}
