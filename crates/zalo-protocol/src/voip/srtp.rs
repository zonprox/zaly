//! SRTP voice/video packet encryption and authentication for ZRTC.
//!
//! - Master key + salt: 30 ASCII bytes (16 + 14), from the first 30 chars of `session`/`sessId`.
//! - Cipher: AES-CM (AES-128-CTR).
//! - KDF: RFC 3711, IV = `master_salt || 00 00`, XOR label into byte 7.
//! - Auth: `HMAC-SHA1(auth_key, packet-without-tag || roc_be4)[:10]`.

use aes::Aes128;
use ctr::cipher::{KeyIvInit, StreamCipher};
use ring::hmac;

use crate::error::{Result, ZaloApiError};

type Aes128Ctr = ctr::Ctr128BE<Aes128>;

pub const SESSION_KEY_LEN: usize = 30;
pub const TAG_LEN: usize = 10;
pub const TAG_LEN_32: usize = 4;

const LABEL_ENC: u8 = 0x00;
const LABEL_AUTH: u8 = 0x01;
const LABEL_SALT: u8 = 0x02;

#[derive(Clone)]
pub struct SrtpKey {
    master_key: [u8; 16],
    master_salt: [u8; 14],
    enc_key: [u8; 16],
    auth_key: [u8; 20],
    salt: [u8; 14],
}

impl SrtpKey {
    /// `key` must be exactly 30 ASCII bytes (16 master key + 14 salt).
    pub fn new(key: &[u8]) -> Result<Self> {
        if key.len() != SESSION_KEY_LEN {
            return Err(ZaloApiError::Crypto(format!(
                "srtp key must be 30 bytes, got {}",
                key.len()
            )));
        }
        let mut master_key = [0u8; 16];
        let mut master_salt = [0u8; 14];
        master_key.copy_from_slice(&key[..16]);
        master_salt.copy_from_slice(&key[16..30]);

        let mut out = Self {
            master_key,
            master_salt,
            enc_key: [0; 16],
            auth_key: [0; 20],
            salt: [0; 14],
        };
        out.enc_key = out.kdf::<16>(LABEL_ENC);
        out.auth_key = out.kdf::<20>(LABEL_AUTH);
        out.salt = out.kdf::<14>(LABEL_SALT);
        Ok(out)
    }

    /// Take the first 30 chars of `session`/`sessId` as the key.
    pub fn from_session_blob(session: &str) -> Result<Self> {
        let bytes = session.as_bytes();
        if bytes.len() < SESSION_KEY_LEN {
            return Err(ZaloApiError::Crypto("session blob too short".into()));
        }
        Self::new(&bytes[..SESSION_KEY_LEN])
    }

    /// Try base64-decoding `session` (or its first 40-char prefix) to obtain 30 bytes of master key + salt.
    pub fn from_base64_blob(session: &str) -> Result<Self> {
        use base64::Engine as _;
        use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
        let t = session.trim();
        for slice in [t.get(..40).unwrap_or(t), t] {
            for decoded in [
                STANDARD.decode(slice),
                URL_SAFE.decode(slice),
                URL_SAFE_NO_PAD.decode(slice),
            ]
            .into_iter()
            .flatten()
            {
                if decoded.len() >= SESSION_KEY_LEN {
                    return Self::new(&decoded[..SESSION_KEY_LEN]);
                }
            }
        }
        Err(ZaloApiError::Crypto(
            "session base64 shorter than 30 bytes".into(),
        ))
    }

    fn kdf<const N: usize>(&self, label: u8) -> [u8; N] {
        let mut iv = [0u8; 16];
        iv[..14].copy_from_slice(&self.master_salt);
        // label << 48 in a 112-bit integer = byte 7 of the 14-byte salt.
        iv[7] ^= label;
        let mut out = [0u8; N];
        let mut c = Aes128Ctr::new(&self.master_key.into(), &iv.into());
        c.apply_keystream(&mut out);
        out
    }

    /// RTP header length (12 + CSRC + extension), `None` if packet is invalid.
    pub fn rtp_header_len(pkt: &[u8]) -> Option<usize> {
        if pkt.len() < 12 || (pkt[0] >> 6) != 2 {
            return None;
        }
        let mut hl = 12 + 4 * (pkt[0] & 0x0f) as usize;
        if (pkt[0] & 0x10) != 0 {
            if pkt.len() < hl + 4 {
                return None;
            }
            let words = u16::from_be_bytes([pkt[hl + 2], pkt[hl + 3]]) as usize;
            hl += 4 + 4 * words;
        }
        if pkt.len() < hl {
            return None;
        }
        Some(hl)
    }

    fn packet_iv(&self, ssrc: u32, roc: u32, seq: u16) -> [u8; 16] {
        let mut salt16 = [0u8; 16];
        salt16[2..].copy_from_slice(&self.salt);
        let salt = u128::from_be_bytes(salt16);
        let index = ((roc as u128) << 16) | seq as u128;
        let iv = (salt << 16) ^ ((ssrc as u128) << 64) ^ (index << 16);
        iv.to_be_bytes()
    }

    fn tag(&self, packet_without_tag: &[u8], roc: u32) -> [u8; TAG_LEN] {
        let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &self.auth_key);
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(packet_without_tag);
        // RFC 3711 §4.2: append 4-byte big-endian ROC before computing HMAC-SHA1.
        ctx.update(&roc.to_be_bytes());
        let out = ctx.sign();
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&out.as_ref()[..TAG_LEN]);
        tag
    }

    /// Encrypt RTP packet -> SRTP packet (appends 10-byte tag).
    pub fn protect(&self, rtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let hl = Self::rtp_header_len(rtp)
            .ok_or_else(|| ZaloApiError::Crypto("invalid rtp header".into()))?;
        if rtp.len() < hl {
            return Err(ZaloApiError::Crypto("rtp packet too short".into()));
        }
        let seq = u16::from_be_bytes([rtp[2], rtp[3]]);
        let ssrc = u32::from_be_bytes([rtp[8], rtp[9], rtp[10], rtp[11]]);
        let iv = self.packet_iv(ssrc, roc, seq);

        let mut out = rtp.to_vec();
        {
            let payload = &mut out[hl..];
            let mut c = Aes128Ctr::new(&self.enc_key.into(), &iv.into());
            c.apply_keystream(payload);
        }
        let tag = self.tag(&out, roc);
        out.extend_from_slice(&tag);
        Ok(out)
    }

    /// Like `protect` but WITHOUT appending an HMAC tag — `aes_cm_128_null_auth` policy
    /// (used by ZRTC for group calls).
    ///
    /// WIRE-PROTOCOL CONSTRAINT (`F-ac52200490`): Required for Zavi SFU compatibility.
    /// Provides confidentiality only (no per-packet authentication/integrity); callers must
    /// pair this with relay source-address validation and roster SSRC filtering.
    pub fn protect_unauth(&self, rtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let hl = Self::rtp_header_len(rtp)
            .ok_or_else(|| ZaloApiError::Crypto("invalid rtp header".into()))?;
        if rtp.len() < hl {
            return Err(ZaloApiError::Crypto("rtp packet too short".into()));
        }
        let seq = u16::from_be_bytes([rtp[2], rtp[3]]);
        let ssrc = u32::from_be_bytes([rtp[8], rtp[9], rtp[10], rtp[11]]);
        let iv = self.packet_iv(ssrc, roc, seq);
        let mut out = rtp.to_vec();
        {
            let payload = &mut out[hl..];
            let mut c = Aes128Ctr::new(&self.enc_key.into(), &iv.into());
            c.apply_keystream(payload);
        }
        Ok(out)
    }

    /// Like `unprotect` but without an HMAC tag (null auth).
    ///
    /// WIRE-PROTOCOL CONSTRAINT (`F-ac52200490`): Required for Zavi SFU compatibility.
    /// Provides no message authentication; callers must enforce strict relay source checks.
    pub fn unprotect_unauth(&self, srtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let hl = Self::rtp_header_len(srtp)
            .ok_or_else(|| ZaloApiError::Crypto("invalid srtp header".into()))?;
        if srtp.len() < hl {
            return Err(ZaloApiError::Crypto("srtp packet too short".into()));
        }
        let seq = u16::from_be_bytes([srtp[2], srtp[3]]);
        let ssrc = u32::from_be_bytes([srtp[8], srtp[9], srtp[10], srtp[11]]);
        let iv = self.packet_iv(ssrc, roc, seq);
        let mut out = srtp.to_vec();
        {
            let payload = &mut out[hl..];
            let mut c = Aes128Ctr::new(&self.enc_key.into(), &iv.into());
            c.apply_keystream(payload);
        }
        Ok(out)
    }

    fn constant_time_tag_eq(&self, expected: &[u8], actual: &[u8]) -> bool {
        if expected.len() != actual.len() {
            return false;
        }
        // Compare truncated SRTP tags via `ring::hmac::verify` (`CRYPTO_memcmp`), avoiding
        // `ring::deprecated_constant_time::verify_slices_are_equal` and branch short-circuiting.
        let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &self.auth_key);
        let actual_mac = hmac::sign(&key, actual);
        hmac::verify(&key, expected, actual_mac.as_ref()).is_ok()
    }

    /// Decrypt SRTP packet -> RTP packet. Returns error on tag mismatch.
    pub fn unprotect(&self, srtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let hl = Self::rtp_header_len(srtp)
            .ok_or_else(|| ZaloApiError::Crypto("invalid srtp header".into()))?;
        if srtp.len() < hl + TAG_LEN {
            return Err(ZaloApiError::Crypto("srtp packet too short".into()));
        }
        let body_len = srtp.len() - TAG_LEN;
        let expected = self.tag(&srtp[..body_len], roc);
        if !self.constant_time_tag_eq(&expected, &srtp[body_len..]) {
            return Err(ZaloApiError::Crypto("invalid srtp tag".into()));
        }
        let seq = u16::from_be_bytes([srtp[2], srtp[3]]);
        let ssrc = u32::from_be_bytes([srtp[8], srtp[9], srtp[10], srtp[11]]);
        let iv = self.packet_iv(ssrc, roc, seq);

        let mut out = srtp[..body_len].to_vec();
        {
            let payload = &mut out[hl..];
            let mut c = Aes128Ctr::new(&self.enc_key.into(), &iv.into());
            c.apply_keystream(payload);
        }
        Ok(out)
    }

    /// Encrypt RTP packet -> SRTP packet with HMAC-SHA1-32 (4-byte) tag.
    pub fn protect_tag4(&self, rtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let hl = Self::rtp_header_len(rtp)
            .ok_or_else(|| ZaloApiError::Crypto("invalid rtp header".into()))?;
        if rtp.len() < hl {
            return Err(ZaloApiError::Crypto("rtp packet too short".into()));
        }
        let seq = u16::from_be_bytes([rtp[2], rtp[3]]);
        let ssrc = u32::from_be_bytes([rtp[8], rtp[9], rtp[10], rtp[11]]);
        let iv = self.packet_iv(ssrc, roc, seq);

        let mut out = rtp.to_vec();
        {
            let payload = &mut out[hl..];
            let mut c = Aes128Ctr::new(&self.enc_key.into(), &iv.into());
            c.apply_keystream(payload);
        }
        let tag = self.tag(&out, roc);
        out.extend_from_slice(&tag[..TAG_LEN_32]);
        Ok(out)
    }

    /// Decrypt SRTP packet with HMAC-SHA1-32 (4-byte) tag.
    pub fn unprotect_tag4(&self, srtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let hl = Self::rtp_header_len(srtp)
            .ok_or_else(|| ZaloApiError::Crypto("invalid srtp header".into()))?;
        if srtp.len() < hl + TAG_LEN_32 {
            return Err(ZaloApiError::Crypto("srtp packet too short".into()));
        }
        let body_len = srtp.len() - TAG_LEN_32;
        let expected = self.tag(&srtp[..body_len], roc);
        if !self.constant_time_tag_eq(&expected[..TAG_LEN_32], &srtp[body_len..]) {
            return Err(ZaloApiError::Crypto("invalid srtp tag32".into()));
        }
        let seq = u16::from_be_bytes([srtp[2], srtp[3]]);
        let ssrc = u32::from_be_bytes([srtp[8], srtp[9], srtp[10], srtp[11]]);
        let iv = self.packet_iv(ssrc, roc, seq);

        let mut out = srtp[..body_len].to_vec();
        {
            let payload = &mut out[hl..];
            let mut c = Aes128Ctr::new(&self.enc_key.into(), &iv.into());
            c.apply_keystream(payload);
        }
        Ok(out)
    }

    /// Group Zavi IV when `srtpNoSeq = 1`: omit `seq` from index (`index = roc << 16`).
    ///
    /// WIRE-PROTOCOL CONSTRAINT (`F-6805dc45c4`): Required by official Zavi SFU group video/audio
    /// (`srtpNoSeq` / `audSrtpNoSeq = 1`). Because `seq` is omitted from the AES-128-CTR IV and
    /// no HMAC tag is attached, all packets within one `(ssrc, roc)` epoch share the same
    /// keystream and lack per-packet authentication. Callers MUST enforce relay source validation,
    /// per-SSRC ROC isolation, and roster SSRC filtering.
    fn packet_iv_noseq(&self, ssrc: u32, roc: u32) -> [u8; 16] {
        let mut salt16 = [0u8; 16];
        salt16[2..].copy_from_slice(&self.salt);
        let salt = u128::from_be_bytes(salt16);
        let index = (roc as u128) << 16;
        let iv = (salt << 16) ^ ((ssrc as u128) << 64) ^ (index << 16);
        iv.to_be_bytes()
    }

    /// Like `unprotect` but in group Zavi `srtpNoSeq` mode: IV omits `seq` and no HMAC tag.
    ///
    /// WIRE-PROTOCOL CONSTRAINT (`F-6805dc45c4`, `F-ac52200490`): Required for Zavi SFU group
    /// media interop; unauthenticated and shares keystream per `(ssrc, roc)` epoch.
    pub fn unprotect_noseq(&self, srtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let hl = Self::rtp_header_len(srtp)
            .ok_or_else(|| ZaloApiError::Crypto("invalid srtp header".into()))?;
        if srtp.len() < hl {
            return Err(ZaloApiError::Crypto("srtp packet too short".into()));
        }
        let ssrc = u32::from_be_bytes([srtp[8], srtp[9], srtp[10], srtp[11]]);
        let iv = self.packet_iv_noseq(ssrc, roc);

        let mut out = srtp.to_vec();
        {
            let payload = &mut out[hl..];
            let mut c = Aes128Ctr::new(&self.enc_key.into(), &iv.into());
            c.apply_keystream(payload);
        }
        Ok(out)
    }

    /// Like `protect` but in group Zavi `srtpNoSeq` mode: IV omits `seq`, no tag.
    pub fn protect_noseq(&self, rtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let hl = Self::rtp_header_len(rtp)
            .ok_or_else(|| ZaloApiError::Crypto("invalid rtp header".into()))?;
        if rtp.len() < hl {
            return Err(ZaloApiError::Crypto("rtp packet too short".into()));
        }
        let ssrc = u32::from_be_bytes([rtp[8], rtp[9], rtp[10], rtp[11]]);
        let iv = self.packet_iv_noseq(ssrc, roc);

        let mut out = rtp.to_vec();
        {
            let payload = &mut out[hl..];
            let mut c = Aes128Ctr::new(&self.enc_key.into(), &iv.into());
            c.apply_keystream(payload);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"0123456789abcdefghijklmnopqrst";
    const RTP_HEX: &str =
        "907000010000000011223344bede00015100010068656c6c6f2d6f7075732d7061796c6f6164";
    const PROTECTED_HEX: &str = "907000010000000011223344bede0001510001003ccabb7dfd448f10d504202fac33c6375092953ecefc13ccac39ec13";

    #[test]
    fn kdf_matches_vector() {
        let k = SrtpKey::new(KEY).unwrap();
        assert_eq!(hex::encode(k.enc_key), "c783957b095650efb316d543a3576cfa");
        assert_eq!(
            hex::encode(k.auth_key),
            "a4250f3c85fe6eec6ccb572dc456b50d250d594c"
        );
        assert_eq!(hex::encode(k.salt), "b09e1335bbda82a3696548531def");
    }

    #[test]
    fn protect_matches_vector() {
        let k = SrtpKey::new(KEY).unwrap();
        let rtp = hex::decode(RTP_HEX).unwrap();
        let out = k.protect(&rtp, 0).unwrap();
        assert_eq!(hex::encode(&out), PROTECTED_HEX);
    }

    #[test]
    fn noseq_roundtrip() {
        let k = SrtpKey::new(KEY).unwrap();
        let rtp = hex::decode(RTP_HEX).unwrap();
        let out = k.protect_noseq(&rtp, 0).unwrap();
        let back = k.unprotect_noseq(&out, 0).unwrap();
        assert_eq!(back, rtp);
        assert_eq!(out.len(), rtp.len());
    }

    #[test]
    fn noseq_iv_ignores_seq() {
        let k = SrtpKey::new(KEY).unwrap();
        let mut a = hex::decode(RTP_HEX).unwrap();
        let mut b = a.clone();
        a[2..4].copy_from_slice(&10u16.to_be_bytes());
        b[2..4].copy_from_slice(&11u16.to_be_bytes());
        let ca = hex::encode(&k.protect_noseq(&a, 0).unwrap()[12..17]);
        let cb = hex::encode(&k.protect_noseq(&b, 0).unwrap()[12..17]);
        assert_eq!(ca, cb);
    }

    #[test]
    fn roundtrip_and_tamper() {
        let k = SrtpKey::new(KEY).unwrap();
        let rtp = hex::decode(RTP_HEX).unwrap();
        let srtp = k.protect(&rtp, 0).unwrap();
        assert_eq!(k.unprotect(&srtp, 0).unwrap(), rtp);

        let mut bad = srtp.clone();
        let n = bad.len();
        bad[n - 1] ^= 1;
        assert!(k.unprotect(&bad, 0).is_err());
    }

    #[test]
    fn session_blob_prefix_is_key() {
        let blob = "0123456789abcdefghijklmnopqrst".to_string() + "extra-data";
        let k = SrtpKey::from_session_blob(&blob).unwrap();
        assert_eq!(k.master_key, *b"0123456789abcdef");
        assert_eq!(k.master_salt, *b"ghijklmnopqrst");
    }

    #[test]
    fn hmac32_roundtrip_and_tamper() {
        let k = SrtpKey::new(KEY).unwrap();
        let rtp = hex::decode(RTP_HEX).unwrap();
        let srtp = k.protect_tag4(&rtp, 0).unwrap();
        assert_eq!(srtp.len(), rtp.len() + TAG_LEN_32);
        assert_eq!(k.unprotect_tag4(&srtp, 0).unwrap(), rtp);
        let mut bad = srtp.clone();
        *bad.last_mut().unwrap() ^= 0xff;
        assert!(k.unprotect_tag4(&bad, 0).is_err());
    }
}
