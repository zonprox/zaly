//! Binary WebSocket frame decoder and per-connection AES-GCM session key manager.

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::Value;
use std::io::Read;

use crate::crypto::decode_event_plain;
use crate::error::{Result, ZaloApiError};

#[derive(Debug, Clone)]
pub struct WsEvent {
    pub encrypt: i32,
    pub data: String,
}

pub fn decode_ws_event(ev: &WsEvent) -> Result<Value> {
    decode_event_plain(ev.encrypt, &ev.data)
}

/// Stateful codec (per-connection key).
#[derive(Default)]
pub struct WsCodec {
    key: Option<Vec<u8>>,
}

impl WsCodec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn decode(&mut self, raw: &[u8]) -> Result<Value> {
        if raw.len() < 5 {
            return Err(ZaloApiError::Message("ws frame too short".into()));
        }
        let hdr_cmd = u16::from_le_bytes([raw[1], raw[2]]);
        let hdr_sub = raw[3];
        let env: Value = serde_json::from_slice(&raw[4..])?;
        if let Some(k) = env
            .get("key")
            .and_then(|k| k.as_str())
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            self.key = Some(
                B64.decode(k)
                    .map_err(|e| ZaloApiError::Crypto(format!("ws key: {e}")))?,
            );
        }
        let encrypt = env.get("encrypt").and_then(|e| e.as_i64()).unwrap_or(0);
        let mut out = match env.get("data") {
            Some(Value::String(data)) => self.decode_event(encrypt, data)?,
            Some(Value::Object(_)) | Some(Value::Array(_)) if encrypt == 0 => env,
            _ if encrypt == 0 => serde_json::json!({}),
            _ => self.decode_event(encrypt, "")?,
        };
        if let Value::Object(ref mut map) = out {
            if hdr_cmd != 0 && !map.contains_key("cmd") {
                map.insert("cmd".to_string(), Value::from(hdr_cmd));
            }
            if !map.contains_key("subCmd") {
                map.insert("subCmd".to_string(), Value::from(hdr_sub));
            }
        }
        Ok(out)
    }

    fn decode_event(&self, encrypt: i64, data: &str) -> Result<Value> {
        match encrypt {
            0 => {
                if data.trim().is_empty() {
                    Ok(serde_json::json!({}))
                } else {
                    Ok(serde_json::from_str(data)?)
                }
            }
            1 => {
                let raw = decode_b64(data)?;
                let out = inflate(&raw)
                    .ok_or_else(|| ZaloApiError::Crypto("ws inflate(1) failed".into()))?;
                Ok(serde_json::from_slice(&out)?)
            }
            2 | 3 => {
                let key = self
                    .key
                    .as_ref()
                    .ok_or_else(|| ZaloApiError::Crypto("ws encrypt 2/3 missing key".into()))?;
                if key.len() != 16 {
                    return Err(ZaloApiError::Crypto(format!("ws key len {}", key.len())));
                }
                let raw = decode_b64(data)?;
                if raw.len() < 48 {
                    return Err(ZaloApiError::Crypto("ws gcm payload too short".into()));
                }
                let pt = gcm_decrypt16(key, &raw)?;
                if encrypt == 2 {
                    let out = inflate(&pt)
                        .ok_or_else(|| ZaloApiError::Crypto("ws inflate(2) failed".into()))?;
                    Ok(serde_json::from_slice(&out)?)
                } else {
                    Ok(serde_json::from_slice(&pt)?)
                }
            }
            other => Err(ZaloApiError::Crypto(format!("ws encrypt type {other}"))),
        }
    }
}

/// Stateless helper (kept for legacy tests): key must be present in envelope.
pub fn decode_frame(raw: &[u8]) -> Result<Value> {
    WsCodec::new().decode(raw)
}

fn decode_b64(s: &str) -> Result<Vec<u8>> {
    B64.decode(s.trim())
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim()))
        .map_err(|e| ZaloApiError::Crypto(format!("ws base64: {e}")))
}

const MAX_WS_INFLATE_BYTES: u64 = 16 * 1024 * 1024;

fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    let try_dec = |d: Box<dyn Read>| {
        let mut out = Vec::new();
        let mut limited = d.take(MAX_WS_INFLATE_BYTES + 1);
        let n = limited.read_to_end(&mut out).ok()?;
        if n == 0 || (n as u64) > MAX_WS_INFLATE_BYTES {
            None
        } else {
            Some(out)
        }
    };
    try_dec(Box::new(flate2::read::ZlibDecoder::new(bytes)))
        .or_else(|| try_dec(Box::new(flate2::read::DeflateDecoder::new(bytes))))
        .or_else(|| try_dec(Box::new(flate2::read::GzDecoder::new(bytes))))
}

fn gcm_decrypt16(key: &[u8], buf: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::KeyInit;
    use aes_gcm::aead::array::Array;
    use aes_gcm::aead::{Aead, Payload};
    let iv = Array::try_from(&buf[0..16])
        .map_err(|_| ZaloApiError::Crypto("ws gcm invalid iv".into()))?;
    let key_arr =
        Array::try_from(key).map_err(|_| ZaloApiError::Crypto("ws gcm invalid key".into()))?;
    let aad = &buf[16..32];
    let ct = &buf[32..];
    // Zalo/WebCrypto uses a non-standard 16-byte IV -> AesGcm with 16-byte NonceSize.
    let cipher = <aes_gcm::AesGcm<aes::Aes128, aes_gcm::aead::consts::U16>>::new(&key_arr);
    cipher
        .decrypt(&iv, Payload { msg: ct, aad })
        .map_err(|_| ZaloApiError::Crypto("ws gcm decrypt failed".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes_gcm::KeyInit;
    use aes_gcm::aead::array::Array;
    use aes_gcm::aead::{Aead, Payload};

    #[test]
    fn decode_plain_frame_with_prefix() {
        let body = br#"{"encrypt":0,"data":"{\"a\":1}"}"#;
        let mut raw = vec![1, 2, 0, 1];
        raw.extend_from_slice(body);
        let v = decode_frame(&raw).unwrap();
        assert_eq!(v["a"], 1);
    }

    #[test]
    fn decode_inflate_frame() {
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(br#"{"msg":"hello"}"#).unwrap();
        let payload = B64.encode(enc.finish().unwrap());
        let body = serde_json::json!({"encrypt": 1, "data": payload}).to_string();
        let mut raw = vec![1, 2, 0, 1];
        raw.extend_from_slice(body.as_bytes());
        let v = decode_frame(&raw).unwrap();
        assert_eq!(v["msg"], "hello");
    }

    #[test]
    fn key_state_across_frames() {
        let key = [7u8; 16];
        let iv = [9u8; 16];
        let aad = [3u8; 16];
        let pt = br#"{"n":1}"#;
        let cipher =
            <aes_gcm::AesGcm<aes::Aes128, aes_gcm::aead::consts::U16>>::new(&Array::from(key));
        let ct = cipher
            .encrypt(&Array::from(iv), Payload { msg: pt, aad: &aad })
            .unwrap();
        let mut payload = Vec::new();
        payload.extend_from_slice(&iv);
        payload.extend_from_slice(&aad);
        payload.extend_from_slice(&ct);
        let data = B64.encode(&payload);

        let k = B64.encode(key);
        let first = serde_json::json!({"key": k, "encrypt": 3, "data": data}).to_string();
        let second = serde_json::json!({"encrypt": 3, "data": data}).to_string();
        let mut codec = WsCodec::new();
        let mut raw1 = vec![1, 1, 0, 1];
        raw1.extend_from_slice(first.as_bytes());
        assert_eq!(codec.decode(&raw1).unwrap()["n"], 1);
        let mut raw2 = vec![1, 2, 0, 1];
        raw2.extend_from_slice(second.as_bytes());
        assert_eq!(codec.decode(&raw2).unwrap()["n"], 1);
    }

    #[test]
    fn decode_empty_heartbeat_ack_without_error() {
        let mut raw = vec![1, 2, 0, 1];
        raw.extend_from_slice(br#"{"encrypt":0,"data":""}"#);
        let v = decode_frame(&raw).expect("heartbeat ack with empty data must not break WS loop");
        assert!(v.is_object());
    }

    #[test]
    fn inflate_rejects_oversized_payload_above_16_mib() {
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        let chunk = vec![b'a'; 1024 * 1024];
        for _ in 0..17 {
            enc.write_all(&chunk).unwrap();
        }
        let compressed = enc.finish().unwrap();
        assert!(
            inflate(&compressed).is_none(),
            "ws::inflate must reject payloads exceeding 16 MiB"
        );
    }

    #[test]
    fn decode_injects_binary_header_cmd_and_subcmd_when_absent() {
        // cmd = 511 (0x01FF LE -> 0xFF, 0x01), sub = 2
        let mut raw = vec![1, 0xFF, 0x01, 0x02];
        raw.extend_from_slice(br#"{"encrypt":0,"data":"{\"msgs\":[]}"}"#);
        let v = decode_frame(&raw).expect("decode frame");
        assert_eq!(v["cmd"], 511);
        assert_eq!(v["subCmd"], 2);
    }
}
