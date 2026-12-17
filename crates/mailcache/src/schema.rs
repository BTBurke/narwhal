//! `state.sqlite` and `blobs.sqlite`: schema versioning and migrations.
//!
//! `user_version` says which schema a file holds. A file from a newer build is
//! refused rather than guessed at; an older one is migrated in order, in one
//! transaction, after `state.sqlite` is copied (`docs/local-store.md`,
//! "Updating the store").

use std::path::{Path, PathBuf};

use rusqlite::{Connection, Transaction, TransactionBehavior};
use tracing::{info, warn};

use crate::error::{Error, Result};
use crate::{blobs::now, meta};

/// Current schema version of both files.
pub const SCHEMA_VERSION: i64 = 5;

/// The copy of `state.sqlite` made before its last migration.
const BACKUP: &str = "state.sqlite.backup";
/// How long that copy is kept. It is mail, so not for good.
const KEEP_BACKUP: jiff::SignedDuration = jiff::SignedDuration::from_hours(7 * 24);

pub(crate) fn prepare(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )?;
    Ok(())
}

/// Bring both files to [`SCHEMA_VERSION`]. Neither is touched when either is
/// from a newer build, or when `state.sqlite` can't be copied first.
pub(crate) fn upgrade(dir: &Path, state: &Connection, blobs: &Connection) -> Result<()> {
    let from = known_version(state)?;
    known_version(blobs)?;
    if (1..SCHEMA_VERSION).contains(&from) {
        // Unsent messages and unconfirmed changes exist nowhere else. (The
        // bytes of unsent messages are in blobs.sqlite, which no migration so
        // far has changed: one that does must copy those too.)
        back_up(dir, state)?;
        info!(from, to = SCHEMA_VERSION, "migrating the local store");
    }
    let blob_step = |version, conn: &Connection| match version {
        1 => v1_blobs(conn),
        // These changed state.sqlite only: 2 pending intents, 3 the search
        // index, 4 the outbox, 5 `meta`.
        2..=5 => Ok(()),
        other => Err(Error::Recovery(format!(
            "blobs.sqlite has no migration to schema {other}"
        ))),
    };
    let state_step = |version, conn: &Connection| match version {
        1 => v1_state(conn),
        2 => v2_state(conn),
        // The search backfill reads stored bodies.
        3 => v3_state(conn, blobs),
        4 => v4_state(conn),
        5 => v5_state(conn),
        other => Err(Error::Recovery(format!(
            "state.sqlite has no migration to schema {other}"
        ))),
    };
    migrate(blobs, SCHEMA_VERSION, blob_step, |_| Ok(()))?;
    migrate(state, SCHEMA_VERSION, state_step, |conn| {
        if from > 0 {
            meta::set(conn, meta::MIGRATED_FROM, &from.to_string())?;
            meta::set(conn, meta::MIGRATED_AT, &now())?;
        }
        Ok(())
    })
}

fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// The file's schema, refused when a newer build wrote it.
fn known_version(conn: &Connection) -> Result<i64> {
    let found = version(conn)?;
    if found > SCHEMA_VERSION {
        return Err(Error::Newer {
            found,
            known: SCHEMA_VERSION,
        });
    }
    Ok(found)
}

/// Every missing step and the new version number, all or nothing: a crash or
/// a failed step leaves the file as the old build had it.
fn migrate(
    conn: &Connection,
    current: i64,
    step: impl Fn(i64, &Connection) -> Result<()>,
    finish: impl Fn(&Connection) -> Result<()>,
) -> Result<()> {
    if version(conn)? >= current {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // Read again under the lock: another process may have just done it.
    for next in (version(&tx)? + 1)..=current {
        step(next, &tx)?;
        tx.pragma_update(None, "user_version", next)?;
    }
    finish(&tx)?;
    tx.commit()?;
    Ok(())
}

fn backup_path(dir: &Path) -> PathBuf {
    dir.join(BACKUP)
}

/// Copy `state.sqlite`, what is still in its WAL included. The last copy is
/// replaced only once the new one is whole. An unfinished copy is mail too:
/// it goes when this fails, or after a crash when the next open tries again
/// (hence the fixed name).
fn back_up(dir: &Path, state: &Connection) -> Result<()> {
    let part = dir.join(format!("{BACKUP}.part"));
    match std::fs::remove_file(&part) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let name = part.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the store's path is not UTF-8",
        )
    })?;
    let copied = state
        .execute("VACUUM INTO ?1", [name])
        .map_err(Error::from)
        .and_then(|_| Ok(std::fs::rename(&part, backup_path(dir))?));
    if copied.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    copied
}

/// Delete the copy once the migration is old enough to trust.
pub(crate) fn drop_old_backup(dir: &Path, state: &Connection) -> Result<()> {
    let path = backup_path(dir);
    if !path.exists() {
        return Ok(());
    }
    let migrated: Option<jiff::Timestamp> =
        meta::get(state, meta::MIGRATED_AT)?.and_then(|at| at.parse().ok());
    let Some(migrated) = migrated else {
        warn!("a store backup has no migration date");
        return Ok(());
    };
    if jiff::Timestamp::now().duration_since(migrated) > KEEP_BACKUP {
        std::fs::remove_file(&path)?;
        info!("the store backup is no longer needed");
    }
    Ok(())
}

fn v1_state(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS repo (
           did        TEXT NOT NULL,
           space      TEXT NOT NULL,
           rev        TEXT NOT NULL,
           set_hash   BLOB NOT NULL,
           synced_at  TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS records (
           collection TEXT NOT NULL,
           rkey       TEXT NOT NULL,
           cid        TEXT NOT NULL,
           subject    TEXT,
           value      TEXT NOT NULL,
           PRIMARY KEY (collection, rkey)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS records_subject ON records (subject);

         CREATE TABLE IF NOT EXISTS folders (
           folder_id  TEXT PRIMARY KEY,
           name       TEXT NOT NULL,
           role       TEXT,
           live       INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS messages (
           logical_id   TEXT PRIMARY KEY,
           version_rkey TEXT NOT NULL,
           blob_cid     TEXT NOT NULL,
           size         INTEGER NOT NULL,
           delivered_at TEXT,
           keywords     TEXT NOT NULL,
           live         INTEGER NOT NULL,
           heads        TEXT NOT NULL,
           from_name TEXT, from_addr TEXT, subject_line TEXT, snippet TEXT, sent_at TEXT,
           has_attachments INTEGER
         );

         CREATE TABLE IF NOT EXISTS message_folders (
           logical_id TEXT NOT NULL,
           folder_id  TEXT NOT NULL,
           PRIMARY KEY (folder_id, logical_id)
         ) WITHOUT ROWID;

         CREATE TABLE IF NOT EXISTS problems (
           subject TEXT NOT NULL,
           error   TEXT NOT NULL
         );",
    )?;
    Ok(())
}

/// Pending intents: the changes the user has made locally that the PDS has
/// not confirmed yet (`docs/local-store.md`, "Writing").
///
/// `id` is the insertion order (`operation_id` is random, so it can't order
/// them); `change` is `comail::intent::Change` as JSON. `corrects` names the
/// operation of a write this one repairs, and is never itself corrected.
fn v2_state(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS pending (
           id           INTEGER PRIMARY KEY AUTOINCREMENT,
           operation_id TEXT NOT NULL UNIQUE,
           logical_id   TEXT NOT NULL,
           change       TEXT NOT NULL,
           created_at   TEXT NOT NULL,
           state        TEXT NOT NULL CHECK (state IN ('queued', 'sent')),
           attempts     INTEGER NOT NULL DEFAULT 0,
           last_error   TEXT,
           corrects     TEXT
         );
         CREATE INDEX IF NOT EXISTS pending_message ON pending (logical_id);",
    )?;
    Ok(())
}

/// The full-text search index: searchable text per live message, the FTS5
/// index over it (external content, kept in sync by triggers), and the
/// addresses seen for `from:`/`to:` suggestions. `messages.body_indexed`
/// says whether a message's body has been indexed yet.
fn v3_state(conn: &Connection, blobs: &Connection) -> Result<()> {
    let has_body_indexed = {
        let mut stmt = conn.prepare("PRAGMA table_info(messages)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut found = false;
        for row in rows {
            if row? == "body_indexed" {
                found = true;
                break;
            }
        }
        found
    };
    if !has_body_indexed {
        conn.execute(
            "ALTER TABLE messages ADD COLUMN body_indexed INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS message_text (
           id         INTEGER PRIMARY KEY,
           logical_id TEXT NOT NULL UNIQUE,
           sender     TEXT NOT NULL DEFAULT '',
           recipients TEXT NOT NULL DEFAULT '',
           subject    TEXT NOT NULL DEFAULT '',
           body       TEXT NOT NULL DEFAULT ''
         );

         CREATE VIRTUAL TABLE IF NOT EXISTS message_fts USING fts5(
           sender, recipients, subject, body,
           content = 'message_text',
           content_rowid = 'id',
           tokenize = 'unicode61 remove_diacritics 2',
           prefix = '2 3'
         );

         CREATE TRIGGER IF NOT EXISTS message_text_ai AFTER INSERT ON message_text BEGIN
           INSERT INTO message_fts (rowid, sender, recipients, subject, body)
           VALUES (new.id, new.sender, new.recipients, new.subject, new.body);
         END;

         CREATE TRIGGER IF NOT EXISTS message_text_ad AFTER DELETE ON message_text BEGIN
           INSERT INTO message_fts (message_fts, rowid, sender, recipients, subject, body)
           VALUES ('delete', old.id, old.sender, old.recipients, old.subject, old.body);
         END;

         CREATE TRIGGER IF NOT EXISTS message_text_au AFTER UPDATE ON message_text BEGIN
           INSERT INTO message_fts (message_fts, rowid, sender, recipients, subject, body)
           VALUES ('delete', old.id, old.sender, old.recipients, old.subject, old.body);
           INSERT INTO message_fts (rowid, sender, recipients, subject, body)
           VALUES (new.id, new.sender, new.recipients, new.subject, new.body);
         END;

         CREATE TABLE IF NOT EXISTS message_addresses (
           logical_id TEXT NOT NULL,
           address    TEXT NOT NULL,
           name       TEXT,
           PRIMARY KEY (logical_id, address)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS message_addresses_address
           ON message_addresses (address);",
    )?;
    crate::search::backfill(conn, blobs)?;
    Ok(())
}

/// Messages on their way out (`outbox.rs`). `recipients` is a JSON array,
/// `undelivered` one of `[recipient, reason]` pairs.
fn v4_state(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS outbox (
           id           INTEGER PRIMARY KEY AUTOINCREMENT,
           operation_id TEXT NOT NULL UNIQUE,
           state        TEXT NOT NULL CHECK (state IN ('queued', 'submitted', 'failed')),
           sender       TEXT NOT NULL,
           recipients   TEXT NOT NULL,
           blob_cid     TEXT NOT NULL,
           fingerprint  TEXT NOT NULL,
           logical_id   TEXT NOT NULL,
           created_at   TEXT NOT NULL,
           not_before   TEXT NOT NULL,
           attempts     INTEGER NOT NULL DEFAULT 0,
           last_error   TEXT,
           undelivered  TEXT NOT NULL
         );",
    )?;
    Ok(())
}

/// Facts about the store itself (`meta.rs`).
fn v5_state(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
           key   TEXT PRIMARY KEY,
           value TEXT NOT NULL
         ) WITHOUT ROWID;",
    )?;
    // Not the constant: stores of schema 4 and older hold what version 1 of
    // the derivation built, whatever this build's is.
    meta::set(conn, meta::DERIVED_VERSION, "1")
}

fn v1_blobs(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        // Not WITHOUT ROWID: SQLite's incremental blob I/O addresses a row by
        // its rowid (`docs/local-store.md` asks for streaming bodies), and a
        // WITHOUT ROWID table has none.
        "CREATE TABLE IF NOT EXISTS blobs (
           cid        TEXT PRIMARY KEY,
           size       INTEGER NOT NULL,
           bytes      BLOB NOT NULL,
           fetched_at TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS queue (
           cid        TEXT PRIMARY KEY,
           priority   INTEGER NOT NULL,
           attempts   INTEGER NOT NULL DEFAULT 0,
           next_try   TEXT,
           last_error TEXT
         );
         CREATE INDEX IF NOT EXISTS queue_order ON queue (priority, next_try);",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_step_undoes_the_ones_before_it() {
        let conn = Connection::open_in_memory().unwrap();
        let step = |next, conn: &Connection| match next {
            1 => Ok(conn.execute_batch("CREATE TABLE one (x)")?),
            _ => Err(Error::Recovery("no".into())),
        };
        assert!(migrate(&conn, 2, step, |_| Ok(())).is_err());
        assert_eq!(version(&conn).unwrap(), 0);
        let tables: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tables, 0);
    }
}
