//! `state.sqlite` and `blobs.sqlite`: schema versioning and migrations.
//!
//! `user_version` says which schema a file holds. A file from a newer build is
//! refused rather than guessed at; an older one is migrated in order.

use rusqlite::Connection;

use crate::error::{Error, Result};

/// Current schema version of both files.
pub const SCHEMA_VERSION: i64 = 4;

pub(crate) fn prepare(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )?;
    Ok(())
}

pub(crate) fn migrate_state(conn: &Connection, blobs: &Connection) -> Result<()> {
    migrate(conn, SCHEMA_VERSION, |version, conn| match version {
        1 => v1_state(conn),
        2 => v2_state(conn),
        3 => v3_state(conn, blobs),
        4 => v4_state(conn),
        other => Err(Error::Recovery(format!(
            "state.sqlite has no migration to schema {other}"
        ))),
    })
}

pub(crate) fn migrate_blobs(conn: &Connection) -> Result<()> {
    migrate(conn, SCHEMA_VERSION, |version, conn| match version {
        1 => v1_blobs(conn),
        // 2 added the pending-intent table to state.sqlite only.
        2 => Ok(()),
        // 3 added the search index to state.sqlite only.
        3 => Ok(()),
        // 4 added the outbox to state.sqlite only.
        4 => Ok(()),
        other => Err(Error::Recovery(format!(
            "blobs.sqlite has no migration to schema {other}"
        ))),
    })
}

fn migrate(
    conn: &Connection,
    current: i64,
    step: impl Fn(i64, &Connection) -> Result<()>,
) -> Result<()> {
    let from: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if from > current {
        return Err(Error::Recovery(format!(
            "the database is schema {from}, this build knows {current}"
        )));
    }
    // A brand-new file has user_version 0. Its DDL is IF NOT EXISTS, so a first
    // open that crashed before recording the version is safe to run again.
    for version in (from + 1)..=current {
        step(version, conn)?;
        conn.pragma_update(None, "user_version", version)?;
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
