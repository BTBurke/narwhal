mod support;

use std::collections::BTreeSet;

use comail::{BlobRef, Change, Entry, Record};
use mailcache::{Cache, Query, SearchResults, parse_query};
use support::{DID, entries_of, merge, reduce, snapshot};
use tempfile::TempDir;

#[allow(clippy::too_many_arguments)]
fn raw_message(
    seq: usize,
    from: &str,
    to: &str,
    cc: Option<&str>,
    subject: &str,
    date: &str,
    extra_headers: &str,
    body: &str,
) -> Vec<u8> {
    let mut text = format!("From: {from}\r\nTo: {to}\r\n");
    if let Some(cc) = cc {
        text.push_str(&format!("Cc: {cc}\r\n"));
    }
    text.push_str(&format!(
        "Subject: {subject}\r\n\
         Date: {date}\r\n\
         Message-ID: <search-{seq}@example.com>\r\n"
    ));
    text.push_str(extra_headers);
    if !extra_headers.ends_with("\r\n") && !extra_headers.is_empty() {
        text.push_str("\r\n");
    }
    text.push_str("\r\n");
    text.push_str(body);
    text.into_bytes()
}

fn add_inbound(entries: &mut Vec<Entry>, raw: &[u8], at: &str) -> (String, String) {
    let blob = BlobRef::for_message(raw);
    let cid = blob.link.cid.clone();
    let batch = comail::intent::store_inbound(DID, raw, blob, at).unwrap();
    let logical = match &batch.writes[0].1 {
        Record::Message(message) => message.logical_message_id.clone(),
        _ => unreachable!(),
    };
    merge(entries, &batch);
    (logical, cid)
}

fn change_message(entries: &mut Vec<Entry>, logical: &str, operation: &str, change: &Change) {
    let mailbox = reduce(entries);
    let batch = comail::intent::change(
        DID,
        &mailbox.messages[logical],
        operation,
        change,
        "2026-12-01T12:00:00Z",
        "snapshot",
    )
    .unwrap();
    merge(entries, &batch);
}

fn open_cache(entries: &[Entry]) -> (TempDir, Cache) {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(entries, "3search00000001"))
        .unwrap();
    (dir, cache)
}

fn run(cache: &Cache, input: &str, limit: usize) -> SearchResults {
    let parsed = parse_query(input);
    assert!(
        parsed.warnings.is_empty(),
        "unexpected warning for {input:?}: {:?}",
        parsed.warnings
    );
    cache.search(&parsed.query, limit).unwrap()
}

fn ids(cache: &Cache, input: &str) -> BTreeSet<String> {
    run(cache, input, 1000).ids.into_iter().collect()
}

#[test]
fn index_tracks_headers_body_arrival_diacritics_and_prefixes() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let raw0 = raw_message(
        0,
        "Alice Smith <alice@example.com>",
        "Bob Jones <bob@example.com>",
        Some("Carol White <carol@example.com>"),
        "Rendez-vous Café notes",
        "Sat, 05 Dec 2026 10:00:00 +0000",
        "",
        "The résumé mentions quartz quartz quartz and a secret word.",
    );
    let raw1 = raw_message(
        1,
        "Bob Jones <bob@example.com>",
        "Alice Smith <alice@example.com>",
        None,
        "Lunch plans",
        "Thu, 10 Dec 2026 10:00:00 +0000",
        "",
        "Let us meet for lunch at noon.",
    );
    let (m0, cid0) = add_inbound(&mut entries, &raw0, "2026-12-05T10:00:00Z");
    let (m1, cid1) = add_inbound(&mut entries, &raw1, "2026-12-10T10:00:00Z");
    let (_dir, mut cache) = open_cache(&entries);

    // Before any body arrives, filters see the messages but body text and
    // header fields do not match yet. They count as header-only matches.
    let before = run(&cache, "is:unread", 10);
    assert_eq!(before.total, 2);
    assert_eq!(before.header_only_matches, 2);
    assert!(run(&cache, "rendez", 10).ids.is_empty());
    assert!(run(&cache, "lunch", 10).ids.is_empty());

    cache.store_body(&cid0, &raw0).unwrap();

    // Header and body text match, case- and diacritic-insensitively.
    assert_eq!(ids(&cache, "rendez"), BTreeSet::from([m0.clone()]));
    assert_eq!(ids(&cache, "cafe"), BTreeSet::from([m0.clone()]));
    assert_eq!(ids(&cache, "resume"), BTreeSet::from([m0.clone()]));
    assert_eq!(ids(&cache, "quartz"), BTreeSet::from([m0.clone()]));
    assert_eq!(ids(&cache, "café"), BTreeSet::from([m0.clone()]));
    assert_eq!(ids(&cache, "secret"), BTreeSet::from([m0.clone()]));
    // Prefix matching on the last term, including field terms.
    assert_eq!(ids(&cache, "rendez-v"), BTreeSet::from([m0.clone()]));
    assert_eq!(ids(&cache, "from:ali"), BTreeSet::from([m0.clone()]));
    assert_eq!(
        ids(&cache, "from:alice@example"),
        BTreeSet::from([m0.clone()])
    );
    assert_eq!(ids(&cache, "to:carol"), BTreeSet::from([m0.clone()]));
    assert_eq!(ids(&cache, "subject:caf"), BTreeSet::from([m0.clone()]));
    assert_eq!(ids(&cache, "secret"), BTreeSet::from([m0.clone()]));
    // A body match is not a header-only match.
    let hit = run(&cache, "secret", 10);
    assert_eq!(hit.total, 1);
    assert_eq!(hit.header_only_matches, 0);

    // Arriving the second body indexes it and updates the counts.
    cache.store_body(&cid1, &raw1).unwrap();
    assert_eq!(ids(&cache, "lunch"), BTreeSet::from([m1.clone()]));
    assert_eq!(ids(&cache, "subject:lunch"), BTreeSet::from([m1.clone()]));
    let unread = run(&cache, "is:unread", 10);
    assert_eq!(unread.total, 2);
    assert_eq!(unread.header_only_matches, 0);

    // Relevance puts the message with more occurrences first.
    let ordered = run(&cache, "quartz", 10).ids;
    assert_eq!(ordered, vec![m0.clone()]);
}

#[test]
fn html_bodies_index_text_not_markup_or_scripts() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let raw = raw_message(
        0,
        "Alice <alice@example.com>",
        "Me <me@example.com>",
        None,
        "Rich body",
        "Sat, 05 Dec 2026 10:00:00 +0000",
        "MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n",
        "<html><head><title>Hiddentitle</title><style>.hiddentyle{}</style></head>\
         <body><p>Rendezvous <b>visible</b> words</p>\
         <script>secretscript</script><div>divider</div></body></html>",
    );
    let (logical, cid) = add_inbound(&mut entries, &raw, "2026-12-05T10:00:00Z");
    let (_dir, mut cache) = open_cache(&entries);
    cache.store_body(&cid, &raw).unwrap();

    assert_eq!(ids(&cache, "rendezvous"), BTreeSet::from([logical.clone()]));
    assert_eq!(ids(&cache, "visible"), BTreeSet::from([logical.clone()]));
    assert_eq!(ids(&cache, "divider"), BTreeSet::from([logical.clone()]));
    // Markup tags and script/style/title contents are not indexed.
    assert!(ids(&cache, "\"html\"").is_empty());
    assert!(ids(&cache, "\"div\"").is_empty());
    assert!(ids(&cache, "\"secretscript\"").is_empty());
    assert!(ids(&cache, "\"hiddentitle\"").is_empty());
    assert!(ids(&cache, "\"hiddentyle\"").is_empty());
}

#[test]
fn filters_combine_over_the_live_view() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let archive = comail::ids::standard_folder_id(DID, comail::Role::Archive);

    let attached_body = "\
--b\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
project alpha budget foo bar\r\n\
--b\r\n\
Content-Type: application/pdf; name=\"doc.pdf\"\r\n\
Content-Disposition: attachment; filename=\"doc.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0=\r\n\
--b--\r\n";
    let raw0 = raw_message(
        0,
        "Alice Adams <alice@example.com>",
        "Bob Jones <bob@example.com>",
        Some("Carol White <carol@example.com>"),
        "Roadmap review",
        "Sat, 05 Dec 2026 10:00:00 +0000",
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n",
        attached_body,
    );
    let raw1 = raw_message(
        1,
        "Bob Jones <bob@example.com>",
        "Alice Adams <alice@example.com>",
        None,
        "Lunch",
        "Thu, 10 Dec 2026 10:00:00 +0000",
        "",
        "let us meet for lunch",
    );
    let raw2 = raw_message(
        2,
        "Carol White <carol@example.com>",
        "Alice Adams <alice@example.com>",
        None,
        "Invoice",
        "Tue, 01 Dec 2026 10:00:00 +0000",
        "",
        "project alpha invoice",
    );
    let raw3 = raw_message(
        3,
        "Spammy <spam@example.com>",
        "Alice Adams <alice@example.com>",
        None,
        "Deal",
        "Sat, 12 Dec 2026 10:00:00 +0000",
        "",
        "spam offer",
    );
    let (m0, cid0) = add_inbound(&mut entries, &raw0, "2026-12-05T10:00:00Z");
    let (m1, cid1) = add_inbound(&mut entries, &raw1, "2026-12-10T10:00:00Z");
    let (m2, cid2) = add_inbound(&mut entries, &raw2, "2026-12-01T10:00:00Z");
    let (m3, cid3) = add_inbound(&mut entries, &raw3, "2026-12-12T10:00:00Z");
    change_message(&mut entries, &m1, "read-1", &Change::keyword("$seen", true));
    change_message(
        &mut entries,
        &m1,
        "flag-1",
        &Change::keyword("$flagged", true),
    );
    change_message(
        &mut entries,
        &m1,
        "move-1",
        &Change::move_to(archive.clone()),
    );
    change_message(&mut entries, &m3, "read-3", &Change::keyword("$seen", true));

    let (_dir, mut cache) = open_cache(&entries);
    for (cid, raw) in [
        (&cid0, &raw0),
        (&cid1, &raw1),
        (&cid2, &raw2),
        (&cid3, &raw3),
    ] {
        cache.store_body(cid, raw).unwrap();
    }

    let set = |ids: Vec<String>| ids.into_iter().collect::<BTreeSet<_>>();
    assert_eq!(ids(&cache, "from:alice"), set(vec![m0.clone()]));
    assert_eq!(ids(&cache, "from:bob"), set(vec![m1.clone()]));
    assert_eq!(ids(&cache, "to:carol"), set(vec![m0.clone()]));
    assert_eq!(
        ids(&cache, "to:alice"),
        set(vec![m1.clone(), m2.clone(), m3.clone()])
    );
    assert_eq!(ids(&cache, "subject:roadmap"), set(vec![m0.clone()]));
    assert_eq!(ids(&cache, "has:attachment"), set(vec![m0.clone()]));
    assert_eq!(
        ids(&cache, "in:Inbox"),
        set(vec![m0.clone(), m2.clone(), m3.clone()])
    );
    assert_eq!(ids(&cache, "in:archive"), set(vec![m1.clone()]));
    assert!(ids(&cache, "in:Projects/Nope").is_empty());

    // What the app adds when the query has no in:: leave a folder out.
    let mut parsed = parse_query("project");
    parsed.query.filters.exclude_folders = vec!["archive".to_owned(), "Nope".to_owned()];
    let left = cache.search(&parsed.query, 10).unwrap();
    assert_eq!(set(left.ids.clone()), set(vec![m0.clone(), m2.clone()]));
    let mut parsed = parse_query("lunch");
    parsed.query.filters.exclude_folders = vec!["archive".to_owned()];
    assert!(cache.search(&parsed.query, 10).unwrap().ids.is_empty());

    // Each result carries its body's matched words, marked.
    let found = run(&cache, "invoice", 10);
    assert_eq!(found.ids, vec![m2.clone()]);
    assert_eq!(
        found.snippets,
        vec![Some(format!(
            "project alpha {}invoice{}",
            mailcache::MATCH_START,
            mailcache::MATCH_END
        ))]
    );
    // A match only in a header leaves the snippet empty; filters give none.
    assert_eq!(run(&cache, "from:carol", 10).snippets, vec![None]);
    assert_eq!(run(&cache, "is:flagged", 10).snippets, vec![None]);
    assert_eq!(ids(&cache, "is:unread"), set(vec![m0.clone(), m2.clone()]));
    assert_eq!(ids(&cache, "is:read"), set(vec![m1.clone(), m3.clone()]));
    assert_eq!(ids(&cache, "is:flagged"), set(vec![m1.clone()]));
    assert_eq!(ids(&cache, "is:starred"), set(vec![m1.clone()]));
    assert_eq!(
        ids(&cache, "before:2026-12-06"),
        set(vec![m0.clone(), m2.clone()])
    );
    assert_eq!(
        ids(&cache, "after:2026-12-05"),
        set(vec![m1.clone(), m3.clone()])
    );
    assert_eq!(
        ids(&cache, "before:2026-12-06 after:2026-12-01"),
        set(vec![m0.clone()])
    );
    assert!(ids(&cache, "before:2026-12-01").is_empty());
    assert!(ids(&cache, "after:2026-12-12").is_empty());

    // All filter kinds and a full-text term together.
    assert_eq!(
        ids(
            &cache,
            "from:alice subject:roadmap has:attachment in:Inbox is:unread \
             before:2026-12-06 after:2026-12-01 alpha"
        ),
        set(vec![m0.clone()])
    );
    assert!(
        ids(
            &cache,
            "from:alice subject:roadmap has:attachment in:Inbox is:read alpha"
        )
        .is_empty()
    );

    // Exclusions, both free text and field terms.
    assert_eq!(ids(&cache, "project -budget"), set(vec![m2.clone()]));
    assert_eq!(ids(&cache, "-alpha"), set(vec![m1.clone(), m3.clone()]));
    assert!(ids(&cache, "from:alice -alice").is_empty());
    // An unknown operator is plain text, matched as FTS tokens.
    assert_eq!(ids(&cache, "foo:bar"), set(vec![m0.clone()]));
    // Filter-only results are newest first.
    assert_eq!(
        run(&cache, "in:Inbox", 10).ids,
        vec![m3.clone(), m0.clone(), m2.clone()]
    );
}

#[test]
fn fts_syntax_in_user_input_is_escaped() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let raw = raw_message(
        0,
        "Alice <alice@example.com>",
        "Me <me@example.com>",
        None,
        "Special characters",
        "Sat, 05 Dec 2026 10:00:00 +0000",
        "",
        "NEAR AND (paren) star* say \"hi\" foo bar",
    );
    let (logical, cid) = add_inbound(&mut entries, &raw, "2026-12-05T10:00:00Z");
    let (_dir, mut cache) = open_cache(&entries);
    cache.store_body(&cid, &raw).unwrap();
    let want = BTreeSet::from([logical.clone()]);

    for input in ["NEAR", "AND", "(paren)", "star*", "foo:bar"] {
        assert_eq!(ids(&cache, input), want, "input {input:?}");
    }
    // These must never be FTS5 syntax errors or match everything.
    for input in [
        "\"unterminated",
        "\"\"",
        "%%%",
        "-",
        "AND OR NOT NEAR",
        "foo\"bar",
        "((()))",
        "NEAR/3",
        "col:value",
        "^foo",
    ] {
        let parsed = parse_query(input);
        cache.search(&parsed.query, 10).unwrap();
    }
    assert!(ids(&cache, "zzzznotthere").is_empty());
}

#[test]
fn index_follows_pending_moves_and_tombstones() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let raw = raw_message(
        0,
        "Alice <alice@example.com>",
        "Me <me@example.com>",
        None,
        "Movable message",
        "Sat, 05 Dec 2026 10:00:00 +0000",
        "",
        "drifting text",
    );
    let (logical, cid) = add_inbound(&mut entries, &raw, "2026-12-05T10:00:00Z");
    let (_dir, mut cache) = open_cache(&entries);
    cache.store_body(&cid, &raw).unwrap();
    let archive = comail::ids::standard_folder_id(DID, comail::Role::Archive);

    assert_eq!(
        ids(&cache, "in:Inbox drifting"),
        BTreeSet::from([logical.clone()])
    );

    let operation = cache
        .submit(&logical, &Change::move_to(archive.clone()))
        .unwrap();
    assert!(ids(&cache, "in:Inbox drifting").is_empty());
    assert_eq!(
        ids(&cache, "in:Archive drifting"),
        BTreeSet::from([logical.clone()])
    );
    cache.drop_pending(&operation).unwrap();
    assert_eq!(
        ids(&cache, "in:Inbox drifting"),
        BTreeSet::from([logical.clone()])
    );

    let operation = cache.submit(&logical, &Change::delete()).unwrap();
    assert!(ids(&cache, "drifting").is_empty());
    assert!(ids(&cache, "in:Inbox").is_empty());
    cache.drop_pending(&operation).unwrap();
    assert_eq!(ids(&cache, "drifting"), BTreeSet::from([logical.clone()]));

    // A confirmed move keeps the index current too.
    change_message(
        &mut entries,
        &logical,
        "confirmed-move",
        &Change::move_to(archive),
    );
    let (_dir2, mut cache2) = open_cache(&entries);
    cache2.store_body(&cid, &raw).unwrap();
    assert!(ids(&cache2, "in:Inbox drifting").is_empty());
    assert_eq!(
        ids(&cache2, "in:Archive drifting"),
        BTreeSet::from([logical.clone()])
    );
}

#[test]
fn suggestions_are_most_frequent_first_and_prefix_matched() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let alice = "Alice Smith <alice@example.com>";
    let bob = "Bob Jones <bob@example.com>";
    let carol = "Carol White <carol@example.com>";
    let messages = [
        (alice, bob, "one"),
        (alice, carol, "two"),
        (bob, alice, "three"),
        (bob, alice, "four"),
    ];
    let mut bodies = Vec::new();
    for (seq, (from, to, subject)) in messages.into_iter().enumerate() {
        let raw = raw_message(
            seq,
            from,
            to,
            None,
            subject,
            "Sat, 05 Dec 2026 10:00:00 +0000",
            "",
            "hello there",
        );
        let (_logical, cid) = add_inbound(
            &mut entries,
            &raw,
            &format!("2026-12-0{}T10:00:00Z", seq + 1),
        );
        bodies.push((cid, raw));
    }
    let (_dir, mut cache) = open_cache(&entries);
    for (cid, raw) in &bodies {
        cache.store_body(cid, raw).unwrap();
    }

    let all = cache.suggest_addresses("", 10).unwrap();
    assert_eq!(all[0].address, "alice@example.com");
    assert_eq!(all[0].name.as_deref(), Some("Alice Smith"));
    assert_eq!(all[0].count, 4);
    assert_eq!(all[1].address, "bob@example.com");
    assert_eq!(all[1].count, 3);
    assert_eq!(all[2].address, "carol@example.com");
    assert_eq!(all[2].count, 1);
    assert_eq!(all.len(), 3);

    let limited = cache.suggest_addresses("", 2).unwrap();
    assert_eq!(limited.len(), 2);
    assert_eq!(limited[1].address, "bob@example.com");
    assert_eq!(
        cache.suggest_addresses("AL", 10).unwrap()[0].address,
        "alice@example.com"
    );
    assert_eq!(
        cache.suggest_addresses("bo", 10).unwrap()[0].address,
        "bob@example.com"
    );
    // LIKE metacharacters in a prefix are literal, not wildcards.
    assert!(cache.suggest_addresses("%", 10).unwrap().is_empty());
    assert!(cache.suggest_addresses("_", 10).unwrap().is_empty());
    assert!(cache.suggest_addresses("ali", 0).unwrap().is_empty());
}

#[test]
fn upgrade_from_schema_2_backfills_the_index_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let state_path = dir.path().join("state.sqlite");
    let blobs_path = dir.path().join("blobs.sqlite");

    let body = raw_message(
        0,
        "Alice <alice@example.com>",
        "Bob <bob@example.com>",
        Some("Carol <carol@example.com>"),
        "Quarterly report",
        "Sat, 05 Dec 2026 10:00:00 +0000",
        "",
        "The budget figures for café are ready.",
    );
    {
        let state = rusqlite::Connection::open(&state_path).unwrap();
        state
            .execute_batch(
                "CREATE TABLE folders (
                   folder_id TEXT PRIMARY KEY,
                   name TEXT NOT NULL,
                   role TEXT,
                   live INTEGER NOT NULL
                 );
                 CREATE TABLE messages (
                   logical_id TEXT PRIMARY KEY,
                   version_rkey TEXT NOT NULL,
                   blob_cid TEXT NOT NULL,
                   size INTEGER NOT NULL,
                   delivered_at TEXT,
                   keywords TEXT NOT NULL,
                   live INTEGER NOT NULL,
                   heads TEXT NOT NULL,
                   from_name TEXT, from_addr TEXT, subject_line TEXT, snippet TEXT, sent_at TEXT,
                   has_attachments INTEGER
                 );
                 CREATE TABLE message_folders (
                   logical_id TEXT NOT NULL,
                   folder_id TEXT NOT NULL,
                   PRIMARY KEY (folder_id, logical_id)
                 ) WITHOUT ROWID;
                 CREATE TABLE pending (
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   operation_id TEXT NOT NULL UNIQUE,
                   logical_id TEXT NOT NULL,
                   change TEXT NOT NULL,
                   created_at TEXT NOT NULL,
                   state TEXT NOT NULL CHECK (state IN ('queued', 'sent')),
                   attempts INTEGER NOT NULL DEFAULT 0,
                   last_error TEXT,
                   corrects TEXT
                 );
                 PRAGMA user_version = 2;",
            )
            .unwrap();
        state
            .execute_batch(
                "INSERT INTO folders VALUES ('folder-inbox', 'Inbox', 'inbox', 1);
                 INSERT INTO messages VALUES (
                   'msg-with-body', 'v1', 'cid-with-body', 100,
                   '2026-12-05T10:00:00Z', '[]', 1, '[]',
                   'Stale Name', 'stale@example.com', 'Stale subject', 'snippet',
                   NULL, 0
                 );
                 INSERT INTO messages VALUES (
                   'msg-headers-only', 'v2', 'cid-missing', 50,
                   '2026-12-04T10:00:00Z', '[]', 1, '[]',
                   'Bob', 'bob@example.com', 'Hello there', 'snippet',
                   NULL, 0
                 );
                 INSERT INTO messages VALUES (
                   'msg-dead', 'v3', 'cid-missing-too', 10,
                   '2026-12-03T10:00:00Z', '[]', 0, '[]',
                   'Dead', 'dead@example.com', 'Gone', NULL, NULL, 0
                 );
                 INSERT INTO message_folders VALUES ('msg-with-body', 'folder-inbox');
                 INSERT INTO message_folders VALUES ('msg-headers-only', 'folder-inbox');
                 INSERT INTO message_folders VALUES ('msg-dead', 'folder-inbox');",
            )
            .unwrap();
    }
    {
        let blobs = rusqlite::Connection::open(&blobs_path).unwrap();
        blobs
            .execute_batch(
                "CREATE TABLE blobs (
                   cid TEXT PRIMARY KEY,
                   size INTEGER NOT NULL,
                   bytes BLOB NOT NULL,
                   fetched_at TEXT NOT NULL
                 );
                 CREATE TABLE queue (
                   cid TEXT PRIMARY KEY,
                   priority INTEGER NOT NULL,
                   attempts INTEGER NOT NULL DEFAULT 0,
                   next_try TEXT,
                   last_error TEXT
                 );
                 PRAGMA user_version = 2;",
            )
            .unwrap();
        blobs
            .execute(
                "INSERT INTO blobs VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    "cid-with-body",
                    body.len() as i64,
                    body,
                    "2026-12-05T10:00:00Z"
                ],
            )
            .unwrap();
    }

    let cache = Cache::open(dir.path(), DID).unwrap();
    assert_eq!(
        ids(&cache, "from:alice"),
        BTreeSet::from(["msg-with-body".to_owned()])
    );
    assert_eq!(
        ids(&cache, "to:bob"),
        BTreeSet::from(["msg-with-body".to_owned()])
    );
    assert_eq!(
        ids(&cache, "to:carol"),
        BTreeSet::from(["msg-with-body".to_owned()])
    );
    assert_eq!(
        ids(&cache, "budget"),
        BTreeSet::from(["msg-with-body".to_owned()])
    );
    assert_eq!(
        ids(&cache, "cafe"),
        BTreeSet::from(["msg-with-body".to_owned()])
    );
    // Headers from the old row are searchable even without a body, and count
    // as header-only; the dead message is not indexed at all.
    let header_only = run(&cache, "hello", 10);
    assert_eq!(header_only.ids, vec!["msg-headers-only".to_owned()]);
    assert_eq!(header_only.total, 1);
    assert_eq!(header_only.header_only_matches, 1);
    assert!(ids(&cache, "gone").is_empty());
    let unread = run(&cache, "in:Inbox", 10);
    assert_eq!(unread.total, 2);
    assert_eq!(unread.header_only_matches, 1);
    // The old messages table rows survive; schema version is now 3.
    drop(cache);
    let state = rusqlite::Connection::open(&state_path).unwrap();
    let version: i64 = state
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 3);
    let name: String = state
        .query_row(
            "SELECT from_name FROM messages WHERE logical_id = 'msg-with-body'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(name, "Stale Name");
}

#[test]
fn results_report_total_and_header_only_counts_before_limit() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let mut messages = Vec::new();
    for seq in 0..5 {
        let raw = raw_message(
            seq,
            "Alice <alice@example.com>",
            "Me <me@example.com>",
            None,
            &format!("Report {seq}"),
            "Sat, 05 Dec 2026 10:00:00 +0000",
            "",
            "common word here",
        );
        let (logical, cid) = add_inbound(
            &mut entries,
            &raw,
            &format!("2026-12-0{}T10:00:00Z", seq + 1),
        );
        messages.push((logical, cid, raw));
    }
    let (_dir, mut cache) = open_cache(&entries);
    for (_, cid, raw) in &messages[..3] {
        cache.store_body(cid, raw).unwrap();
    }
    // "report" is only in the subjects of the three messages with bodies; all
    // five match the filter.
    let all = run(&cache, "is:unread", 2);
    assert_eq!(all.ids.len(), 2);
    assert_eq!(all.total, 5);
    assert_eq!(all.header_only_matches, 2);
    let zero = run(&cache, "is:unread", 0);
    assert!(zero.ids.is_empty());
    assert_eq!(zero.total, 5);
    assert_eq!(zero.header_only_matches, 2);

    // Relevance then date ordering.
    let same = run(&cache, "common", 10);
    assert_eq!(same.total, 3);
    assert_eq!(same.header_only_matches, 0);
}

#[test]
fn relevance_then_date_orders_results() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let raw_more = raw_message(
        0,
        "Alice <alice@example.com>",
        "Me <me@example.com>",
        None,
        "One",
        "Sat, 05 Dec 2026 10:00:00 +0000",
        "",
        "quartz quartz quartz",
    );
    let raw_less = raw_message(
        1,
        "Alice <alice@example.com>",
        "Me <me@example.com>",
        None,
        "Two",
        "Thu, 10 Dec 2026 10:00:00 +0000",
        "",
        "quartz once",
    );
    let (more, more_cid) = add_inbound(&mut entries, &raw_more, "2026-12-05T10:00:00Z");
    let (less, less_cid) = add_inbound(&mut entries, &raw_less, "2026-12-10T10:00:00Z");
    let (_dir, mut cache) = open_cache(&entries);
    cache.store_body(&more_cid, &raw_more).unwrap();
    cache.store_body(&less_cid, &raw_less).unwrap();
    let result = run(&cache, "quartz", 10);
    assert_eq!(result.ids, vec![more, less]);
}

// `Query` is public and can also be built directly, without the parser.
#[test]
fn a_hand_built_query_searches() {
    let mut entries =
        entries_of(&comail::intent::standard_folders(DID, support::CREATED_AT).unwrap());
    let raw = raw_message(
        0,
        "Alice <alice@example.com>",
        "Me <me@example.com>",
        None,
        "Hand built",
        "Sat, 05 Dec 2026 10:00:00 +0000",
        "",
        "constructed query",
    );
    let (logical, cid) = add_inbound(&mut entries, &raw, "2026-12-05T10:00:00Z");
    let (_dir, mut cache) = open_cache(&entries);
    cache.store_body(&cid, &raw).unwrap();
    let mut query = Query::default();
    query.terms.push(mailcache::TextTerm {
        text: "constructed".to_owned(),
        field: None,
        negated: false,
        phrase: false,
        prefix: false,
    });
    let result = cache.search(&query, 10).unwrap();
    assert_eq!(result.ids, vec![logical]);
}
