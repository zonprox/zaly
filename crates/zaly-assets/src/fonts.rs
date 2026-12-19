//! Embedded Inter v4.1 static TTF font weights (SIL OFL 1.1) for crisp, unified
//! Apple-grade typography and Vietnamese diacritics across Windows and Linux.
//!
//! macOS uses native SF Pro (`.SystemUIFont`), while Windows and Linux load these
//! embedded Inter weights once at startup via `cx.text_system().add_fonts(...)`.

/// Primary Inter font family name registered with GPUI's text system.
pub const INTER_FAMILY: &str = "Inter";

pub const INTER_REGULAR_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
pub const INTER_MEDIUM_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-Medium.ttf");
pub const INTER_SEMIBOLD_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf");
pub const INTER_BOLD_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-Bold.ttf");
pub const INTER_ITALIC_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter-Italic.ttf");

/// Complete set of embedded Inter static font faces (400, 500, 600, 700, Italic).
pub const INTER_FACES: &[&[u8]] = &[
    INTER_REGULAR_TTF,
    INTER_MEDIUM_TTF,
    INTER_SEMIBOLD_TTF,
    INTER_BOLD_TTF,
    INTER_ITALIC_TTF,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_inter_faces_have_valid_truetype_headers() {
        assert_eq!(INTER_FACES.len(), 5);
        for face in INTER_FACES {
            assert!(face.len() > 100_000, "unexpectedly small TTF payload");
            // Standard TrueType sfnt version tag: 0x00010000
            assert_eq!(&face[..4], &[0x00, 0x01, 0x00, 0x00]);
        }
    }
}
