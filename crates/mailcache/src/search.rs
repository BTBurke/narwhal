//! The full-text index and search over the local store.
//!
//! `message_text` holds the searchable text of each live message: its sender,
//! recipients (To and Cc), subject and body text. `message_fts` is an external
//! content FTS5 index over that table (kept in sync by triggers), and
//! `message_addresses` records the people each message names for `from:`/`to:`
//! completion. The query language is parsed by [`crate::query`].

use std::time::Instant;

use mailbody::{Reader, ReaderBody};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params, params_from_iter};
use tracing::debug;

use crate::derive;
use crate::error::Result;
use crate::query::{Query, TextField, TextTerm};

/// One result page and the counts the UI shows beside it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResults {
    /// Matching live logical message ids, best first, at most the limit.
    pub ids: Vec<String>,
    /// The total number of matches before the limit.
    pub total: usize,
    /// Matches whose body has not been downloaded and indexed yet: they were
    /// searched by header only.
    pub header_only_matches: usize,
    /// For each id, a few words of its body around the matched terms, with
    /// each match between [`MATCH_START`] and [`MATCH_END`]. `None` when the
    /// query has no text terms, or the body has no match.
    pub snippets: Vec<Option<String>>,
}

/// Marks the start of a matched word in [`SearchResults::snippets`].
pub const MATCH_START: char = '\u{1}';
/// Marks the end of a matched word in [`SearchResults::snippets`].
pub const MATCH_END: char = '\u{2}';

/// A known sender or recipient, for `from:`/`to:` completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressSuggestion {
    pub address: String,
    /// A display name seen with the address, when there was one.
    pub name: Option<String>,
    /// How many live messages name this address (sender or recipient).
    pub count: usize,
}

/// The searchable text extracted from one message body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct IndexFields {
    pub sender: String,
    pub recipients: String,
    pub subject: String,
    pub body: String,
    /// Lowercased addresses with an optional display name.
    pub addresses: Vec<(String, Option<String>)>,
}

impl IndexFields {
    /// What can be indexed before the body arrives: just the stored header
    /// columns (which today are empty until the body does).
    pub(crate) fn headers_only(
        from_name: Option<&str>,
        from_addr: Option<&str>,
        subject: Option<&str>,
    ) -> IndexFields {
        let mut addresses = Vec::new();
        if let Some(address) = from_addr.and_then(normalize_address) {
            let name = from_name
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            addresses.push((address, name));
        }
        IndexFields {
            sender: join_parts([from_name, from_addr]),
            recipients: String::new(),
            subject: subject.unwrap_or_default().to_owned(),
            body: String::new(),
            addresses,
        }
    }
}

/// Extract the searchable fields from a parsed message and its reader view.
pub(crate) fn fields_from_message(message: &mailbody::Message, reader: &Reader) -> IndexFields {
    let (from_name, from_addr) = message.from();
    let sender = join_parts([from_name.as_deref(), Some(from_addr.as_str())]);

    let mut recipients = String::new();
    let mut addresses: Vec<(String, Option<String>)> = Vec::new();
    let mut add_address = |name: Option<&str>, raw: &str| {
        let Some(address) = normalize_address(raw) else {
            return;
        };
        let name = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        if let Some((_, stored_name)) = addresses.iter_mut().find(|(stored, _)| *stored == address)
        {
            if stored_name.is_none() {
                *stored_name = name;
            }
        } else {
            addresses.push((address, name));
        }
    };

    add_address(from_name.as_deref(), &from_addr);
    for (name, address) in message.to() {
        push_piece(&mut recipients, name.as_deref());
        push_piece(&mut recipients, Some(address.as_str()));
        add_address(name.as_deref(), &address);
    }
    if let Some(cc) = message.headers().text("cc") {
        for piece in crate::owner::split_addresses(&cc) {
            let (name, address) = mailbody::mime::parse_address(&piece);
            push_piece(&mut recipients, name.as_deref());
            push_piece(&mut recipients, Some(address.as_str()));
            add_address(name.as_deref(), &address);
        }
    }

    let body = match &reader.body {
        ReaderBody::Plain(text) | ReaderBody::Markdown(text) => text.clone(),
        ReaderBody::Empty => String::new(),
    };

    IndexFields {
        sender,
        recipients,
        subject: message.subject(),
        body,
        addresses,
    }
}

fn join_parts<'a>(parts: impl IntoIterator<Item = Option<&'a str>>) -> String {
    let mut out = String::new();
    for part in parts.into_iter().flatten() {
        push_piece(&mut out, Some(part));
    }
    out
}

fn push_piece(out: &mut String, piece: Option<&str>) {
    let Some(piece) = piece.map(str::trim).filter(|piece| !piece.is_empty()) else {
        return;
    };
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(piece);
}

fn normalize_address(raw: &str) -> Option<String> {
    let address = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_lowercase();
    let (local, domain) = address.split_once('@')?;
    (!local.is_empty() && !domain.is_empty()).then_some(address)
}

/// Backfill the search index from a store that already has messages and
/// bodies. Used when migrating `state.sqlite` to schema 3.
pub(crate) fn backfill(state: &Connection, blobs: &Connection) -> Result<()> {
    let started = Instant::now();
    state.execute("DELETE FROM message_text", [])?;
    state.execute("DELETE FROM message_addresses", [])?;

    struct BackfillRow {
        logical_id: String,
        from_name: Option<String>,
        from_addr: Option<String>,
        subject: Option<String>,
        cid: String,
        live: i64,
    }

    let rows: Vec<BackfillRow> = {
        let mut stmt = state.prepare(
            "SELECT logical_id, from_name, from_addr, subject_line, blob_cid, live
               FROM messages",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(BackfillRow {
                logical_id: row.get(0)?,
                from_name: row.get(1)?,
                from_addr: row.get(2)?,
                subject: row.get(3)?,
                cid: row.get(4)?,
                live: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        out
    };

    let mut indexed_bodies = 0usize;
    for BackfillRow {
        logical_id,
        from_name,
        from_addr,
        subject,
        cid,
        live,
    } in rows
    {
        if live == 0 {
            state.execute(
                "UPDATE messages SET body_indexed = 0 WHERE logical_id = ?1",
                [&logical_id],
            )?;
            continue;
        }
        let body = crate::blobs::read_body(blobs, &cid)?;
        if let Some(raw) = body {
            let parsed = derive::parse_body(&raw);
            upsert_index(state, &logical_id, &parsed.index)?;
            state.execute(
                "UPDATE messages SET body_indexed = 1 WHERE logical_id = ?1",
                [&logical_id],
            )?;
            indexed_bodies += 1;
        } else {
            let fields = IndexFields::headers_only(
                from_name.as_deref(),
                from_addr.as_deref(),
                subject.as_deref(),
            );
            upsert_index(state, &logical_id, &fields)?;
            state.execute(
                "UPDATE messages SET body_indexed = 0 WHERE logical_id = ?1",
                [&logical_id],
            )?;
        }
    }
    debug!(
        messages = indexed_bodies,
        ms = started.elapsed().as_millis() as u64,
        "search backfill"
    );
    Ok(())
}

/// Insert or replace one message's searchable text and addresses. The FTS
/// triggers keep `message_fts` in step with `message_text`.
pub(crate) fn upsert_index(
    conn: &Connection,
    logical_id: &str,
    fields: &IndexFields,
) -> Result<()> {
    conn.execute(
        "INSERT INTO message_text (logical_id, sender, recipients, subject, body)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(logical_id) DO UPDATE SET
           sender = excluded.sender,
           recipients = excluded.recipients,
           subject = excluded.subject,
           body = excluded.body",
        params![
            logical_id,
            fields.sender,
            fields.recipients,
            fields.subject,
            fields.body
        ],
    )?;
    conn.execute(
        "DELETE FROM message_addresses WHERE logical_id = ?1",
        [logical_id],
    )?;
    if !fields.addresses.is_empty() {
        let mut insert = conn.prepare(
            "INSERT OR REPLACE INTO message_addresses (logical_id, address, name)
             VALUES (?1, ?2, ?3)",
        )?;
        for (address, name) in &fields.addresses {
            insert.execute(params![logical_id, address, name])?;
        }
    }
    Ok(())
}

/// Remove a message from the index (tombstoned or no longer live).
pub(crate) fn remove_index(conn: &Connection, logical_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM message_text WHERE logical_id = ?1",
        [logical_id],
    )?;
    conn.execute(
        "DELETE FROM message_addresses WHERE logical_id = ?1",
        [logical_id],
    )?;
    Ok(())
}

/// Run `query` against the live messages, best match first.
pub(crate) fn search(conn: &Connection, query: &Query, limit: usize) -> Result<SearchResults> {
    let started = Instant::now();
    let (positive, negative): (Vec<&TextTerm>, Vec<&TextTerm>) =
        query.terms.iter().partition(|term| !term.negated);

    let mut conditions: Vec<String> = vec!["m.live = 1".to_owned()];
    let mut values: Vec<SqlValue> = Vec::new();

    let (from, uses_fts) = if !positive.is_empty() {
        let mut expr = join_atoms(&positive, " AND ");
        if !negative.is_empty() {
            expr = format!("({expr}) NOT ({})", join_atoms(&negative, " OR "));
        }
        let mark = bind(&mut values, SqlValue::Text(expr));
        conditions.push(format!("message_fts MATCH {mark}"));
        (
            "message_fts
             JOIN message_text t ON t.id = message_fts.rowid
             JOIN messages m ON m.logical_id = t.logical_id",
            true,
        )
    } else if !negative.is_empty() {
        let expr = join_atoms(&negative, " OR ");
        let mark = bind(&mut values, SqlValue::Text(expr));
        conditions.push(format!(
            "m.logical_id NOT IN (
               SELECT t.logical_id FROM message_fts
               JOIN message_text t ON t.id = message_fts.rowid
               WHERE message_fts MATCH {mark}
             )"
        ));
        ("messages m", false)
    } else {
        ("messages m", false)
    };

    let filters = &query.filters;
    if filters.has_attachment {
        conditions.push("m.has_attachments = 1".to_owned());
    }
    if filters.is_unread {
        conditions.push("instr(m.keywords, '\"$seen\"') = 0".to_owned());
    }
    if filters.is_read {
        conditions.push("instr(m.keywords, '\"$seen\"') > 0".to_owned());
    }
    if filters.is_flagged {
        conditions.push("instr(m.keywords, '\"$flagged\"') > 0".to_owned());
    }
    for folder in &filters.folders {
        let folder_ids = resolve_folders(conn, folder)?;
        if folder_ids.is_empty() {
            conditions.push("0".to_owned());
        } else {
            let mut marks = Vec::with_capacity(folder_ids.len());
            for folder_id in folder_ids {
                marks.push(bind(&mut values, SqlValue::Text(folder_id)));
            }
            conditions.push(format!(
                "EXISTS (
                   SELECT 1 FROM message_folders mf
                   WHERE mf.logical_id = m.logical_id
                     AND mf.folder_id IN ({})
                 )",
                marks.join(",")
            ));
        }
    }
    for folder in &filters.exclude_folders {
        let folder_ids = resolve_folders(conn, folder)?;
        if folder_ids.is_empty() {
            continue;
        }
        let mut marks = Vec::with_capacity(folder_ids.len());
        for folder_id in folder_ids {
            marks.push(bind(&mut values, SqlValue::Text(folder_id)));
        }
        conditions.push(format!(
            "NOT EXISTS (
               SELECT 1 FROM message_folders mf
               WHERE mf.logical_id = m.logical_id
                 AND mf.folder_id IN ({})
             )",
            marks.join(",")
        ));
    }
    if let Some(before) = &filters.before {
        let mark = bind(&mut values, SqlValue::Text(before.clone()));
        conditions.push(format!(
            "date(COALESCE(m.sent_at, m.delivered_at)) < {mark}"
        ));
    }
    if let Some(after) = &filters.after {
        let mark = bind(&mut values, SqlValue::Text(after.clone()));
        conditions.push(format!(
            "date(COALESCE(m.sent_at, m.delivered_at)) > {mark}"
        ));
    }

    let limit_param = limit.min(i64::MAX as usize) as i64;
    let order = if uses_fts {
        "bm25(message_fts) ASC, COALESCE(m.sent_at, m.delivered_at) DESC, m.logical_id ASC"
    } else {
        "COALESCE(m.sent_at, m.delivered_at) DESC, m.logical_id ASC"
    };
    let where_clause = conditions.join(" AND ");
    let count_sql = format!(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN m.body_indexed = 0 THEN 1 ELSE 0 END), 0)
           FROM {from}
          WHERE {where_clause}"
    );
    let mut count_stmt = conn.prepare(&count_sql)?;
    let (total, header_only): (i64, i64) = count_stmt
        .query_row(params_from_iter(values.iter()), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    drop(count_stmt);

    let mut results = SearchResults {
        ids: Vec::new(),
        total: total.max(0) as usize,
        header_only_matches: header_only.max(0) as usize,
        snippets: Vec::new(),
    };
    if limit > 0 && results.total > 0 {
        // The body column (3) around the matches; a body with no match
        // gives its first words unmarked, which the app shows as None.
        let snippet = if uses_fts {
            "snippet(message_fts, 3, char(1), char(2), '…', 16)"
        } else {
            "NULL"
        };
        let ids_sql = format!(
            "SELECT m.logical_id, {snippet}
               FROM {from}
              WHERE {where_clause}
              ORDER BY {order}
              LIMIT ?{}",
            values.len() + 1
        );
        let mut id_values = values.clone();
        id_values.push(SqlValue::Integer(limit_param));
        let mut stmt = conn.prepare(&ids_sql)?;
        let rows = stmt.query_map(params_from_iter(id_values.iter()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        for row in rows {
            let (id, snippet) = row?;
            results.ids.push(id);
            results
                .snippets
                .push(snippet.filter(|text| text.contains(MATCH_START)));
        }
    }
    debug!(
        results = results.ids.len(),
        total = results.total,
        header_only = results.header_only_matches,
        ms = started.elapsed().as_millis() as u64,
        "search"
    );
    Ok(results)
}

/// Suggest known senders and recipients whose address (or display name)
/// starts with `prefix`, most frequent first.
pub(crate) fn suggest_addresses(
    conn: &Connection,
    prefix: &str,
    limit: usize,
) -> Result<Vec<AddressSuggestion>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let prefix = prefix.trim().to_lowercase();
    let pattern = format!("{}%", escape_like(&prefix));
    let mut stmt = conn.prepare(
        "SELECT ma.address, MAX(COALESCE(ma.name, '')), COUNT(*)
           FROM message_addresses ma
           JOIN messages m ON m.logical_id = ma.logical_id AND m.live = 1
          WHERE ma.address LIKE ?1 ESCAPE '\\'
             OR lower(COALESCE(ma.name, '')) LIKE ?1 ESCAPE '\\'
          GROUP BY ma.address
          ORDER BY COUNT(*) DESC, ma.address ASC
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(
        params![pattern, limit.min(i64::MAX as usize) as i64],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        },
    )?;
    let mut suggestions = Vec::new();
    for row in rows {
        let (address, name, count) = row?;
        suggestions.push(AddressSuggestion {
            address,
            name: (!name.is_empty()).then_some(name),
            count: count.max(0) as usize,
        });
    }
    Ok(suggestions)
}

fn join_atoms(terms: &[&TextTerm], joiner: &str) -> String {
    terms
        .iter()
        .map(|term| format!("({})", fts_atom(term)))
        .collect::<Vec<_>>()
        .join(joiner)
}

/// Turn one term into an FTS5 expression. Every user string is inside a
/// double-quoted FTS5 string (with `"` doubled), so FTS5 syntax characters in
/// user input are never interpreted.
fn fts_atom(term: &TextTerm) -> String {
    let escaped = term.text.replace('"', "\"\"");
    let column = match term.field {
        Some(TextField::From) => Some("sender"),
        Some(TextField::To) => Some("recipients"),
        Some(TextField::Subject) => Some("subject"),
        None => None,
    };
    let mut out = match column {
        Some(column) => format!("{column} : \"{escaped}\""),
        None => format!("\"{escaped}\""),
    };
    if term.prefix && !term.phrase {
        out.push('*');
    }
    out
}

fn bind(values: &mut Vec<SqlValue>, value: SqlValue) -> String {
    values.push(value);
    format!("?{}", values.len())
}

fn resolve_folders(conn: &Connection, wanted: &str) -> Result<Vec<String>> {
    let wanted = wanted.trim().trim_matches('/').to_lowercase();
    let mut stmt = conn.prepare("SELECT folder_id, name, role FROM folders WHERE live = 1")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (folder_id, name, role) = row?;
        let name_matches = name.to_lowercase() == wanted;
        let role_matches = role.is_some_and(|role| role.to_lowercase() == wanted);
        if name_matches || role_matches {
            out.push(folder_id);
        }
    }
    Ok(out)
}

fn escape_like(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use fixtures::{Contact, MailboxRole, Message};

    fn contact_parts(contact: &Contact) -> (String, String) {
        (contact.name.clone(), contact.email.clone())
    }

    fn addresses_for(message: &Message, contacts: &[Contact]) -> Vec<(String, Option<String>)> {
        let mut ids = Vec::new();
        ids.push(message.from);
        ids.extend(message.to.iter().copied());
        ids.extend(message.cc.iter().copied());
        let mut out: Vec<(String, Option<String>)> = Vec::new();
        for id in ids {
            let contact = &contacts[id.0 as usize];
            let Some(address) = normalize_address(&contact.email) else {
                continue;
            };
            let name = Some(contact.name.clone());
            if let Some((_, stored)) = out.iter_mut().find(|(stored, _)| *stored == address) {
                if stored.is_none() {
                    *stored = name;
                }
            } else {
                out.push((address, name));
            }
        }
        out
    }

    /// A timing test on the 50k-message synthetic corpus. The bound is generous
    /// (debug build, cold cache) but catches a query that scans every body.
    #[test]
    fn search_is_fast_on_a_50k_message_store() {
        let store = fixtures::generate(&fixtures::GenerateOptions::default());
        let messages = store.messages();
        assert!(messages.len() >= 50_000, "fixture corpus too small");
        let dir = tempfile::tempdir().unwrap();
        let cache = crate::Cache::open(dir.path(), "did:plc:searchbench1234567890abcd").unwrap();

        let started = Instant::now();
        let tx = cache.state.unchecked_transaction().unwrap();
        for mailbox in store.mailboxes() {
            let role = mailbox.role.map(|role| match role {
                MailboxRole::Inbox => "inbox",
                MailboxRole::Drafts => "drafts",
                MailboxRole::Sent => "sent",
                MailboxRole::Archive => "archive",
                MailboxRole::Spam => "junk",
                MailboxRole::Trash => "trash",
            });
            tx.execute(
                "INSERT INTO folders (folder_id, name, role, live) VALUES (?1, ?2, ?3, 1)",
                params![format!("folder-{}", mailbox.id.0), mailbox.name, role],
            )
            .unwrap();
        }
        {
            let mut insert_message = tx
                .prepare(
                    "INSERT INTO messages (
                       logical_id, version_rkey, blob_cid, size, delivered_at, keywords, live, heads,
                       from_name, from_addr, subject_line, snippet, sent_at, has_attachments,
                       body_indexed
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, '[]', ?7, ?8, ?9, ?10, ?11, ?12, 1)",
                )
                .unwrap();
            let mut insert_folder = tx
                .prepare("INSERT INTO message_folders (logical_id, folder_id) VALUES (?1, ?2)")
                .unwrap();
            let contacts = store.contacts();
            for message in messages {
                let logical_id = format!("logical-{}", message.id.0);
                let from = contact_parts(&contacts[message.from.0 as usize]);
                let sender = format!("{} {}", from.0, from.1);
                let mut recipients = String::new();
                for id in message.to.iter().chain(message.cc.iter()) {
                    let (name, email) = contact_parts(&contacts[id.0 as usize]);
                    if !recipients.is_empty() {
                        recipients.push(' ');
                    }
                    recipients.push_str(&name);
                    recipients.push(' ');
                    recipients.push_str(&email);
                }
                let fields = IndexFields {
                    sender,
                    recipients,
                    subject: message.subject.clone(),
                    body: store.body(message.id),
                    addresses: addresses_for(message, contacts),
                };
                let mut keywords = Vec::new();
                if message.flags.seen {
                    keywords.push("\"$seen\"");
                }
                if message.flags.flagged {
                    keywords.push("\"$flagged\"");
                }
                let keywords = format!("[{}]", keywords.join(","));
                let at = message.received_at.to_string();
                insert_message
                    .execute(params![
                        logical_id,
                        format!("version-{}", message.id.0),
                        format!("cid-{}", message.id.0),
                        1000i64,
                        at,
                        keywords,
                        from.0,
                        from.1,
                        message.subject,
                        message.snippet,
                        message.received_at.to_string(),
                        !message.attachments.is_empty() as i64,
                    ])
                    .unwrap();
                insert_folder
                    .execute(params![logical_id, format!("folder-{}", message.mailbox.0)])
                    .unwrap();
                upsert_index(&tx, &logical_id, &fields).unwrap();
            }
        }
        tx.commit().unwrap();
        let build_ms = started.elapsed().as_millis() as u64;

        let queries = [
            "the",
            "in:Inbox is:unread garden",
            "from:digest has:attachment",
            "subject:roadmap after:2025-01-01",
            "invo",
        ];
        // Warm up the statement cache.
        let warm = Query::parse(queries[0]);
        cache.search(&warm.query, 50).unwrap();

        let mut slowest = Duration::ZERO;
        let mut total_time = Duration::ZERO;
        let mut result_count = 0usize;
        for input in queries {
            let started = Instant::now();
            let parsed = Query::parse(input);
            let results = cache.search(&parsed.query, 50).unwrap();
            let elapsed = started.elapsed();
            assert!(results.ids.len() <= 50);
            assert!(results.header_only_matches <= results.total);
            result_count += results.total;
            slowest = slowest.max(elapsed);
            total_time += elapsed;
        }
        eprintln!(
            "indexed {} messages in {build_ms} ms; {} queries in {} ms, slowest {} ms, {} total hits",
            messages.len(),
            queries.len(),
            total_time.as_millis(),
            slowest.as_millis(),
            result_count,
        );
        let _ = result_count;
        assert!(
            total_time < Duration::from_secs(5),
            "five searches took {total_time:?} (slowest {slowest:?})"
        );
        assert!(
            slowest < Duration::from_secs(2),
            "a single search took {slowest:?}"
        );
    }
}
