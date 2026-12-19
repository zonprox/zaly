//! Typed storage and vault error definitions.

use thiserror::Error;
use zalo_domain::error::DomainError;

/// Canonical result alias for `zalo-storage` internal operations.
pub type StorageResult<T> = Result<T, StorageError>;

/// Errors produced by SQLCipher storage or OS keyring vault operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StorageError {
    #[error("vault error: {0}")]
    Vault(String),

    #[error("database error: {0}")]
    Database(String),

    #[error("validation error: {0}")]
    Validation(String),
}

impl From<StorageError> for DomainError {
    fn from(err: StorageError) -> Self {
        match err {
            StorageError::Vault(msg) => Self::Vault(msg),
            StorageError::Database(msg) => Self::Storage(msg),
            StorageError::Validation(msg) => Self::Validation(msg),
        }
    }
}

impl From<StorageError> for String {
    fn from(err: StorageError) -> Self {
        err.to_string()
    }
}
