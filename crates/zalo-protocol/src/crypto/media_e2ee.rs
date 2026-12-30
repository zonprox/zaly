//! E2EE media attachment decryption (AES-GCM and AES-CBC) for encrypted voice/media payloads.

use aes::cipher::{BlockModeDecrypt, KeyIvInit};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes128Gcm, Aes256Gcm, Nonce};
use base64::Engine as _;
use serde_json::Value;

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;

/// Parsed per-attachment E2EE decryption metadata extracted from message JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaE2eeParams {
    pub key: Vec<u8>,
    pub iv: Option<Vec<u8>>,
    pub aad: Vec<u8>,
}

fn decode_key_or_bytes(raw: &str) -> Option<Vec<u8>> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.len().is_multiple_of(2)
        && s.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(s.len(), 24 | 32 | 64)
        && let Ok(bytes) = hex::decode(s)
    {
        return Some(bytes);
    }
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(s))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(s))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s))
        .ok()
}

fn find_string_field<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = obj.get(*k).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn parse_nested_json_obj(val: Option<&Value>) -> Option<Value> {
    let v = val?;
    if v.is_object() {
        return Some(v.clone());
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if trimmed.starts_with('{')
            && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
            && parsed.is_object()
        {
            return Some(parsed);
        }
    }
    None
}

fn extract_from_object(obj: &Value) -> Option<MediaE2eeParams> {
    let key_str = find_string_field(
        obj,
        &[
            "e2eeKey",
            "e2ee_key",
            "fileKey",
            "file_key",
            "encKey",
            "enc_key",
            "aesKey",
            "aes_key",
            "mediaKey",
            "media_key",
            "voiceKey",
            "voice_key",
            "key",
        ],
    )?;
    let key = decode_key_or_bytes(key_str)?;
    if !matches!(key.len(), 16 | 32) {
        return None;
    }

    let iv = match find_string_field(
        obj,
        &["e2eeIv", "e2ee_iv", "iv", "nonce", "encIv", "enc_iv"],
    ) {
        Some(raw_iv) => {
            let decoded = decode_key_or_bytes(raw_iv)?;
            if !matches!(decoded.len(), 12 | 16) {
                return None;
            }
            Some(decoded)
        }
        None => None,
    };

    let aad = find_string_field(obj, &["aad", "e2eeAad", "e2ee_aad"])
        .map(|s| decode_key_or_bytes(s).unwrap_or_else(|| s.as_bytes().to_vec()))
        .unwrap_or_default();

    Some(MediaE2eeParams { key, iv, aad })
}

/// Inspect a raw Zalo message JSON payload for E2EE media encryption metadata
/// (`params`, `content`, `e2ee`, or top-level object).
pub fn parse_media_e2ee_params(raw_msg: &str) -> Option<MediaE2eeParams> {
    let trimmed = raw_msg.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let root: Value = serde_json::from_str(trimmed).ok()?;

    let mut candidates = Vec::with_capacity(5);
    if let Some(params) = parse_nested_json_obj(root.get("params")) {
        if let Some(e2ee) = parse_nested_json_obj(params.get("e2ee")) {
            candidates.push(e2ee);
        }
        candidates.push(params);
    }
    if let Some(content) = parse_nested_json_obj(root.get("content")) {
        if let Some(params) = parse_nested_json_obj(content.get("params")) {
            candidates.push(params);
        }
        if let Some(e2ee) = parse_nested_json_obj(content.get("e2ee")) {
            candidates.push(e2ee);
        }
        candidates.push(content);
    }
    if let Some(e2ee) = parse_nested_json_obj(root.get("e2ee")) {
        candidates.push(e2ee);
    }
    candidates.push(root);

    for cand in &candidates {
        if let Some(p) = extract_from_object(cand) {
            return Some(p);
        }
    }
    None
}

/// Decrypt an E2EE media payload using AES-256-GCM, AES-128-GCM, or legacy AES-CBC (PKCS#7).
///
/// For AES-GCM: if `params.iv` is omitted, the first 12 bytes of `ciphertext` are treated as the nonce.
/// Legacy Zalo voice/media payloads with a 16-byte IV use unauthenticated AES-CBC and MUST NOT carry AAD.
pub fn decrypt_media_e2ee(ciphertext: &[u8], params: &MediaE2eeParams) -> Result<Vec<u8>, String> {
    if ciphertext.is_empty() {
        return Err("encrypted media payload is empty".into());
    }
    if !matches!(params.key.len(), 16 | 32) {
        return Err(format!(
            "unsupported E2EE key length: {} bytes",
            params.key.len()
        ));
    }

    match params.iv.as_deref() {
        Some(iv) if iv.len() == 16 => {
            if !params.aad.is_empty() {
                return Err(
                    "AES-CBC does not authenticate AAD; refusing CBC decryption with non-empty AAD"
                        .into(),
                );
            }
            decrypt_cbc(ciphertext, &params.key, iv)
        }
        Some(iv) if iv.len() == 12 => decrypt_gcm(ciphertext, &params.key, iv, &params.aad),
        None => {
            if ciphertext.len() <= 28 {
                return Err("encrypted AES-GCM payload is too short for nonce + tag".into());
            }
            let (nonce, body) = ciphertext.split_at(12);
            decrypt_gcm(body, &params.key, nonce, &params.aad)
        }
        Some(iv) => Err(format!("unsupported E2EE IV length: {} bytes", iv.len())),
    }
}

fn decrypt_gcm(
    ciphertext: &[u8],
    key: &[u8],
    nonce_bytes: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, String> {
    let nonce_arr: [u8; 12] = nonce_bytes
        .try_into()
        .map_err(|_| "AES-GCM nonce must be 12 bytes".to_string())?;
    let nonce = Nonce::from(nonce_arr);
    let payload = Payload {
        msg: ciphertext,
        aad,
    };
    match key.len() {
        32 => {
            let cipher = Aes256Gcm::new_from_slice(key)
                .map_err(|_| "invalid AES-256-GCM key".to_string())?;
            cipher
                .decrypt(&nonce, payload)
                .map_err(|_| "AES-256-GCM voice decryption failed".to_string())
        }
        16 => {
            let cipher = Aes128Gcm::new_from_slice(key)
                .map_err(|_| "invalid AES-128-GCM key".to_string())?;
            cipher
                .decrypt(&nonce, payload)
                .map_err(|_| "AES-128-GCM voice decryption failed".to_string())
        }
        n => Err(format!("unsupported AES-GCM key length: {n} bytes")),
    }
}

fn decrypt_cbc(ciphertext: &[u8], key: &[u8], iv: &[u8]) -> Result<Vec<u8>, String> {
    if iv.len() != 16 {
        return Err("invalid AES-CBC IV length".into());
    }
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err("invalid AES-CBC ciphertext length".into());
    }
    let mut buf = ciphertext.to_vec();
    let pt = match key.len() {
        32 => {
            let dec = Aes256CbcDec::new_from_slices(key, iv)
                .map_err(|_| "invalid AES-256-CBC key/IV".to_string())?;
            dec.decrypt_padded::<aes::cipher::block_padding::Pkcs7>(&mut buf)
                .map_err(|_| "AES-256-CBC voice decryption failed".to_string())?
        }
        16 => {
            let dec = Aes128CbcDec::new_from_slices(key, iv)
                .map_err(|_| "invalid AES-128-CBC key/IV".to_string())?;
            dec.decrypt_padded::<aes::cipher::block_padding::Pkcs7>(&mut buf)
                .map_err(|_| "AES-128-CBC voice decryption failed".to_string())?
        }
        n => return Err(format!("unsupported AES-CBC key length: {n} bytes")),
    };
    Ok(pt.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes256_gcm_roundtrip_with_explicit_and_prefixed_nonce() {
        let key = [0x42u8; 32];
        let nonce_bytes = [0x11u8; 12];
        let plaintext = b"OggS\x00\x02sample-voice-payload-1234567890";
        let cipher = Aes256Gcm::new_from_slice(&key).expect("cipher");
        let ct = cipher
            .encrypt(&Nonce::from(nonce_bytes), plaintext.as_slice())
            .expect("encrypt");

        // Explicit IV via JSON params
        let raw_json = serde_json::json!({
            "params": serde_json::json!({
                "fileKey": base64::engine::general_purpose::STANDARD.encode(key),
                "iv": base64::engine::general_purpose::STANDARD.encode(nonce_bytes),
            }).to_string()
        })
        .to_string();
        let params = parse_media_e2ee_params(&raw_json).expect("parsed params");
        let dec = decrypt_media_e2ee(&ct, &params).expect("decrypted");
        assert_eq!(dec, plaintext);

        // Prefixed nonce when IV is absent
        let mut prefixed = nonce_bytes.to_vec();
        prefixed.extend_from_slice(&ct);
        let params_no_iv = MediaE2eeParams {
            key: key.to_vec(),
            iv: None,
            aad: Vec::new(),
        };
        let dec2 = decrypt_media_e2ee(&prefixed, &params_no_iv).expect("decrypted prefixed");
        assert_eq!(dec2, plaintext);

        // Tampered ciphertext must fail loud
        let mut tampered = ct.clone();
        tampered[0] ^= 0xFF;
        assert!(decrypt_media_e2ee(&tampered, &params).is_err());
    }

    #[test]
    fn parse_media_e2ee_returns_none_for_plain_voice_message() {
        let raw = r#"{"href":"https://f.zdn.vn/a.m4a","params":"{\"duration\":4200}"}"#;
        assert!(parse_media_e2ee_params(raw).is_none());
    }

    #[test]
    fn cbc_rejects_non_empty_aad_and_invalid_iv_or_key_lengths() {
        use aes::cipher::BlockModeEncrypt;
        type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

        let key = [0x22u8; 16];
        let iv = [0x33u8; 16];
        let mut buf = [0u8; 32];
        let pt = b"legacy-cbc-voice";
        buf[..pt.len()].copy_from_slice(pt);
        let ct = Aes128CbcEnc::new_from_slices(&key, &iv)
            .unwrap()
            .encrypt_padded::<aes::cipher::block_padding::Pkcs7>(&mut buf, pt.len())
            .unwrap()
            .to_vec();

        // Legacy CBC without AAD succeeds.
        let ok_params = MediaE2eeParams {
            key: key.to_vec(),
            iv: Some(iv.to_vec()),
            aad: Vec::new(),
        };
        assert_eq!(decrypt_media_e2ee(&ct, &ok_params).unwrap(), pt);

        // CBC with AAD MUST fail closed.
        let aad_params = MediaE2eeParams {
            key: key.to_vec(),
            iv: Some(iv.to_vec()),
            aad: b"auth-data".to_vec(),
        };
        assert!(decrypt_media_e2ee(&ct, &aad_params).is_err());

        // Invalid key length fails closed.
        let bad_key = MediaE2eeParams {
            key: vec![1u8; 8],
            iv: Some(iv.to_vec()),
            aad: Vec::new(),
        };
        assert!(decrypt_media_e2ee(&ct, &bad_key).is_err());

        // Malformed 8-byte IV in JSON must be rejected rather than falling back to prefixed GCM.
        let bad_iv_json = serde_json::json!({
            "fileKey": base64::engine::general_purpose::STANDARD.encode(key),
            "iv": base64::engine::general_purpose::STANDARD.encode([1u8; 8]),
        })
        .to_string();
        assert!(parse_media_e2ee_params(&bad_iv_json).is_none());
    }
}
