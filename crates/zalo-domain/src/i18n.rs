//! Internationalization (i18n) core primitives for Zaly: supports Vietnamese (`vi`) and English (`en`).

use serde::{Deserialize, Serialize};

/// Application display language.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    Vi,
    En,
}

impl Lang {
    /// Parse a language code (`"en"`, `"en-US"`, `"vi"`, etc.), falling back to Vietnamese.
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" | "en-gb" | "english" => Self::En,
            _ => Self::Vi,
        }
    }

    /// Canonical lowercase ISO 639-1 code (`"vi"` or `"en"`).
    pub const fn code(self) -> &'static str {
        match self {
            Self::Vi => "vi",
            Self::En => "en",
        }
    }

    /// Returns `true` when English is selected.
    pub const fn is_en(self) -> bool {
        matches!(self, Self::En)
    }
}

/// Select a string by `lang` (zero-allocation, compile-time safe).
#[inline]
pub const fn t<'a>(lang: Lang, vi: &'a str, en: &'a str) -> &'a str {
    match lang {
        Lang::Vi => vi,
        Lang::En => en,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_code_roundtrip_and_fallback() {
        assert_eq!(Lang::from_code("vi"), Lang::Vi);
        assert_eq!(Lang::from_code("en"), Lang::En);
        assert_eq!(Lang::from_code("EN-US"), Lang::En);
        assert_eq!(Lang::from_code("english"), Lang::En);
        assert_eq!(Lang::from_code(""), Lang::Vi);
        assert_eq!(Lang::from_code("fr"), Lang::Vi);
        assert_eq!(Lang::Vi.code(), "vi");
        assert_eq!(Lang::En.code(), "en");
        assert!(!Lang::Vi.is_en());
        assert!(Lang::En.is_en());
    }

    #[test]
    fn t_picks_matching_locale() {
        assert_eq!(t(Lang::Vi, "Thiết lập", "Settings"), "Thiết lập");
        assert_eq!(t(Lang::En, "Thiết lập", "Settings"), "Settings");
    }

    #[test]
    fn lang_serde_roundtrip() {
        let vi_json = serde_json::to_string(&Lang::Vi).unwrap();
        let en_json = serde_json::to_string(&Lang::En).unwrap();
        assert_eq!(vi_json, "\"vi\"");
        assert_eq!(en_json, "\"en\"");
        assert_eq!(serde_json::from_str::<Lang>(&vi_json).unwrap(), Lang::Vi);
        assert_eq!(serde_json::from_str::<Lang>(&en_json).unwrap(), Lang::En);
    }
}
