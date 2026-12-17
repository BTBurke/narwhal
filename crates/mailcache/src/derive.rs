//! Turning `records` into the tables the app reads: folders, messages, their
//! folders, the header summaries and the reducer's problems.
//!
//! [`Mailbox::reduce`] is the only reduction here. A full rebuild feeds it
//! every record; an incremental sync feeds it the touched messages' records
//! plus every folder record (`docs/local-store.md`, "Reducing incrementally").
//! Header columns come from bodies that are already in `blobs.sqlite`, so a
//! rebuild and an incremental update derive the same rows.

use std::collections::BTreeSet;

use comail::intent::Change;
use comail::records::Message;
use comail::reduce::{MessageState, Problem};
use comail::{Entry, Mailbox, Record, Role, ids};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::Value;
use tracing::debug;

use crate::blobs;
use crate::error::{Error, Result};
use crate::{meta, search};

/// The logical message id or folder id a record belongs to; `None` for records
/// a mailbox's reduced state doesn't use (submissions, unknown collections).
pub(crate) fn record_subject(record: &Record) -> Option<String> {
    match record {
        Record::Message(m) => Some(m.logical_message_id.clone()),
        Record::MessageRevision(r) => Some(r.logical_message_id.clone()),
        Record::MessageOperation(o) => Some(o.logical_message_id.clone()),
        Record::FolderRevision(r) => Some(r.folder_id.clone()),
        Record::FolderOperation(o) => Some(o.folder_id.clone()),
        _ => None,
    }
}

pub(crate) fn is_folder_collection(collection: &str) -> bool {
    matches!(
        collection,
        comail::records::collection::FOLDER_REVISION
            | comail::records::collection::FOLDER_OPERATION
    )
}

/// Which logic builds the derived tables. Raise it when a change here, in
/// `comail::reduce` or in what `mailbody` reads from a message makes the rows
/// of an existing store wrong: the next open then rebuilds them.
pub(crate) const DERIVED_VERSION: i64 = 1;

/// Whether other logic than this build's made the derived tables.
pub(crate) fn is_stale(conn: &Connection) -> Result<bool> {
    let built = meta::get(conn, meta::DERIVED_VERSION)?;
    Ok(built.as_deref() != Some(DERIVED_VERSION.to_string().as_str()))
}

/// Drop the derived tables and rebuild them from every stored record.
pub(crate) fn rebuild_all(conn: &Connection, blobs_db: &Connection, did: &str) -> Result<()> {
    let entries = load_all(conn)?;
    replace_all(conn, blobs_db, did, entries)?;
    meta::set(conn, meta::DERIVED_VERSION, &DERIVED_VERSION.to_string())
}

/// Rebuild the rows of `subjects` (message logical ids and folder ids) and the
/// problems of `rkeys`, leaving other messages alone.
pub(crate) fn rebuild_subset(
    conn: &Connection,
    blobs_db: &Connection,
    did: &str,
    subjects: &BTreeSet<String>,
    rkeys: &BTreeSet<String>,
) -> Result<()> {
    let entries = load_selected(conn, subjects, rkeys)?;
    let covered = covered_subjects(did, &entries, subjects);
    let mailbox = Mailbox::reduce(did, entries);
    replace_folders(conn, &mailbox)?;
    for subject in subjects {
        delete_message(conn, subject)?;
        if let Some(state) = mailbox.messages.get(subject) {
            let state = apply_pending(conn, state)?;
            let version = version_of(&mailbox, &state)?;
            insert_message(conn, blobs_db, &state, version)?;
        }
    }
    // Problems are per subject; regenerate the ones this reduction can see and
    // leave every other subject's rows as they were.
    let mut covered = covered;
    covered.extend(mailbox.folders.keys().cloned());
    covered.extend(
        mailbox
            .problems
            .iter()
            .map(|problem| problem.subject.clone()),
    );
    for subject in &covered {
        delete_problems(conn, subject)?;
    }
    insert_problems(conn, &mailbox.problems, &covered)
}

fn replace_all(
    conn: &Connection,
    blobs_db: &Connection,
    did: &str,
    entries: Vec<Entry>,
) -> Result<()> {
    let mailbox = Mailbox::reduce(did, entries);
    conn.execute("DELETE FROM folders", [])?;
    conn.execute("DELETE FROM messages", [])?;
    conn.execute("DELETE FROM message_folders", [])?;
    conn.execute("DELETE FROM problems", [])?;
    conn.execute("DELETE FROM message_text", [])?;
    conn.execute("DELETE FROM message_addresses", [])?;
    replace_folders(conn, &mailbox)?;
    for state in mailbox.messages.values() {
        let state = apply_pending(conn, state)?;
        let version = version_of(&mailbox, &state)?;
        insert_message(conn, blobs_db, &state, version)?;
    }
    let covered: BTreeSet<String> = mailbox
        .problems
        .iter()
        .map(|problem| problem.subject.clone())
        .collect();
    insert_problems(conn, &mailbox.problems, &covered)
}

/// Apply every pending intent for `state`'s message, oldest first.
///
/// This is the rebase: the derived tables always show confirmed state with
/// our still-pending intents on top (`docs/local-store.md`, "Writing").
pub(crate) fn apply_pending(conn: &Connection, state: &MessageState) -> Result<MessageState> {
    let mut stmt = conn.prepare("SELECT change FROM pending WHERE logical_id = ?1 ORDER BY id")?;
    let rows = stmt.query_map([&state.logical_message_id], |row| row.get::<_, String>(0))?;
    let mut state = state.clone();
    for row in rows {
        let change: Change = serde_json::from_str(&row?).map_err(|_| {
            Error::Recovery(format!(
                "{}: a pending intent is not JSON",
                state.logical_message_id
            ))
        })?;
        apply_change(&mut state, &change);
    }
    Ok(state)
}

/// One intent applied to a state the way comail's reducer would apply it: a
/// field it carries is overwritten, a keyword is set or cleared, a tombstone
/// sticks. A message already tombstoned in confirmed state takes nothing.
pub(crate) fn apply_change(state: &mut MessageState, change: &Change) {
    if state.tombstone {
        return;
    }
    if let Some(ids) = &change.mailbox_ids {
        state.mailbox_ids.clone_from(ids);
        state.mailbox_ids.sort();
        state.mailbox_ids.dedup();
    }
    for (name, present) in &change.keywords {
        state.keywords.retain(|keyword| keyword != name);
        if *present {
            state.keywords.push(name.clone());
        }
    }
    state.keywords.sort();
    if let Some(pending) = change.delete_pending {
        state.delete_pending = pending;
    }
    if let Some(version) = &change.version {
        state.version.clone_from(version);
    }
    if change.tombstone {
        state.tombstone = true;
        state.delete_pending = false;
    }
}

/// Drop the intents the listed operation ids confirm. The caller re-derives
/// the touched messages in the same transaction, so the view never shows a
/// confirmed change twice nor falls back to the old state in between.
pub(crate) fn confirm_pending(conn: &Connection, operation_ids: &BTreeSet<String>) -> Result<()> {
    for operation_id in operation_ids {
        conn.execute(
            "DELETE FROM pending WHERE operation_id = ?1",
            [operation_id],
        )?;
        debug!(op = %operation_id, "pending intent confirmed");
    }
    Ok(())
}

/// One message's confirmed state, with no pending intent applied: what a write
/// is built on.
pub(crate) fn confirmed_state(
    conn: &Connection,
    did: &str,
    logical_id: &str,
) -> Result<Option<MessageState>> {
    let subjects = BTreeSet::from([logical_id.to_owned()]);
    let entries = load_selected(conn, &subjects, &BTreeSet::new())?;
    let mailbox = Mailbox::reduce(did, entries);
    Ok(mailbox.messages.get(logical_id).cloned())
}

fn replace_folders(conn: &Connection, mailbox: &Mailbox) -> Result<()> {
    conn.execute("DELETE FROM folders", [])?;
    for folder in mailbox.folders.values() {
        conn.execute(
            "INSERT INTO folders (folder_id, name, role, live) VALUES (?1, ?2, ?3, ?4)",
            params![
                folder.folder_id,
                folder.name,
                folder.role.map(Role::as_str),
                !folder.tombstone as i64
            ],
        )?;
    }
    Ok(())
}

fn version_of<'a>(mailbox: &'a Mailbox, state: &MessageState) -> Result<&'a Message> {
    mailbox.versions.get(&state.version).ok_or_else(|| {
        Error::Recovery(format!(
            "the reduced message {} names a version that is not among its records",
            state.logical_message_id
        ))
    })
}

fn insert_message(
    conn: &Connection,
    blobs_db: &Connection,
    state: &MessageState,
    version: &Message,
) -> Result<()> {
    let cid = &version.raw.link.cid;
    let body = body_info(blobs_db, cid)?;
    let has_body = body.is_some();
    let (summary, index) = match body {
        Some(body) => (Some(body.summary), Some(body.index)),
        None => (None, None),
    };
    let (from_name, from_addr, subject, snippet, sent_at, has_attachments) = match summary {
        Some(summary) => (
            summary.from_name,
            summary.from_addr,
            summary.subject,
            summary.snippet,
            summary.sent_at,
            Some(summary.has_attachments),
        ),
        None => (None, None, None, None, None, None),
    };
    let keywords = serde_json::to_string(&state.keywords)?;
    let heads = serde_json::to_string(&state.heads)?;
    let body_indexed = !state.tombstone && has_body;
    let index = match index {
        Some(index) => index,
        None => search::IndexFields::headers_only(
            from_name.as_deref(),
            from_addr.as_deref(),
            subject.as_deref(),
        ),
    };
    conn.execute(
        "INSERT OR REPLACE INTO messages (
           logical_id, version_rkey, blob_cid, size, delivered_at, keywords, live, heads,
           from_name, from_addr, subject_line, snippet, sent_at, has_attachments, body_indexed
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            state.logical_message_id,
            state.version,
            cid,
            version.size as i64,
            version.delivered_at,
            keywords,
            !state.tombstone as i64,
            heads,
            from_name,
            from_addr,
            subject,
            snippet,
            sent_at,
            has_attachments.map(|yes| yes as i64),
            body_indexed as i64,
        ],
    )?;
    for folder_id in &state.mailbox_ids {
        conn.execute(
            "INSERT OR REPLACE INTO message_folders (logical_id, folder_id) VALUES (?1, ?2)",
            params![state.logical_message_id, folder_id],
        )?;
    }
    if state.tombstone {
        search::remove_index(conn, &state.logical_message_id)?;
    } else {
        search::upsert_index(conn, &state.logical_message_id, &index)?;
    }
    Ok(())
}

fn delete_message(conn: &Connection, logical_id: &str) -> Result<()> {
    conn.execute("DELETE FROM messages WHERE logical_id = ?1", [logical_id])?;
    conn.execute(
        "DELETE FROM message_folders WHERE logical_id = ?1",
        [logical_id],
    )?;
    search::remove_index(conn, logical_id)?;
    Ok(())
}

fn delete_problems(conn: &Connection, subject: &str) -> Result<()> {
    conn.execute("DELETE FROM problems WHERE subject = ?1", [subject])?;
    Ok(())
}

fn insert_problems(conn: &Connection, problems: &[Problem], only: &BTreeSet<String>) -> Result<()> {
    for problem in problems {
        if !only.contains(&problem.subject) {
            continue;
        }
        conn.execute(
            "INSERT INTO problems (subject, error) VALUES (?1, ?2)",
            params![problem.subject, problem.error.to_string()],
        )?;
    }
    Ok(())
}

/// Every subject whose row this reduction may have changed: the records it
/// read (validation problems are keyed by rkey), the message ids asked for,
/// and every folder, since folders reduce as a set.
fn covered_subjects(did: &str, entries: &[Entry], subjects: &BTreeSet<String>) -> BTreeSet<String> {
    let mut covered: BTreeSet<String> = entries.iter().map(|entry| entry.rkey.clone()).collect();
    covered.extend(subjects.iter().cloned());
    for entry in entries {
        if let Some(subject) = record_subject(&entry.record)
            && is_folder_collection(entry.record.collection())
        {
            covered.insert(subject);
        }
    }
    for role in Role::ALL {
        covered.insert(ids::standard_folder_id(did, role));
    }
    covered
}

fn load_all(conn: &Connection) -> Result<Vec<Entry>> {
    let mut stmt =
        conn.prepare("SELECT collection, rkey, value FROM records ORDER BY collection, rkey")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    entries_from_rows(rows)
}

fn load_selected(
    conn: &Connection,
    subjects: &BTreeSet<String>,
    rkeys: &BTreeSet<String>,
) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();

    // Every folder record: a message's folders must be live, and both kinds of
    // reduction need the whole folder set.
    let mut stmt = conn.prepare(
        "SELECT collection, rkey, value FROM records
         WHERE collection IN (?1, ?2) ORDER BY collection, rkey",
    )?;
    let folder_rows = stmt.query_map(
        params![
            comail::records::collection::FOLDER_REVISION,
            comail::records::collection::FOLDER_OPERATION
        ],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    collect_entries(folder_rows, &mut entries, &mut seen)?;

    if !subjects.is_empty() {
        let placeholders = placeholders(subjects.len());
        let sql = format!(
            "SELECT collection, rkey, value FROM records WHERE subject IN ({placeholders}) \
             ORDER BY collection, rkey"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(subjects.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        collect_entries(rows, &mut entries, &mut seen)?;
    }

    if !rkeys.is_empty() {
        let placeholders = placeholders(rkeys.len());
        let sql = format!(
            "SELECT collection, rkey, value FROM records WHERE rkey IN ({placeholders}) \
             ORDER BY collection, rkey"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(rkeys.iter()), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        collect_entries(rows, &mut entries, &mut seen)?;
    }

    Ok(entries)
}

pub(crate) fn placeholders(count: usize) -> String {
    let mut out = String::with_capacity(count * 3);
    for index in 0..count {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format!("?{}", index + 1));
    }
    out
}

fn collect_entries(
    rows: impl Iterator<Item = rusqlite::Result<(String, String, String)>>,
    entries: &mut Vec<Entry>,
    seen: &mut BTreeSet<(String, String)>,
) -> Result<()> {
    for row in rows {
        let (collection, rkey, value) = row?;
        if !seen.insert((collection.clone(), rkey.clone())) {
            continue;
        }
        entries.push(decode_entry(&collection, rkey, &value)?);
    }
    Ok(())
}

fn entries_from_rows(
    rows: impl Iterator<Item = rusqlite::Result<(String, String, String)>>,
) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for row in rows {
        let (collection, rkey, value) = row?;
        entries.push(decode_entry(&collection, rkey, &value)?);
    }
    Ok(entries)
}

pub(crate) fn decode_entry(collection: &str, rkey: String, value: &str) -> Result<Entry> {
    let value: Value = serde_json::from_str(value).map_err(|_| {
        Error::Recovery(format!("{collection}/{rkey}: the stored value is not JSON"))
    })?;
    let record = Record::decode(collection, &value).map_err(|_| {
        Error::Recovery(format!(
            "{collection}/{rkey}: the stored value is not a record"
        ))
    })?;
    Ok(Entry { rkey, record })
}

/// The header columns a body gives the list. `None` fields mean "no such
/// header"; a present body always sets `has_attachments`.
pub(crate) struct HeaderSummary {
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub subject: Option<String>,
    pub snippet: Option<String>,
    pub sent_at: Option<String>,
    pub has_attachments: bool,
}

/// Everything indexing and the list need out of one body.
pub(crate) struct BodyInfo {
    pub summary: HeaderSummary,
    pub index: search::IndexFields,
}

fn body_info(blobs_db: &Connection, cid: &str) -> Result<Option<BodyInfo>> {
    let Some(raw) = blobs::read_body(blobs_db, cid)? else {
        return Ok(None);
    };
    Ok(Some(parse_body(&raw)))
}

pub(crate) fn parse_body(raw: &[u8]) -> BodyInfo {
    let message = mailbody::Message::parse(raw);
    let reader = mailbody::reader(&message);
    let (from_name, from_addr) = message.from();
    let subject = message.subject();
    let sent_at = message.date().map(|at| at.to_string());
    let has_attachments = !message.attachments().is_empty();
    let index = search::fields_from_message(&message, &reader);
    BodyInfo {
        summary: HeaderSummary {
            from_name,
            from_addr: Some(from_addr),
            subject: Some(subject),
            snippet: Some(reader.snippet),
            sent_at,
            has_attachments,
        },
        index,
    }
}

/// A message row as the list and the reader need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub logical_id: String,
    pub version_rkey: String,
    pub blob_cid: String,
    pub size: i64,
    pub delivered_at: Option<String>,
    pub keywords: Vec<String>,
    pub live: bool,
    pub heads: Vec<String>,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub subject_line: Option<String>,
    pub snippet: Option<String>,
    pub sent_at: Option<String>,
    pub has_attachments: Option<bool>,
}

pub(crate) const MESSAGE_COLUMNS: &str = "logical_id, version_rkey, blob_cid, size, delivered_at, \
     keywords, live, heads, from_name, from_addr, subject_line, snippet, sent_at, has_attachments";

pub(crate) fn row_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let keywords: String = row.get(5)?;
    let heads: String = row.get(7)?;
    // Stored by this module, so a parse failure is a corrupt row; callers map
    // it (the serde error does not carry the text).
    let keywords = serde_json::from_str(&keywords).unwrap_or_default();
    let heads = serde_json::from_str(&heads).unwrap_or_default();
    Ok(Row {
        logical_id: row.get(0)?,
        version_rkey: row.get(1)?,
        blob_cid: row.get(2)?,
        size: row.get(3)?,
        delivered_at: row.get(4)?,
        keywords,
        live: row.get::<_, i64>(6)? != 0,
        heads,
        from_name: row.get(8)?,
        from_addr: row.get(9)?,
        subject_line: row.get(10)?,
        snippet: row.get(11)?,
        sent_at: row.get(12)?,
        has_attachments: row.get::<_, Option<i64>>(13)?.map(|yes| yes != 0),
    })
}

/// The message record `blob_cid` belongs to, for `store_body`'s check.
pub(crate) fn message_record(conn: &Connection, rkey: &str) -> Result<Option<Message>> {
    let text: Option<String> = conn
        .query_row(
            "SELECT value FROM records WHERE collection = ?1 AND rkey = ?2",
            params![comail::records::collection::MESSAGE, rkey],
            |row| row.get(0),
        )
        .optional()?;
    let Some(text) = text else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| Error::Recovery(format!("{rkey}: the stored message is not JSON")))?;
    match Record::decode(comail::records::collection::MESSAGE, &value) {
        Ok(Record::Message(message)) => Ok(Some(message)),
        Ok(_) | Err(_) => Err(Error::Recovery(format!(
            "{rkey}: the stored message does not decode"
        ))),
    }
}
