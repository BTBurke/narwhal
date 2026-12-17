//! The `meta` table of `state.sqlite`: facts about the store that the schema
//! number (`user_version`) doesn't say (`docs/local-store.md`, "Updating the
//! store").

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;

/// Which [`crate::derive::DERIVED_VERSION`] built the derived tables.
pub(crate) const DERIVED_VERSION: &str = "derived_version";
/// The last app build that opened the store.
pub(crate) const APP_VERSION: &str = "app_version";
/// The schema the last migration started from, and when it ran.
pub(crate) const MIGRATED_FROM: &str = "migrated_from";
pub(crate) const MIGRATED_AT: &str = "migrated_at";

pub(crate) fn get(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()?)
}

pub(crate) fn set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}
