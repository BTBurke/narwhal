//! `blobs.sqlite`: message bodies and the download queue.
//!
//! Bodies are immutable and large, so they are read and written through
//! SQLite's incremental blob I/O instead of being materialised as a single
//! bound value. That is why `blobs` is an ordinary rowid table rather than
//! `WITHOUT ROWID` as `docs/local-store.md` sketches: `sqlite3_blob_open`
//! addresses a row by rowid, and a `WITHOUT ROWID` table has none.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};

use comail::records::Message;
use comail::validate;
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::derive;
use crate::error::{Error, Result};

/// Seconds before a failed download is tried again: 30 s doubling per attempt,
/// capped at six hours.
const RETRY_BASE_SECONDS: i64 = 30;
const RETRY_MAX_SECONDS: i64 = 6 * 60 * 60;
/// One folder rank's worth of priority numbers. Lower runs first.
const PRIORITY_STRIDE: i64 = 1_000_000;

pub(crate) fn now() -> String {
    Timestamp::now().to_string()
}

/// Read a body through incremental blob I/O.
pub(crate) fn read_body(conn: &Connection, cid: &str) -> Result<Option<Vec<u8>>> {
    let row: Option<i64> = conn
        .query_row("SELECT rowid FROM blobs WHERE cid = ?1", [cid], |row| {
            row.get(0)
        })
        .optional()?;
    let Some(rowid) = row else {
        return Ok(None);
    };
    let mut blob = conn.blob_open("main", "blobs", "bytes", rowid, true)?;
    let mut bytes = Vec::with_capacity(blob.len());
    blob.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// The first 64 KiB of a body: enough for its headers without loading a
/// large message to find the owner address heuristic's To/Cc fields.
const HEAD_BYTES: u64 = 64 * 1024;

pub(crate) fn read_head(conn: &Connection, cid: &str) -> Result<Option<Vec<u8>>> {
    let row: Option<i64> = conn
        .query_row("SELECT rowid FROM blobs WHERE cid = ?1", [cid], |row| {
            row.get(0)
        })
        .optional()?;
    let Some(rowid) = row else {
        return Ok(None);
    };
    let mut blob = conn.blob_open("main", "blobs", "bytes", rowid, true)?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    while bytes.len() < HEAD_BYTES as usize {
        let want = (HEAD_BYTES as usize - bytes.len()).min(chunk.len());
        let read = blob.read(&mut chunk[..want])?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(end) = header_end(&bytes) {
            bytes.truncate(end);
            break;
        }
    }
    Ok(Some(bytes))
}

/// Where the header block ends, including the blank line that separates it
/// from the body. Matches the line endings `split_head` accepts.
fn header_end(bytes: &[u8]) -> Option<usize> {
    if bytes.starts_with(b"\r\n") {
        return Some(2);
    }
    if bytes.starts_with(b"\n") {
        return Some(1);
    }
    for (i, &byte) in bytes.iter().enumerate() {
        if byte != b'\n' {
            continue;
        }
        let rest = &bytes[i + 1..];
        if rest.starts_with(b"\r\n") {
            return Some(i + 3);
        }
        if rest.starts_with(b"\n") {
            return Some(i + 2);
        }
    }
    None
}

fn write_body_in(tx: &Connection, cid: &str, bytes: &[u8]) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO blobs (cid, size, bytes, fetched_at)
         VALUES (?1, ?2, zeroblob(?2), ?3)",
        params![cid, bytes.len() as i64, now()],
    )?;
    let rowid: i64 = tx.query_row("SELECT rowid FROM blobs WHERE cid = ?1", [cid], |row| {
        row.get(0)
    })?;
    let mut blob = tx.blob_open("main", "blobs", "bytes", rowid, false)?;
    blob.write_all(bytes)?;
    blob.close()?;
    Ok(())
}

/// Store the bytes of a message written on this device, which no record names
/// yet.
pub(crate) fn put(conn: &Connection, cid: &str, bytes: &[u8]) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    write_body_in(&tx, cid, bytes)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn delete_body(conn: &Connection, cid: &str) -> Result<()> {
    conn.execute("DELETE FROM blobs WHERE cid = ?1", [cid])?;
    Ok(())
}

/// Queue the body of every live message that doesn't have one yet.
///
/// Priority is the position in the list the doc asks for: Inbox first, then
/// the other standard folders, then custom folders, Junk and Trash last;
/// within a folder newest `delivered_at` first.
pub(crate) fn enqueue(state: &Connection, blobs_db: &Connection) -> Result<usize> {
    let mut existing = HashSet::new();
    {
        let mut stmt = blobs_db.prepare("SELECT cid FROM blobs")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            existing.insert(row?);
        }
    }

    let mut rows = Vec::new();
    let mut valid = HashSet::new();
    {
        let mut stmt = state.prepare(
            "SELECT m.blob_cid, m.delivered_at,
                    (SELECT MIN(CASE
                         WHEN f.role = 'inbox' THEN 0
                         WHEN f.role IN ('junk', 'trash') THEN 3
                         WHEN f.role IS NOT NULL THEN 1
                         ELSE 2 END)
                       FROM message_folders mf
                       JOIN folders f ON f.folder_id = mf.folder_id
                      WHERE mf.logical_id = m.logical_id AND f.live = 1)
               FROM messages m
              WHERE m.live = 1",
        )?;
        let query = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?;
        for row in query {
            let (cid, delivered_at, rank) = row?;
            valid.insert(cid.clone());
            if existing.contains(&cid) {
                continue;
            }
            rows.push((cid, delivered_at, rank.unwrap_or(4)));
        }
    }

    // One body may serve several versions or folders: keep the best place in
    // the list for it.
    let mut best: HashMap<String, (i64, Option<String>)> = HashMap::new();
    for (cid, delivered_at, rank) in rows {
        match best.entry(cid) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert((rank, delivered_at));
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                let current = slot.get();
                if rank < current.0 || (rank == current.0 && delivered_at > current.1) {
                    slot.insert((rank, delivered_at));
                }
            }
        }
    }
    let mut ordered: Vec<(String, i64, Option<String>)> = best
        .into_iter()
        .map(|(cid, (rank, delivered_at))| (cid, rank, delivered_at))
        .collect();
    ordered.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| {
                b.2.clone()
                    .unwrap_or_default()
                    .cmp(&a.2.clone().unwrap_or_default())
            })
            .then_with(|| a.0.cmp(&b.0))
    });

    let tx = blobs_db.unchecked_transaction()?;
    // A body that is already here never needs fetching, even if an earlier
    // crash left it on the queue.
    tx.execute("DELETE FROM queue WHERE cid IN (SELECT cid FROM blobs)", [])?;
    // A message that a later sync deleted no longer needs its body either.
    {
        let mut queued = Vec::new();
        {
            let mut stmt = tx.prepare("SELECT cid FROM queue")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for row in rows {
                queued.push(row?);
            }
        }
        for cid in queued {
            if !valid.contains(&cid) {
                tx.execute("DELETE FROM queue WHERE cid = ?1", [cid])?;
            }
        }
    }
    let mut inserted = 0;
    for (position, (cid, rank, _)) in ordered.iter().enumerate() {
        // Rank dominates the position so a later enqueue (a new message)
        // cannot put an Archive body ahead of an Inbox one.
        let priority = rank * PRIORITY_STRIDE + position as i64;
        inserted += tx.execute(
            "INSERT OR IGNORE INTO queue (cid, priority) VALUES (?1, ?2)",
            params![cid, priority],
        )?;
    }
    tx.commit()?;
    Ok(inserted)
}

/// The next downloads to run, available now, in priority order.
pub(crate) fn next_batch(blobs_db: &Connection, limit: usize) -> Result<Vec<crate::Queued>> {
    let mut stmt = blobs_db.prepare(
        "SELECT cid, priority, attempts FROM queue
          WHERE next_try IS NULL OR julianday(next_try) <= julianday(?1)
          ORDER BY priority ASC, COALESCE(julianday(next_try), 0) ASC, cid ASC
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![now(), limit as i64], |row| {
        Ok(crate::Queued {
            cid: row.get(0)?,
            priority: row.get(1)?,
            attempts: row.get(2)?,
        })
    })?;
    let mut batch = Vec::new();
    for row in rows {
        batch.push(row?);
    }
    Ok(batch)
}

/// Record a failed download and back off. `reason` is a status or short
/// description, never body content.
pub(crate) fn failed(blobs_db: &Connection, cid: &str, reason: &str) -> Result<()> {
    let attempts: Option<i64> = blobs_db
        .query_row("SELECT attempts FROM queue WHERE cid = ?1", [cid], |row| {
            row.get(0)
        })
        .optional()?;
    let Some(attempts) = attempts else {
        return Ok(());
    };
    let attempts = attempts.saturating_add(1);
    let shift = u32::try_from(attempts.min(10)).unwrap_or(10);
    let seconds = RETRY_BASE_SECONDS
        .saturating_mul(1i64 << shift)
        .min(RETRY_MAX_SECONDS);
    let next_try = Timestamp::from_second(Timestamp::now().as_second() + seconds)
        .map(|at| at.to_string())
        .unwrap_or_else(|_| now());
    let reason = sanitize(reason);
    blobs_db.execute(
        "UPDATE queue SET attempts = ?1, next_try = ?2, last_error = ?3 WHERE cid = ?4",
        params![attempts, next_try, reason, cid],
    )?;
    Ok(())
}

fn sanitize(reason: &str) -> String {
    reason
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

/// Validate and store a body, fill the message's header columns and take it
/// off the queue.
pub(crate) fn store(
    state: &Connection,
    blobs_db: &Connection,
    did: &str,
    cid: &str,
    bytes: &[u8],
) -> Result<()> {
    let messages = messages_for(state, cid)?;
    for message in &messages {
        validate::message_bytes(did, message, bytes)?;
    }

    // The body and its queue row live in the same file, so they are one
    // transaction.
    let body_tx = blobs_db.unchecked_transaction()?;
    write_body_in(&body_tx, cid, bytes)?;
    body_tx.execute("DELETE FROM queue WHERE cid = ?1", [cid])?;
    body_tx.commit()?;

    let body = derive::parse_body(bytes);
    let summary = &body.summary;
    let state_tx = state.unchecked_transaction()?;
    state_tx.execute(
        "UPDATE messages SET
           from_name = ?1, from_addr = ?2, subject_line = ?3, snippet = ?4,
           sent_at = ?5, has_attachments = ?6,
           body_indexed = CASE WHEN live = 1 THEN 1 ELSE 0 END
         WHERE blob_cid = ?7",
        params![
            summary.from_name,
            summary.from_addr,
            summary.subject,
            summary.snippet,
            summary.sent_at,
            summary.has_attachments as i64,
            cid
        ],
    )?;
    {
        let mut stmt =
            state_tx.prepare("SELECT logical_id, live FROM messages WHERE blob_cid = ?1")?;
        let rows = stmt.query_map([cid], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
        })?;
        for row in rows {
            let (logical_id, live) = row?;
            if live {
                crate::search::upsert_index(&state_tx, &logical_id, &body.index)?;
            } else {
                crate::search::remove_index(&state_tx, &logical_id)?;
            }
        }
    }
    if let Err(error) = state_tx.commit() {
        // Leave neither a body without headers nor a fetched body on the
        // queue. Both are best effort: the caller still gets the error.
        let _ = delete_body(blobs_db, cid);
        let _ = blobs_db.execute(
            "INSERT OR IGNORE INTO queue (cid, priority) VALUES (?1, 0)",
            [cid],
        );
        return Err(error.into());
    }
    Ok(())
}

/// The message records naming this body; a body nobody names is refused.
fn messages_for(state: &Connection, cid: &str) -> Result<Vec<Message>> {
    let mut rkeys = Vec::new();
    {
        let mut stmt =
            state.prepare("SELECT DISTINCT version_rkey FROM messages WHERE blob_cid = ?1")?;
        let rows = stmt.query_map([cid], |row| row.get::<_, String>(0))?;
        for row in rows {
            rkeys.push(row?);
        }
    }
    if rkeys.is_empty() {
        return Err(Error::Invalid(comail::Invalid::new(
            "no message names this body",
        )));
    }
    let mut messages = Vec::new();
    for rkey in rkeys {
        let message = derive::message_record(state, &rkey)?.ok_or_else(|| {
            Error::Invalid(comail::Invalid::new(
                "the message record for this body is missing",
            ))
        })?;
        messages.push(message);
    }
    Ok(messages)
}
