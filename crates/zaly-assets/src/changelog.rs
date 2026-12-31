//! Embedded changelog document (`CHANGELOG.md`) for the in-app release notes viewer.

/// Full workspace `CHANGELOG.md` text embedded once at compile time.
pub const CHANGELOG_MD: &str = include_str!("../../../CHANGELOG.md");

#[cfg(test)]
mod tests {
    use super::CHANGELOG_MD;

    #[test]
    fn embedded_changelog_is_non_empty_and_contains_header() {
        assert!(!CHANGELOG_MD.trim().is_empty());
        assert!(
            CHANGELOG_MD.contains("Changelog")
                && CHANGELOG_MD.contains("0.2.0")
                && CHANGELOG_MD.contains("0.1.0")
        );
    }
}
