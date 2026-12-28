use thiserror::Error;
use vellum_core::error::CoreError;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("domain validation error: {0}")]
    Core(#[from] CoreError),

    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("database connection mutex poisoned")]
    LockPoisoned,

    #[error("migration error: {0}")]
    Migration(String),
}
