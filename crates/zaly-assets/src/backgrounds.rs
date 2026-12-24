//! Built-in virtual background preset images (WebP, 1280x720) for video calls and preview.

pub const BG_OFFICE: &[u8] = include_bytes!("../../../assets/backgrounds/bg-office.webp");
pub const BG_STUDIO: &[u8] = include_bytes!("../../../assets/backgrounds/bg-studio.webp");
pub const BG_CAFE: &[u8] = include_bytes!("../../../assets/backgrounds/bg-cafe.webp");
pub const BG_ABSTRACT: &[u8] = include_bytes!("../../../assets/backgrounds/bg-abstract.webp");

/// All bundled preset virtual backgrounds as `(preset_id, filename, webp_bytes)` tuples.
pub const BUNDLED_BACKGROUNDS: &[(&str, &str, &[u8])] = &[
    ("office", "bg-office.webp", BG_OFFICE),
    ("studio", "bg-studio.webp", BG_STUDIO),
    ("cafe", "bg-cafe.webp", BG_CAFE),
    ("abstract", "bg-abstract.webp", BG_ABSTRACT),
];

/// Look up embedded WebP bytes by preset ID (`"office"`, `"studio"`, `"cafe"`, `"abstract"`)
/// or filename (`"bg-office.webp"`, etc.).
pub fn preset_bytes(id_or_name: &str) -> Option<&'static [u8]> {
    let key = id_or_name.trim().to_ascii_lowercase();
    BUNDLED_BACKGROUNDS
        .iter()
        .find(|(id, name, _)| *id == key || *name == key)
        .map(|(_, _, bytes)| *bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_bundled_backgrounds_are_present_webp() {
        assert_eq!(BUNDLED_BACKGROUNDS.len(), 4);
        for (id, name, bytes) in BUNDLED_BACKGROUNDS {
            assert!(name.ends_with(".webp"));
            assert!(bytes.len() > 100, "empty background asset: {id}");
            assert_eq!(&bytes[..4], b"RIFF");
            assert_eq!(&bytes[8..12], b"WEBP");
            assert_eq!(preset_bytes(id), Some(*bytes));
            assert_eq!(preset_bytes(name), Some(*bytes));
        }
        assert_eq!(preset_bytes("unknown"), None);
    }
}
