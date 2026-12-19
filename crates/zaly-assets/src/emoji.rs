//! Bundled Zalo emoji coordinate map and sprite sheet assets + on-disk lookup helpers.

use std::path::{Path, PathBuf};

/// Embedded emoji coordinate mapping JSON (`assets/emoji/emoji-map.json`) as UTF-8 text.
pub const MAP_JSON_STR: &str = include_str!("../../../assets/emoji/emoji-map.json");

/// Embedded emoji coordinate mapping JSON (`assets/emoji/emoji-map.json`) as raw bytes.
pub const MAP_JSON: &[u8] = MAP_JSON_STR.as_bytes();

/// Embedded full-resolution emoji sprite sheet (`assets/emoji/emoji-sprite.png`, 3264x2624).
pub const SPRITE_PNG: &[u8] = include_bytes!("../../../assets/emoji/emoji-sprite.png");

/// Locate the bundled emoji asset directory on disk during crate unit tests.
///
/// Always returns `None` in non-test builds so runtime callers use `data_dir` or the
/// embedded [`MAP_JSON_STR`] / [`SPRITE_PNG`] constants instead of searching CWD,
/// executable ancestors, or compile-time `CARGO_MANIFEST_DIR` paths.
pub fn find_emoji_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        let manifest_assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let candidates = [manifest_assets.join("emoji"), manifest_assets];
        candidates.into_iter().find(|dir| {
            dir.join("emoji-sprite.png").is_file() && dir.join("emoji-map.json").is_file()
        })
    }
    #[cfg(not(test))]
    {
        None
    }
}

/// Ordered candidate file paths for the emoji sprite sheet, strictly scoped to `data_dir`.
pub fn sprite_candidates(data_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = data_dir.filter(|p| !p.as_os_str().is_empty() && p.is_absolute()) {
        out.push(d.join("emoji-sprite.png"));
        out.push(d.join("emoji-sprite.webp"));
    }
    out
}

/// Ordered candidate file paths for `emoji-map.json`, strictly scoped to `data_dir`.
pub fn map_candidates(data_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = data_dir.filter(|p| !p.as_os_str().is_empty() && p.is_absolute()) {
        out.push(d.join("emoji-map.json"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_bundle_is_valid() {
        assert!(SPRITE_PNG.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(MAP_JSON.starts_with(b"{"));
        assert!(find_emoji_dir().is_some());
    }

    #[test]
    fn emoji_candidates_are_strictly_isolated_to_absolute_data_dir() {
        assert!(sprite_candidates(None).is_empty());
        assert!(map_candidates(None).is_empty());
        assert!(sprite_candidates(Some(Path::new(""))).is_empty());
        assert!(map_candidates(Some(Path::new(""))).is_empty());
        assert!(sprite_candidates(Some(Path::new("relative/data"))).is_empty());
        assert!(map_candidates(Some(Path::new("relative/data"))).is_empty());

        let data_dir = if cfg!(windows) {
            Path::new("C:\\var\\lib\\zaly-test-data")
        } else {
            Path::new("/var/lib/zaly-test-data")
        };
        assert_eq!(
            sprite_candidates(Some(data_dir)),
            vec![
                data_dir.join("emoji-sprite.png"),
                data_dir.join("emoji-sprite.webp"),
            ]
        );
        assert_eq!(
            map_candidates(Some(data_dir)),
            vec![data_dir.join("emoji-map.json")]
        );
    }
}
