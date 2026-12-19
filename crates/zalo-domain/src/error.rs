//! Typed domain error definitions for Zaly.

use thiserror::Error;

/// Canonical result alias for domain and port operations.
pub type DomainResult<T> = Result<T, DomainError>;

/// Categorized error type shared across core, storage, media, platform, and UI layers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    #[error("authentication failed: {0}")]
    Auth(String),

    #[error("session expired")]
    SessionExpired,

    #[error("network error: {0}")]
    Network(String),

    #[error("protocol error: {0}")]
    Protocol(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("vault error: {0}")]
    Vault(String),

    #[error("media error: {0}")]
    Media(String),

    #[error("call error: {0}")]
    Call(String),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("unsupported operation: {0}")]
    Unsupported(String),

    #[error("{0}")]
    Other(String),
}

impl From<String> for DomainError {
    fn from(value: String) -> Self {
        Self::Other(value)
    }
}

impl From<&str> for DomainError {
    fn from(value: &str) -> Self {
        Self::Other(value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_error_display_is_descriptive() {
        assert_eq!(DomainError::SessionExpired.to_string(), "session expired");
        assert_eq!(
            DomainError::Storage("busy".into()).to_string(),
            "storage error: busy"
        );
    }
}
