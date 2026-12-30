//! Official Zaly branding assets (Muoi-aligned Hex-Prism Signal Z SVG, PNG, and Windows ICO).

/// Official Zaly desktop application icon PNG (`1024x1024`, Alabaster Light Crystal squircle).
pub const LOGO_PNG: &[u8] = include_bytes!("../../../assets/branding/zaly.png");

/// Official Zaly Windows multi-size executable icon (`assets/branding/zaly.ico`).
pub const LOGO_ICO: &[u8] = include_bytes!("../../../assets/branding/zaly.ico");

/// Canonical dual-theme frameless vector brand mark (`assets/branding/zaly-mark.svg`).
pub const LOGO_MARK_SVG: &str = include_str!("../../../assets/branding/zaly-mark.svg");

/// Frameless Light-mode Zaly crystal brand mark (`256x256` RGBA PNG for GPUI Light UI).
pub const LOGO_MARK_LIGHT_PNG: &[u8] =
    include_bytes!("../../../assets/branding/zaly-mark-light.png");

/// Frameless Dark-mode Zaly crystal brand mark (`256x256` RGBA PNG for GPUI Dark/OLED UI).
pub const LOGO_MARK_DARK_PNG: &[u8] = include_bytes!("../../../assets/branding/zaly-mark-dark.png");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branding_assets_have_valid_headers() {
        assert!(LOGO_PNG.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(LOGO_MARK_LIGHT_PNG.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(LOGO_MARK_DARK_PNG.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(LOGO_ICO.len() > 6);
        // ICO header: reserved=0x0000, type=0x0001
        assert_eq!(&LOGO_ICO[..4], &[0, 0, 1, 0]);
        let ico_count = u16::from_le_bytes([LOGO_ICO[4], LOGO_ICO[5]]);
        assert!(ico_count >= 6, "expected multi-size ICO, got {ico_count}");
        assert!(LOGO_MARK_SVG.contains("<svg"));
        assert!(LOGO_MARK_SVG.contains("prefers-color-scheme: dark"));
        assert!(LOGO_MARK_SVG.contains("#2c4fd1"));
        assert!(LOGO_MARK_SVG.contains("#7fa6ff"));
    }
}
