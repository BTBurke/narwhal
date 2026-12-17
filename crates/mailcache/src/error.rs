//! What the cache can fail with.
//!
//! Errors name paths, CIDs and revs, never record values or body content:
//! this data is real mail (`docs/local-store.md`, "Privacy").

use std::fmt;

/// A failure in the local store.
#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    /// A record or body the caller handed us is not comail's.
    Invalid(comail::Invalid),
    /// The local copy cannot be advanced incrementally. The caller should run
    /// full-state recovery (`replace_all`) instead of treating this as a
    /// transport failure.
    Recovery(String),
    /// A newer build wrote the store; this one leaves it alone.
    Newer {
        found: i64,
        known: i64,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Whether incremental sync must fall back to a fresh snapshot.
    pub fn needs_full_recovery(&self) -> bool {
        matches!(self, Error::Recovery(_))
    }

    /// Whether another writer held the database: busy or locked. That clears
    /// itself, so the caller retries rather than reporting a fault
    /// (`docs/local-store.md`, "Writing").
    pub fn is_busy(&self) -> bool {
        match self {
            Error::Sql(rusqlite::Error::SqliteFailure(error, _)) => matches!(
                error.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ),
            _ => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Sql(error) => write!(f, "local store: {error}"),
            Error::Io(error) => write!(f, "local store: {error}"),
            Error::Json(error) => write!(f, "local store: {error}"),
            Error::Invalid(error) => write!(f, "invalid mail: {error}"),
            Error::Recovery(what) => write!(f, "full-state recovery needed: {what}"),
            Error::Newer { found, known } => write!(
                f,
                "the local store is schema {found}, from a newer version (this one knows {known})"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Sql(error) => Some(error),
            Error::Io(error) => Some(error),
            Error::Json(error) => Some(error),
            Error::Invalid(error) => Some(error),
            Error::Recovery(_) | Error::Newer { .. } => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Error::Sql(error)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Error::Json(error)
    }
}

impl From<comail::Invalid> for Error {
    fn from(error: comail::Invalid) -> Self {
        Error::Invalid(error)
    }
}
