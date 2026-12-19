//! Vietnamese bank card HTML (`zinstant.bankcard`) and plain-text syntax parser.

use zalo_domain::i18n::{Lang, t};

/// Parsed Vietnamese bank account details for card rendering and VietQR generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BankCardInfo {
    pub bin: String,
    pub short_name: String,
    pub bank_name: String,
    pub account_no: String,
    pub holder: String,
}

/// Offline URI prefix for locally rendered VietQR PNGs (zero external API requests).
pub const VIETQR_URI_SCHEME: &str = "vietqr://";

/// Compute CRC-16/CCITT-FALSE (poly `0x1021`, init `0xFFFF`, no reflection/xorout)
/// as specified by EMVCo QR Code Specification.
pub fn crc16_ccitt_false(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in bytes {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn emv_tlv(tag: &str, value: &str) -> String {
    format!("{tag}{:02}{value}", value.len())
}

fn clean_vietqr_bin(bin: &str) -> String {
    bin.chars().filter(|c| c.is_ascii_digit()).collect()
}

fn clean_vietqr_account(account_no: &str) -> String {
    account_no
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect()
}

/// Build an EMVCo / NAPAS IBFT 247 static VietQR payload string with a verified CRC-16.
pub fn build_vietqr_emv_payload(bin: &str, account_no: &str) -> Option<String> {
    let clean_bin = clean_vietqr_bin(bin);
    let clean_acct = clean_vietqr_account(account_no);
    if !(6..=8).contains(&clean_bin.len()) || clean_acct.is_empty() || clean_acct.len() > 38 {
        return None;
    }
    let beneficiary = format!(
        "{}{}",
        emv_tlv("00", &clean_bin),
        emv_tlv("01", &clean_acct)
    );
    let consumer_account = format!(
        "{}{}{}",
        emv_tlv("00", "A000000727"),
        emv_tlv("01", &beneficiary),
        emv_tlv("02", "QRIBFTTA"),
    );
    let body = format!(
        "{}{}{}{}{}6304",
        emv_tlv("00", "01"),
        emv_tlv("01", "11"),
        emv_tlv("38", &consumer_account),
        emv_tlv("53", "704"),
        emv_tlv("58", "VN"),
    );
    let crc = crc16_ccitt_false(body.as_bytes());
    Some(format!("{body}{crc:04X}"))
}

/// Parse an internal `vietqr://<bin>/<account>` URI into validated `(bin, account_no)`.
pub fn parse_vietqr_uri(uri: &str) -> Option<(String, String)> {
    let rest = uri.trim().strip_prefix(VIETQR_URI_SCHEME)?;
    let path_only = rest.split(['?', '#']).next().unwrap_or(rest);
    let (raw_bin, raw_acct) = path_only.split_once('/')?;
    let bin = clean_vietqr_bin(raw_bin);
    let acct = clean_vietqr_account(raw_acct);
    if !(6..=8).contains(&bin.len()) || acct.is_empty() || acct.len() > 38 {
        return None;
    }
    Some((bin, acct))
}

/// Resolve an internal `vietqr://<bin>/<account>` URI directly to an EMVCo VietQR payload.
pub fn vietqr_payload_from_uri(uri: &str) -> Option<String> {
    let (bin, acct) = parse_vietqr_uri(uri)?;
    build_vietqr_emv_payload(&bin, &acct)
}

/// Build a short, filesystem-safe PNG filename for saving/exporting an offline VietQR image.
pub fn vietqr_safe_filename(uri: &str) -> Option<String> {
    let (bin, acct) = parse_vietqr_uri(uri)?;
    let short_acct: String = acct
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(20)
        .collect();
    if short_acct.is_empty() {
        Some(format!("vietqr-{bin}.png"))
    } else {
        Some(format!("vietqr-{bin}-{short_acct}.png"))
    }
}

impl BankCardInfo {
    /// Build the EMVCo / NAPAS 247 VietQR payload string for offline QR rendering.
    pub fn vietqr_payload(&self) -> Option<String> {
        build_vietqr_emv_payload(&self.bin, &self.account_no)
    }

    /// Build an offline `vietqr://<bin>/<account>` URI resolved locally without external APIs.
    pub fn vietqr_url(&self) -> String {
        let bin = clean_vietqr_bin(&self.bin);
        let acct = clean_vietqr_account(&self.account_no);
        if !(6..=8).contains(&bin.len()) || acct.is_empty() || acct.len() > 38 {
            return String::new();
        }
        format!("{VIETQR_URI_SCHEME}{bin}/{acct}")
    }
}

const VN_BANKS: &[(&str, &str, &str, &[&str])] = &[
    ("970436", "VCB", "Vietcombank", &["vcb", "vietcombank"]),
    ("970407", "TCB", "Techcombank", &["tcb", "techcombank"]),
    ("970416", "ACB", "Ngân hàng ACB", &["acb"]),
    ("970422", "MB", "MB Bank", &["mb", "mbbank", "mb bank"]),
    ("970418", "BIDV", "BIDV", &["bidv"]),
    (
        "970415",
        "VTB",
        "VietinBank",
        &["vtb", "vietinbank", "vietin"],
    ),
    ("970432", "VPB", "VPBank", &["vpb", "vpbank"]),
    ("970423", "TPB", "TPBank", &["tpb", "tpbank"]),
    ("970403", "STB", "Sacombank", &["stb", "sacombank"]),
    ("970437", "HDB", "HDBank", &["hdb", "hdbank"]),
    ("970441", "VIB", "VIB", &["vib"]),
    ("970443", "SHB", "SHB", &["shb"]),
    ("970448", "OCB", "OCB", &["ocb"]),
    ("970426", "MSB", "MSB", &["msb", "maritimebank"]),
    ("970440", "SEAB", "SeABank", &["seab", "seabank"]),
    ("970405", "AGR", "Agribank", &["agr", "agribank"]),
    ("970429", "SCB", "SCB", &["scb"]),
    ("970431", "EIB", "Eximbank", &["eib", "eximbank"]),
    (
        "970449",
        "LPB",
        "LPBank",
        &["lpb", "lpbank", "lienvietpostbank"],
    ),
    ("970428", "NAB", "Nam A Bank", &["nab", "namabank"]),
    ("970425", "ABB", "ABBank", &["abb", "abbank"]),
    ("970409", "BAB", "Bac A Bank", &["bab", "bacabank"]),
    ("970406", "DAB", "DongA Bank", &["dab", "dongabank"]),
    ("970438", "BVB", "BaoViet Bank", &["bvb", "baovietbank"]),
    ("970414", "OJB", "OceanBank", &["oceanbank"]),
    ("970419", "NCB", "NCB", &["ncb"]),
    ("970446", "COOP", "Co-opBank", &["coopbank"]),
    ("546034", "CAKE", "CAKE by VPBank", &["cake"]),
    ("546035", "UBANK", "Ubank by VPBank", &["ubank"]),
    ("963388", "TIMO", "Timo Digital Bank", &["timo"]),
];

/// Look up `(short_name, full_name)` for a Vietnamese Napas BIN code.
pub fn lookup_bank_by_bin(bin: &str) -> Option<(&'static str, &'static str)> {
    let b = bin.trim();
    VN_BANKS
        .iter()
        .find(|&&(code, _, _, _)| code == b)
        .map(|&(_, short, full, _)| (short, full))
}

fn decode_basic_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

pub fn urlencoding(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                out.push(*b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Decode a `zinstant.bankcard` HTML template into [`BankCardInfo`].
pub fn parse_bankcard_html(html: &str, lang: Lang) -> Option<BankCardInfo> {
    let extract_by_marker = |needle: &str| -> String {
        let Some(pos) = html.find(needle) else {
            return String::new();
        };
        let after = &html[pos + needle.len()..];
        let Some(gt) = after.find('>') else {
            return String::new();
        };
        let rest = &after[gt + 1..];
        let end = rest.find('<').unwrap_or(rest.len());
        decode_basic_html_entities(&rest[..end])
    };
    let bin = extract_by_marker("id=\"bank_bin\"");
    let number = extract_by_marker("number_text");
    let mut name = extract_by_marker("bank_info");
    if name.is_empty() {
        name = extract_by_marker("normal_text");
    }
    let mut holder = extract_by_marker("account_name");
    if holder.is_empty() {
        holder = extract_by_marker("owner_name");
    }
    if holder.is_empty() {
        holder = extract_by_marker("holder_name");
    }
    if !bin.is_empty() || !number.is_empty() {
        let (short, fallback_name) =
            lookup_bank_by_bin(&bin).unwrap_or(("BANK", t(lang, "Ngân hàng", "Bank")));
        let bank_name = if name.is_empty() {
            fallback_name.to_string()
        } else {
            name
        };
        return Some(BankCardInfo {
            bin,
            short_name: short.to_string(),
            bank_name,
            account_no: number,
            holder,
        });
    }
    let mut plain = String::with_capacity(html.len().min(512));
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => {
                in_tag = true;
                plain.push('\n');
            }
            '>' => in_tag = false,
            _ if !in_tag => plain.push(ch),
            _ => {}
        }
        if plain.len() >= 512 {
            break;
        }
    }
    parse_bank_syntax(&decode_basic_html_entities(&plain))
}

/// Detect Vietnamese bank account syntax in plain text messages.
pub fn parse_bank_syntax(text: &str) -> Option<BankCardInfo> {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.len() > 260
        || trimmed.contains("http://")
        || trimmed.contains("https://")
    {
        return None;
    }
    let mut found_bank: Option<(&'static str, &'static str, &'static str)> = None;
    let mut found_acc: Option<String> = None;
    let mut holder_lines: Vec<String> = Vec::new();

    for (line_idx, raw_line) in trimmed.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut line_had = false;
        let low_line = line.to_ascii_lowercase();
        if found_bank.is_none() {
            for &(bin, short, full, aliases) in VN_BANKS {
                let matched = aliases.iter().any(|al| {
                    low_line
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .any(|tok| tok == *al)
                        || (al.contains(' ') && low_line.contains(al))
                });
                if matched {
                    found_bank = Some((bin, short, full));
                    line_had = true;
                    break;
                }
            }
        }
        if found_acc.is_none() {
            for tok in line.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')) {
                let digits: String = tok.chars().filter(|c| c.is_ascii_digit()).collect();
                if (5..=20).contains(&digits.len()) && !tok.contains(':') {
                    found_acc = Some(digits);
                    line_had = true;
                    break;
                }
            }
        }
        if !line_had && line_idx > 0 && holder_lines.is_empty() {
            let clean = line.trim_start_matches(['-', ':', '•', ' ']).trim();
            if (3..=56).contains(&clean.len())
                && clean
                    .chars()
                    .all(|c| c.is_alphabetic() || c.is_whitespace())
            {
                holder_lines.push(clean.to_string());
            }
        }
    }

    let (bin, short, full) = found_bank?;
    let acc = found_acc?;
    Some(BankCardInfo {
        bin: bin.to_string(),
        short_name: short.to_string(),
        bank_name: full.to_string(),
        account_no: acc,
        holder: holder_lines.into_iter().next().unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bankcard_html_extracts_bin_account_bank_and_holder() {
        let html = r#"<div class="bank_card"><span id="bank_bin">970436</span><div class="bank_info">Vietcombank</div><div class="number_text">0123456789</div><div class="account_name">NGUYEN VAN A</div></div>"#;
        let card = parse_bankcard_html(html, Lang::Vi).expect("bankcard parsed");
        assert_eq!(card.bin, "970436");
        assert_eq!(card.short_name, "VCB");
        assert_eq!(card.bank_name, "Vietcombank");
        assert_eq!(card.account_no, "0123456789");
        assert_eq!(card.holder, "NGUYEN VAN A");
        assert_eq!(card.vietqr_url(), "vietqr://970436/0123456789");
        assert!(!card.vietqr_url().starts_with("https://"));
        let payload = card.vietqr_payload().expect("emvco vietqr payload");
        assert!(payload.starts_with("000201010211"));
        assert!(payload.contains("A000000727"));
        assert!(payload.contains("970436"));
        assert!(payload.contains("0123456789"));
        assert!(payload.contains("QRIBFTTA53037045802VN6304"));
        assert_eq!(
            vietqr_payload_from_uri(&card.vietqr_url()).as_deref(),
            Some(payload.as_str())
        );
        assert_eq!(
            vietqr_safe_filename(&card.vietqr_url()).as_deref(),
            Some("vietqr-970436-0123456789.png")
        );
    }

    #[test]
    fn crc16_ccitt_false_matches_standard_vector() {
        assert_eq!(crc16_ccitt_false(b"123456789"), 0x29B1);
    }

    #[test]
    fn parse_bankcard_html_falls_back_to_plain_text_bank_syntax() {
        let html = "<html><body><p>MB Bank</p><p>9988776655</p><p>TRAN VAN B</p></body></html>";
        let card = parse_bankcard_html(html, Lang::En).expect("fallback syntax parsed");
        assert_eq!(card.bin, "970422");
        assert_eq!(card.short_name, "MB");
        assert_eq!(card.account_no, "9988776655");
    }
}
