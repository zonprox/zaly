//! Lightweight pure-Rust JSON reader for inspecting raw message metadata (`m.raw`)
//! without pulling `serde_json` into the UI layer.

/// Minimal JSON value tree for read-only UI metadata extraction.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    pub fn parse(raw: &str) -> Option<Self> {
        let mut p = Parser {
            raw,
            bytes: raw.as_bytes(),
            pos: 0,
            depth: 0,
        };
        p.skip_ws();
        let val = p.parse_value()?;
        p.skip_ws();
        if p.pos == p.bytes.len() {
            Some(val)
        } else {
            None
        }
    }

    /// Parse JSON, unwrapping up to 2 layers of JSON-encoded string literals.
    pub fn parse_jsonish(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut cur = Self::parse(trimmed)?;
        for _ in 0..2 {
            if let Self::Str(s) = &cur {
                let inner = s.trim();
                let is_container = (inner.starts_with('{') && inner.ends_with('}'))
                    || (inner.starts_with('[') && inner.ends_with(']'));
                if is_container && let Some(next) = Self::parse(inner) {
                    cur = next;
                    continue;
                }
            }
            break;
        }
        Some(cur)
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Self::Obj(_))
    }

    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Obj(entries) => entries.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn pointer(&self, ptr: &str) -> Option<&Self> {
        if ptr.is_empty() {
            return Some(self);
        }
        let rest = ptr.strip_prefix('/')?;
        let mut cur = self;
        for seg in rest.split('/') {
            let unescaped = if seg.contains('~') {
                std::borrow::Cow::Owned(seg.replace("~1", "/").replace("~0", "~"))
            } else {
                std::borrow::Cow::Borrowed(seg)
            };
            cur = match cur {
                Self::Obj(_) => cur.get(unescaped.as_ref())?,
                Self::Arr(items) => {
                    let idx: usize = unescaped.parse().ok()?;
                    items.get(idx)?
                }
                _ => return None,
            };
        }
        Some(cur)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Float(f) if f.is_finite() => Some(*f as i64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Arr(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn str_field(&self, key: &str) -> String {
        match self.get(key) {
            Some(Self::Str(s)) => s.clone(),
            Some(Self::Int(n)) => n.to_string(),
            _ => String::new(),
        }
    }

    pub fn num_field(&self, key: &str) -> i64 {
        match self.get(key) {
            Some(Self::Int(n)) => *n,
            Some(Self::Float(f)) if f.is_finite() => *f as i64,
            Some(Self::Str(s)) => s.trim().parse::<i64>().unwrap_or(0),
            _ => 0,
        }
    }

    pub fn bool_field(&self, key: &str) -> bool {
        match self.get(key) {
            Some(Self::Bool(b)) => *b,
            Some(Self::Int(n)) => *n != 0,
            Some(Self::Str(s)) => {
                let t = s.trim();
                t.eq_ignore_ascii_case("true") || t == "1"
            }
            _ => false,
        }
    }

    /// Parse a nested field that may be either an inline JSON object or a JSON-encoded string.
    pub fn nested_json(&self, key: &str) -> Option<Self> {
        match self.get(key)? {
            Self::Str(s) => Self::parse(s.trim()),
            other @ (Self::Obj(_) | Self::Arr(_)) => Some(other.clone()),
            _ => None,
        }
    }
}

struct Parser<'a> {
    raw: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self) -> Option<JsonVal> {
        if self.depth > 32 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Some(JsonVal::Null)
                } else {
                    None
                }
            }
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Some(JsonVal::Bool(true))
                } else {
                    None
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Some(JsonVal::Bool(false))
                } else {
                    None
                }
            }
            b'"' => self.parse_string().map(JsonVal::Str),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => None,
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code)
                            && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                        {
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let cp = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                if let Some(ch) = char::from_u32(cp) {
                                    out.push(ch);
                                }
                            }
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        }
                    }
                    _ => return None,
                }
            } else {
                let start = self.pos;
                while self.pos < self.bytes.len() && !matches!(self.bytes[self.pos], b'"' | b'\\') {
                    self.pos += 1;
                }
                let chunk = self.raw.get(start..self.pos)?;
                out.push_str(chunk);
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        if !slice.iter().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let hex_str = self.raw.get(self.pos..self.pos + 4)?;
        let val = u16::from_str_radix(hex_str, 16).ok()?;
        self.pos += 4;
        Some(val)
    }

    fn parse_number(&mut self) -> Option<JsonVal> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        let digits_start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == digits_start {
            return None;
        }
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        let slice = self.raw.get(start..self.pos)?;
        if is_float {
            slice.parse::<f64>().ok().map(JsonVal::Float)
        } else if let Ok(n) = slice.parse::<i64>() {
            Some(JsonVal::Int(n))
        } else {
            slice.parse::<f64>().ok().map(JsonVal::Float)
        }
    }

    fn parse_array(&mut self) -> Option<JsonVal> {
        self.pos += 1; // '['
        self.depth += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Some(JsonVal::Arr(items));
        }
        loop {
            let item = self.parse_value()?;
            items.push(item);
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                }
                b']' => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some(JsonVal::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_object(&mut self) -> Option<JsonVal> {
        self.pos += 1; // '{'
        self.depth += 1;
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Some(JsonVal::Obj(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek()? != b':' {
                return None;
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                }
                b'}' => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some(JsonVal::Obj(entries));
                }
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_params_and_unicode_surrogates() {
        let raw = r#"{"params":"{\"group_layout_id\":\"999\",\"id_in_group\":1}","text":"Hi \uD83D\uDE00"}"#;
        let v = JsonVal::parse(raw).unwrap();
        assert_eq!(v.str_field("text"), "Hi 😀");
        let params = v.nested_json("params").unwrap();
        assert_eq!(params.str_field("group_layout_id"), "999");
        assert_eq!(params.num_field("id_in_group"), 1);
    }

    #[test]
    fn parse_string_handles_utf8_and_large_inputs_linearly() {
        let big = "Xin chào 🌍 ".repeat(8_000);
        let raw = format!(r#"{{"msg":"{big}\nend"}}"#);
        let v = JsonVal::parse(&raw).unwrap();
        assert_eq!(v.str_field("msg"), format!("{big}\nend"));
        assert!(JsonVal::parse(r#"{"bad":"\u+123"}"#).is_none());
        assert!(JsonVal::parse(r#"{"unterminated":"abc"#).is_none());
    }
}
