use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use zalo_domain::config::ZaloCoreConfig;
use zalo_protocol::auth::{login, qr, webqr};
use zalo_protocol::context::{PC_USER_AGENT, create_context, create_pc_context};
use zalo_protocol::{crypto, http, utils, ws};

const SAMPLE_IMEI: &str = "00000000-0000-4000-8000-000000000001-0123456789abcdef0123456789abcdef";

fn spawn_echo_server(
    port: u16,
    buf_len: usize,
) -> (Arc<Mutex<Vec<u8>>>, tokio::task::JoinHandle<()>) {
    let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
    let seen_tx = seen.clone();
    let handle = tokio::task::spawn_blocking(move || {
        let l = TcpListener::bind(format!("127.0.0.1:{port}")).unwrap();
        let (mut s, _) = l.accept().unwrap();
        let mut buf = vec![0u8; buf_len];
        let n = s.read(&mut buf).unwrap();
        *seen_tx.lock().unwrap() = buf[..n].to_vec();
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    });
    (seen, handle)
}

fn load_session_json() -> serde_json::Value {
    let home = std::env::var("HOME").unwrap();
    let p = format!("{home}/.local/share/vn.muoi.zaly/session.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn store_session() -> (String, String, String, serde_json::Value) {
    let v = load_session_json();
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    (
        s("secret_key"),
        s("imei"),
        s("cookies"),
        v.get("service_map")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    )
}

fn tmp_cookies() -> String {
    let jar = std::fs::read_to_string("/tmp/zalo-cookies.json").unwrap();
    let arr: Vec<serde_json::Value> = serde_json::from_str(&jar).unwrap();
    arr.iter()
        .filter_map(|c| {
            let (n, v) = (c.get("name")?.as_str()?, c.get("value")?.as_str()?);
            (!v.is_empty() && !v.eq_ignore_ascii_case("EXPIRED")).then(|| format!("{n}={v}"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn urlencoding(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn sample_preview(v: &serde_json::Value, max: usize) -> String {
    serde_json::to_string(v)
        .unwrap()
        .chars()
        .take(max)
        .collect()
}

async fn run_pc_probes(cases: Vec<(String, &str, &str, serde_json::Value)>) {
    let (secret, imei, cookies, _) = store_session();
    let mut ctx = create_pc_context(None);
    ctx.imei = Some(imei);
    for (tag, host, path, payload) in cases {
        match http::pc_get_with_cookies(&ctx, &secret, host, path, &payload, Some(&cookies)).await {
            Ok(v) => println!("{tag} OK {}", sample_preview(&v, 300)),
            Err(e) => println!("{tag} ERR {e}"),
        }
    }
}

async fn echo_jar_cookie(port: u16, cookie_str: &str, url_path: &str) -> String {
    let (seen, srv) = spawn_echo_server(port, 16384);
    let jar = reqwest::cookie::Jar::default();
    jar.add_cookie_str(
        cookie_str,
        &format!("http://127.0.0.1:{port}/").parse().unwrap(),
    );
    let client = reqwest::Client::builder()
        .cookie_provider(Arc::new(jar))
        .build()
        .unwrap();
    let r = client
        .get(format!("http://127.0.0.1:{port}{url_path}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let _ = srv.await;
    String::from_utf8_lossy(&seen.lock().unwrap())
        .lines()
        .find(|l| l.to_lowercase().starts_with("cookie:"))
        .unwrap_or("NO-COOKIE")
        .to_string()
}

fn build_login_info_url(ctx: &zalo_protocol::context::Context, base: &str) -> String {
    let payload = login::login_data_payload(ctx);
    let enc = login::encrypt_params(ctx, &payload, "getlogininfo", true).unwrap();
    let mut qp = enc.params.clone();
    qp.insert("nretry".to_string(), "0".to_string());
    utils::make_url(ctx, base, &qp, false).unwrap()
}

fn print_wire_headers(label: &str, raw: &[u8], limit: usize) {
    for line in String::from_utf8_lossy(raw).lines().take(limit) {
        let l = line.to_lowercase();
        if l.starts_with("get ")
            || l.starts_with("cookie")
            || l.starts_with("user-agent")
            || l.starts_with("origin")
            || l.starts_with("referer")
            || l.starts_with("accept")
            || l.starts_with("host")
        {
            println!("{label}: {line}");
        }
    }
}

/// Live network test: request a real QR (safe — no scan = no session).
/// Run: `ZALO_LAB_PROXY=http://127.0.0.1:8080 cargo test -p zalo-protocol --test qr_live -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn live_request_qr() {
    let mut ctx = create_pc_context(None);
    ctx.imei = Some(utils::new_imei(PC_USER_AGENT));
    let client = qr::http_client().unwrap();
    let jar = webqr::WebQrCookieJar::new();
    let begun = qr::request_qr(&client, &mut ctx, &jar)
        .await
        .expect("reqqr failed");
    assert!(!begun.scan_url.is_empty(), "empty scan url");
    assert!(!begun.qr_image_b64.is_empty(), "empty qr image");
    println!(
        "OK scan={} img_len={}",
        begun.scan_url,
        begun.qr_image_b64.len()
    );
}

#[tokio::test]
#[ignore]
async fn debug_poll_connect_error() {
    let client = qr::http_client().unwrap();
    let url = "https://qr.id.zalo.me/polling/qr/waiting?src=pc&code=TESTCODE";
    match client.get(url).send().await {
        Ok(r) => println!("OK status={} ", r.status()),
        Err(e) => {
            println!("ERR display: {e}\nERR debug: {e:?}");
            let mut src = std::error::Error::source(&e);
            while let Some(s) = src {
                println!("CAUSE: {s}");
                src = s.source();
            }
            println!(
                "is_connect={} is_timeout={} is_request={}",
                e.is_connect(),
                e.is_timeout(),
                e.is_request()
            );
        }
    }
}

#[tokio::test]
#[ignore]
async fn debug_first_scan_poll() {
    let mut ctx = create_pc_context(None);
    ctx.imei = Some(utils::new_imei(PC_USER_AGENT));
    let client = qr::http_client().unwrap();
    let jar = webqr::WebQrCookieJar::new();
    let begun = qr::request_qr(&client, &mut ctx, &jar)
        .await
        .expect("reqqr");
    println!("SCAN_URL={}", begun.scan_url);
    match qr::poll_scan(&client, &begun.scan_url, &jar).await {
        Ok(s) => println!("FIRST_POLL={s:?}"),
        Err(e) => println!("FIRST_POLL_ERR={e}"),
    }
}

#[tokio::test]
#[ignore]
async fn debug_web_qr_first_poll() {
    let client = qr::http_client().unwrap();
    let jar = webqr::WebQrCookieJar::new();
    let web_qr = webqr::request_qr(&client, &jar).await.expect("web qr");
    println!(
        "WEB code_len={} img_len={} ver={}",
        web_qr.code.len(),
        web_qr.image_b64.len(),
        web_qr.version
    );
    match webqr::poll_scan(&client, &jar, &web_qr).await {
        Ok(s) => println!("WEB_FIRST_POLL={s:?}"),
        Err(e) => println!("WEB_ERR={e}"),
    }
}

#[tokio::test]
#[ignore]
async fn debug_pc_qr_validity() {
    let mut ctx = create_pc_context(None);
    ctx.imei = Some(utils::new_imei(PC_USER_AGENT));
    let client = qr::http_client().unwrap();
    let jar = webqr::WebQrCookieJar::new();
    let begun = qr::request_qr(&client, &mut ctx, &jar)
        .await
        .expect("reqqr");
    println!("PC_IMG_LEN={}", begun.qr_image_b64.len());
    match qr::poll_scan(&client, &begun.scan_url, &jar).await {
        Ok(s) => println!("PC_FIRST_POLL={s:?}"),
        Err(e) => println!("PC_ERR={e}"),
    }
}

#[tokio::test]
#[ignore]
async fn debug_web_getlogininfo_with_real_cookies() {
    let client = webqr::plain_client(webqr::WEB_UA).unwrap();
    let mut ctx = create_context(None, Some(694));
    ctx.imei = Some(
        ZaloCoreConfig::from_env()
            .test_imei
            .unwrap_or_else(|| utils::new_imei(webqr::WEB_UA)),
    );
    ctx.user_agent = Some(webqr::WEB_UA.into());
    let jar = webqr::WebQrCookieJar::new();
    let (uid, enk) = webqr::get_login_info(&client, &jar, &ctx)
        .await
        .expect("getLoginInfo");
    println!("WEB LOGIN OK uid_len={} enk_len={}", uid.len(), enk.len());
}

#[tokio::test]
#[ignore]
async fn debug_print_login_url() {
    let mut ctx = create_context(None, Some(694));
    ctx.imei = Some(
        ZaloCoreConfig::from_env()
            .test_imei
            .expect("ZALO_TEST_IMEI must be set"),
    );
    ctx.user_agent = Some(webqr::WEB_UA.into());
    let url = build_login_info_url(&ctx, "https://wpa.chat.zalo.me/api/login/getLoginInfo");
    println!("LOGIN_URL={url}");
}

#[test]
fn debug_encrypt_params_shape() {
    let mut ctx = create_context(None, Some(694));
    ctx.imei = Some("test-imei".into());
    let enc =
        login::encrypt_params(&ctx, &serde_json::json!({"a":1}), "getlogininfo", true).unwrap();
    let mut keys: Vec<String> = enc.params.keys().cloned().collect();
    keys.sort();
    println!(
        "ENC_KEYS={keys:?} enk_len={}",
        enc.enk.unwrap_or_default().len()
    );
}

#[test]
fn debug_payload_json() {
    let mut ctx = create_context(None, Some(694));
    ctx.imei = Some(SAMPLE_IMEI.into());
    ctx.language = "vi".into();
    let p = login::login_data_payload(&ctx);
    println!("PAYLOAD_JSON={}", serde_json::to_string(&p).unwrap());
}

#[test]
fn debug_encrypt_self_consistency() {
    let mut ctx = create_context(None, Some(694));
    ctx.imei = Some(SAMPLE_IMEI.into());
    for _ in 0..5 {
        let enc =
            login::encrypt_params(&ctx, &serde_json::json!({"a":1}), "getlogininfo", true).unwrap();
        let key = enc.enk.clone().unwrap();
        let zcid = enc.params.get("zcid").unwrap();
        let zext = enc.params.get("zcid_ext").unwrap();
        let blob = enc.params.get("params").unwrap();
        use md5::Digest as _;
        let n = hex::encode_upper(md5::Md5::digest(zext.as_bytes()));
        let pe = |s: &str| {
            s.chars()
                .enumerate()
                .filter(|(i, _)| i % 2 == 0)
                .map(|(_, c)| c)
                .collect::<String>()
        };
        let po = |s: &str| {
            s.chars()
                .enumerate()
                .filter(|(i, _)| i % 2 == 1)
                .map(|(_, c)| c)
                .collect::<String>()
        };
        let rekey = format!(
            "{}{}{}",
            &pe(&n)[..8],
            &pe(zcid)[..12],
            &po(zcid).chars().rev().collect::<String>()[..12]
        );
        assert_eq!(key, rekey, "derive mismatch");
        let pt = crypto::aes_cbc_decrypt_request_key(&key, blob).unwrap();
        assert_eq!(&pt, b"{\"a\":1}");
    }
}

#[tokio::test]
#[ignore]
async fn debug_jar_sends_cookies() {
    let client = webqr::plain_client(webqr::WEB_UA).unwrap();
    let _ = client
        .get("https://wpa.chat.zalo.me/api/login/checkUpdate")
        .send()
        .await;
    println!("sent");
}

#[tokio::test]
#[ignore]
async fn debug_jar_local_echo() {
    let line = echo_jar_cookie(18924, "zprobed=hello123", "/echo").await;
    println!("ECHO_COOKIE={line}");
    assert!(
        line.contains("zprobed=hello123"),
        "jar did not send cookie: {line}"
    );
}

#[tokio::test]
#[ignore]
async fn debug_jar_domain_cookie() {
    let line = echo_jar_cookie(18925, "zprobed=hello123; Domain=127.0.0.1", "/echo").await;
    println!("DOMAIN_COOKIE={line}");
}

#[tokio::test]
#[ignore]
async fn debug_jarred_client_echo() {
    let (_seen, srv) = spawn_echo_server(18926, 16384);
    std::fs::write(
        "/tmp/fake-cookies.json",
        r#"[{"domain":".127.0.0.1","name":"ztest","value":"abc123"}]"#,
    )
    .unwrap();
    let _c = webqr::jarred_client("/tmp/fake-cookies.json", webqr::WEB_UA).unwrap();
    let got = std::fs::read_to_string("/tmp/fake-cookies.json").unwrap();
    println!("FILE_OK len={}", got.len());
    srv.abort();
    assert!(got.contains("ztest"));
}

#[tokio::test]
#[ignore]
async fn debug_jarred_against_echo() {
    std::fs::write("/tmp/t-cookies.json", r#"[{"domain":".127.0.0.1","name":"zt","value":"v1"},{"domain":".zalo.me","name":"zp","value":"v2"}]"#).unwrap();
    let line = echo_jar_cookie(18927, "zt=v1; Domain=.127.0.0.1", "/").await;
    println!("JAR_ECHO={line}");
}

#[tokio::test]
#[ignore]
async fn debug_reqwest_raw_wire() {
    let (seen, srv) = spawn_echo_server(18928, 32768);
    let client = qr::http_client().unwrap();
    let _ = client
        .get("http://127.0.0.1:18928/api/login/getLoginInfo?client_version=694&enc_ver=v2&nretry=0&params=QUJDJTJGR0klMkIlMkIlM0Q%3D&signkey=abc123&type=30&zcid=ZZZ&zcid_ext=abc")
        .send()
        .await;
    let _ = srv.await;
    print_wire_headers("WIRE", &seen.lock().unwrap(), 12);
}

#[tokio::test]
#[ignore]
async fn debug_production_url_wire() {
    let (seen, srv) = spawn_echo_server(18929, 32768);
    let mut ctx = create_context(None, Some(694));
    ctx.imei = Some(SAMPLE_IMEI.into());
    let u = build_login_info_url(&ctx, "http://127.0.0.1:18929/api/login/getLoginInfo");
    let client = qr::http_client().unwrap();
    let _ = client
        .get(&u)
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .send()
        .await;
    let _ = srv.await;
    print_wire_headers("WIRE2", &seen.lock().unwrap(), usize::MAX);
}

#[tokio::test]
#[ignore]
async fn debug_replay_official_via_reqwest() {
    let url = std::fs::read_to_string("/tmp/official_full_url.txt")
        .unwrap()
        .trim()
        .to_string();
    let plain = qr::http_client().unwrap();
    let v: serde_json::Value = plain
        .get(&url)
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .header("user-agent", webqr::WEB_UA)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    println!(
        "REPLAY_REQWEST error_code={}",
        v.get("error_code").cloned().unwrap_or_default()
    );
}

#[tokio::test]
#[ignore]
async fn debug_pc_thread_list() {
    let v = load_session_json();
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let (uid, secret, imei) = (s("uid"), s("secret_key"), s("imei"));
    assert!(
        !secret.is_empty() && !uid.is_empty(),
        "no session; login first"
    );
    let mut ctx = create_pc_context(None);
    ctx.imei = Some(imei);
    ctx.uid = Some(uid);
    let cookie = tmp_cookies();
    println!("COOKIE_LEN={}", cookie.len());
    for payload in [
        serde_json::json!({}),
        serde_json::json!({"page":1}),
        serde_json::json!({"unread_mark":0}),
    ] {
        match http::pc_get_with_cookies(
            &ctx,
            &secret,
            "https://tt-convers-wpa.chat.zalo.me",
            "/api/preloadconvers/get-last-msgs",
            &payload,
            Some(&cookie),
        )
        .await
        {
            Ok(v) => println!("OK payload={payload} -> {}", sample_preview(&v, 300)),
            Err(e) => println!("ERR payload={payload} -> {e}"),
        }
    }
}

#[tokio::test]
#[ignore]
async fn debug_thread_list_raw() {
    let v = load_session_json();
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let (secret, cookie) = (s("secret_key"), tmp_cookies());
    let body = crypto::encode_aes_secret(&secret, b"{}").unwrap();
    let url = format!(
        "https://tt-convers-wpa.chat.zalo.me/api/preloadconvers/get-last-msgs?zpw_ver=690&zpw_type=23&params={}",
        urlencoding(&body)
    );
    let v: serde_json::Value = reqwest::Client::new()
        .get(&url)
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    println!(
        "OUTER code={} msg={}",
        v.get("error_code").cloned().unwrap_or_default(),
        v.get("error_message").cloned().unwrap_or_default()
    );
    if let Some(d) = v.get("data").and_then(|x| x.as_str()) {
        println!("DATA_HEAD={}", &d[..d.len().min(120)]);
    } else {
        println!("DATA_JSON={}", sample_preview(&v["data"], 300));
    }
}

#[tokio::test]
#[ignore]
async fn debug_production_wire() {
    let (seen, srv) = spawn_echo_server(18931, 32768);
    let mut ctx = create_context(None, Some(694));
    ctx.imei = Some(SAMPLE_IMEI.into());
    let url = build_login_info_url(&ctx, "http://127.0.0.1:18931/api/login/getLoginInfo");
    let client = webqr::plain_client(webqr::WEB_UA).unwrap();
    let _ = client
        .get(&url)
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .header("user-agent", webqr::WEB_UA)
        .send()
        .await;
    let _ = srv.await;
    print_wire_headers("WIRE3", &seen.lock().unwrap(), usize::MAX);
    let q: std::collections::HashMap<String, String> =
        url::form_urlencoded::parse(url.split('?').nth(1).unwrap().as_bytes())
            .into_owned()
            .collect();
    println!("WIRE3_QKEYS: {:?}", q.keys().collect::<Vec<_>>());
}

#[tokio::test]
#[ignore]
async fn debug_threads_from_store() {
    let v = load_session_json();
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let (uid, secret, imei, cookies) = (s("uid"), s("secret_key"), s("imei"), s("cookies"));
    let map = v
        .get("service_map")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    println!(
        "uid={} secret={} cookies={} services={}",
        uid.len(),
        secret.len(),
        cookies.len(),
        map.as_object().map(|o| o.len()).unwrap_or(0)
    );
    let mut ctx = create_pc_context(None);
    ctx.uid = Some(uid);
    ctx.imei = Some(imei.clone());
    let host = http::resolve_host(&map, &["convers", "conversation", "chat"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".into());
    println!("HOST={host}");
    let payload = serde_json::json!({"threadIdLocalMsgId": "{}", "imei": imei});
    match http::pc_get_with_cookies(
        &ctx,
        &secret,
        &host,
        "/api/preloadconvers/get-last-msgs",
        &payload,
        Some(&cookies),
    )
    .await
    {
        Ok(v) => println!("OK sample={}", sample_preview(&v, 500)),
        Err(e) => println!("ERR {e}"),
    }
}

#[tokio::test]
#[ignore]
async fn debug_preview_payloads() {
    let (_, imei, _, _) = store_session();
    let host = "https://tt-convers-wpa.chat.zalo.me";
    let path = "/api/preloadconvers/get-last-msgs";
    run_pc_probes(vec![
        ("str-arr".into(), host, path, serde_json::json!({"threadIdLocalMsgId": "[{\"idTo\":\"1000000000000000001\",\"lastMsgId\":\"9000000000001\"}]", "imei": imei})),
        ("obj".into(), host, path, serde_json::json!({"threadIdLocalMsgId": {"1000000000000000001":"9000000000001"}, "imei": imei})),
        ("empty".into(), host, path, serde_json::json!({"threadIdLocalMsgId": "[]", "imei": imei})),
    ])
    .await;
}

#[tokio::test]
#[ignore]
async fn debug_friends_groups() {
    let (_, imei, _, _) = store_session();
    run_pc_probes(vec![
        (
            "social".into(),
            "https://tt-profile-wpa.chat.zalo.me",
            "/api/social/friend/getfriends",
            serde_json::json!({"incInvalid":0,"page":1,"count":50,"imei":imei}),
        ),
        (
            "group".into(),
            "https://tt-group-wpa.chat.zalo.me",
            "/api/group/getmg-v2",
            serde_json::json!({"incInvalid":0,"page":1,"count":50,"mcount":50,"imei":imei}),
        ),
    ])
    .await;
}

#[tokio::test]
#[ignore]
async fn debug_group_list_v4() {
    let (_, imei, _, _) = store_session();
    let host = "https://tt-group-wpa.chat.zalo.me";
    run_pc_probes(vec![
        (
            "v4".into(),
            host,
            "/api/group/getlg/v4",
            serde_json::json!({"imei": imei}),
        ),
        (
            "v3".into(),
            host,
            "/api/group/getlg/v3",
            serde_json::json!({"imei": imei}),
        ),
    ])
    .await;
}

#[tokio::test]
#[ignore]
async fn debug_history_candidates() {
    let (_, imei, _, _) = store_session();
    let payload = serde_json::json!({"threadid": "1000000000000000001", "count": 20, "globalMsgId": 0, "imei": imei});
    run_pc_probes(vec![
        (
            "chat4-chat".into(),
            "https://tt-chat4-wpa.chat.zalo.me",
            "/api/chat/history",
            payload.clone(),
        ),
        (
            "chat4-msg".into(),
            "https://tt-chat4-wpa.chat.zalo.me",
            "/api/message/history",
            payload.clone(),
        ),
        (
            "convers".into(),
            "https://tt-convers-wpa.chat.zalo.me",
            "/api/conv/history",
            payload.clone(),
        ),
        (
            "chat2".into(),
            "https://tt-chat2-wpa.chat.zalo.me",
            "/api/chat/history",
            payload,
        ),
    ])
    .await;
}

#[tokio::test]
#[ignore]
async fn debug_preview_array_shapes() {
    let (_, imei, _, _) = store_session();
    let host = "https://tt-convers-wpa.chat.zalo.me";
    let path = "/api/preloadconvers/get-last-msgs";
    run_pc_probes(vec![
        ("tuple-arr".into(), host, path, serde_json::json!({"threadIdLocalMsgId": [["1000000000000000001","9000000000001"]], "imei": imei})),
        ("obj-arr".into(), host, path, serde_json::json!({"threadIdLocalMsgId": [{"idTo":"1000000000000000001","lastMsgId":"9000000000001"}], "imei": imei})),
    ])
    .await;
}

#[tokio::test]
#[ignore]
async fn debug_groups_payloads() {
    let (_, imei, _, _) = store_session();
    let host = "https://tt-group-wpa.chat.zalo.me";
    run_pc_probes(vec![
        (
            "v4-empty".into(),
            host,
            "/api/group/getlg/v4",
            serde_json::json!({}),
        ),
        (
            "v4-imei".into(),
            host,
            "/api/group/getlg/v4",
            serde_json::json!({"imei": imei}),
        ),
        (
            "v3-empty".into(),
            host,
            "/api/group/getlg/v3",
            serde_json::json!({}),
        ),
        (
            "v3-grid".into(),
            host,
            "/api/group/getlg/v3",
            serde_json::json!({"gridVerMap": "{}"}),
        ),
    ])
    .await;
}

#[tokio::test]
#[ignore]
async fn debug_history_raw_status() {
    let (secret, imei, cookies, _) = store_session();
    let payload = serde_json::json!({"threadid": "1000000000000000001", "count": 20, "globalMsgId": 0, "imei": imei});
    let body =
        crypto::encode_aes_secret(&secret, serde_json::to_string(&payload).unwrap().as_bytes())
            .unwrap();
    let client = reqwest::Client::builder()
        .http1_only()
        .user_agent(PC_USER_AGENT)
        .build()
        .unwrap();
    for (host, path) in [
        ("https://tt-chat4-wpa.chat.zalo.me", "/api/chat/history"),
        ("https://tt-chat4-wpa.chat.zalo.me", "/api/message/history"),
        ("https://tt-convers-wpa.chat.zalo.me", "/api/conv/history"),
        ("https://tt-chat4-wpa.chat.zalo.me", "/api/chat/getmsg"),
        ("https://tt-chat4-wpa.chat.zalo.me", "/api/message/getmsg"),
        ("https://tt-chat2-wpa.chat.zalo.me", "/api/message/history"),
    ] {
        let mut url = url::Url::parse(&format!("{host}{path}")).unwrap();
        url.query_pairs_mut()
            .append_pair("zpw_ver", "690")
            .append_pair("zpw_type", "23")
            .append_pair("params", &body);
        let r = client
            .get(url)
            .header("cookie", &cookies)
            .header("origin", "https://chat.zalo.me")
            .header("referer", "https://chat.zalo.me/")
            .send()
            .await
            .unwrap();
        let st = r.status();
        let txt = r.text().await.unwrap_or_default();
        println!(
            "{path} -> {st} {}B {}",
            txt.len(),
            txt.chars().take(90).collect::<String>()
        );
    }
}

#[tokio::test]
#[ignore]
async fn debug_ws_frames() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let (_secret, _imei, cookies, _) = store_session();
    let v = load_session_json();
    let ws_list = v.get("zpw_ws").and_then(|x| x.as_array()).unwrap();
    let url = format!("{}/?zpw_ver=690&zpw_type=23", ws_list[0].as_str().unwrap());
    println!("WS_URL={url}");
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert("cookie", cookies.parse().unwrap());
    req.headers_mut()
        .insert("origin", "https://chat.zalo.me".parse().unwrap());
    req.headers_mut()
        .insert("user-agent", PC_USER_AGENT.parse().unwrap());
    let Ok((mut stream, resp)) = tokio_tungstenite::connect_async(req).await else {
        println!("WS_CONNECT_ERR");
        return;
    };
    println!("WS_CONNECTED status={}", resp.status());
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(45);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, stream.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => {
                println!("WS_TEXT len={} {}", t.len(), &t[..t.len().min(300)]);
            }
            Ok(Some(Ok(Message::Binary(b)))) => match ws::WsCodec::new().decode(&b) {
                Ok(v) => println!("WS_MSG {}", sample_preview(&v, 600)),
                Err(e) => println!("WS_UNDECODED len={} {e}", b.len()),
            },
            Ok(Some(Ok(Message::Ping(p)))) => {
                println!("WS_PING {}B", p.len());
                let _ = stream.send(Message::Pong(p)).await;
            }
            Ok(Some(Ok(Message::Pong(_)))) => println!("WS_PONG"),
            Ok(Some(Ok(Message::Close(c)))) => {
                println!("WS_CLOSE {c:?}");
                break;
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => {
                println!("WS_ERR {e}");
                break;
            }
            Ok(None) => {
                println!("WS_EOF");
                break;
            }
            Err(_) => {
                println!("WS_TIMEOUT");
                break;
            }
        }
    }
}
