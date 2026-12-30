//! Mobile sync-intent detection helpers for QR login confirmation payloads.

/// Parsed sync-intent result from mobile upon QR login confirmation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MobileSyncIntent {
    /// `Some(true)` = mobile enabled immediate sync; `Some(false)` = mobile disabled sync;
    /// `None` = server omitted plaintext flag in payload (e.g. encrypted inside `zpw_kt`).
    pub enabled: Option<bool>,
    /// Temporary `tempKey` / `sync_key` if included in the confirmation payload.
    pub temp_key: Option<String>,
    /// Matched field name (secret-free, for diagnostic logging).
    pub source_key: Option<String>,
}

pub(super) fn parse_sync_bool(v: &serde_json::Value) -> Option<bool> {
    match v {
        serde_json::Value::Bool(b) => Some(*b),
        serde_json::Value::Number(n) => n.as_i64().map(|x| x != 0),
        serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => Some(true),
            "0" | "false" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn scan_sync_value(
    v: &serde_json::Value,
    depth: u8,
    out: &mut MobileSyncIntent,
    dkey_fallback: &mut Option<String>,
) {
    if depth > 3 {
        return;
    }
    let Some(obj) = v.as_object() else {
        return;
    };
    const SYNC_KEYS: &[&str] = &[
        "needSyncMsg",
        "need_sync_msg",
        "is_sync",
        "isSync",
        "is_sync_msg",
        "isSyncMsg",
        "sync_msg",
        "syncMsg",
        "allow_sync",
        "allowSync",
        "auto_sync",
        "autoSync",
        "sync_history",
        "syncHistory",
        "sync_recent",
        "syncRecent",
        "need_sync",
        "needSync",
        "enable_sync",
        "enableSync",
        "sync_data",
        "syncData",
        "sync",
    ];
    if out.enabled.is_none() {
        for k in SYNC_KEYS {
            if let Some(val) = obj.get(*k)
                && let Some(b) = parse_sync_bool(val)
            {
                out.enabled = Some(b);
                out.source_key = Some((*k).to_string());
                break;
            }
        }
    }
    if out.temp_key.is_none() {
        for k in ["tempKey", "temp_key", "sync_temp_key", "syncTempKey"] {
            if let Some(s) = obj.get(k).and_then(|x| x.as_str()).map(str::trim)
                && !s.is_empty()
            {
                out.temp_key = Some(s.to_string());
                break;
            }
        }
    }
    if dkey_fallback.is_none()
        && let Some(s) = obj.get("dkey").and_then(|x| x.as_str()).map(str::trim)
        && !s.is_empty()
    {
        *dkey_fallback = Some(s.to_string());
    }
    for (k, val) in obj {
        if val.is_object()
            && !matches!(
                k.as_str(),
                "zpw_service_map_v3" | "service_map" | "extra_ver"
            )
        {
            scan_sync_value(val, depth + 1, out, dkey_fallback);
        }
    }
}

/// Detects the "Sync recent messages" option from the QR confirmation payload (`chk_wait_cfirm`)
/// and `getLoginInfo` response (without logging or leaking secret keys).
pub fn detect_mobile_sync_intent(
    confirm_data: &serde_json::Value,
    login_info: &serde_json::Value,
) -> MobileSyncIntent {
    let mut out = MobileSyncIntent::default();
    let mut dkey_fallback = None;
    scan_sync_value(confirm_data, 0, &mut out, &mut dkey_fallback);
    scan_sync_value(login_info, 0, &mut out, &mut dkey_fallback);
    if out.temp_key.is_none() {
        out.temp_key = dkey_fallback;
    }
    out
}
