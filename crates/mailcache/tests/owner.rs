mod support;

use comail::records::{SubmissionIntent, collection};
use comail::{BlobRef, Entry, Record};
use mailcache::{AddressSource, Cache};
use support::{CREATED_AT, DID, entries_of, merge, snapshot};

fn raw_message(seq: usize, from: &str, to: &str, cc: Option<&str>) -> Vec<u8> {
    let mut text = format!(
        "From: {from}\r\n\
         To: {to}\r\n"
    );
    if let Some(cc) = cc {
        text.push_str(&format!("Cc: {cc}\r\n"));
    }
    text.push_str(&format!(
        "Subject: Test {seq}\r\n\
         Date: Tue, 08 Dec 2026 14:00:00 +0000\r\n\
         Message-ID: <{seq}@example.com>\r\n\
         \r\n\
         Body {seq}.\r\n"
    ));
    text.into_bytes()
}

fn base_entries() -> Vec<Entry> {
    entries_of(&comail::intent::standard_folders(DID, CREATED_AT).unwrap())
}

fn add_inbound(entries: &mut Vec<Entry>, raw: &[u8], seq: usize) -> (String, String, Vec<u8>) {
    let at = format!("2026-12-{:02}T10:00:00Z", seq + 1);
    let blob = BlobRef::for_message(raw);
    let batch = comail::intent::store_inbound(DID, raw, blob.clone(), &at).unwrap();
    let logical = match &batch.writes[0].1 {
        Record::Message(message) => message.logical_message_id.clone(),
        _ => unreachable!(),
    };
    merge(entries, &batch);
    (logical, blob.link.cid, raw.to_vec())
}

fn add_sent(
    entries: &mut Vec<Entry>,
    raw: &[u8],
    source_key: &str,
    seq: usize,
) -> (String, String, Vec<u8>) {
    let at = format!("2026-12-{:02}T11:00:00Z", seq + 1);
    let blob = BlobRef::for_message(raw);
    let batch = comail::intent::store_sent_copy(DID, raw, blob.clone(), source_key, &at).unwrap();
    merge(entries, &batch);
    (String::new(), blob.link.cid, raw.to_vec())
}

fn intent_entry(rkey: &str, sender: &str, not_before: Option<&str>) -> Entry {
    Entry {
        rkey: rkey.to_owned(),
        record: Record::SubmissionIntent(SubmissionIntent {
            kind: collection::SUBMISSION_INTENT.into(),
            operation_id: format!("op-{rkey}"),
            request_digest: "digest".into(),
            logical_message_id: "logical".into(),
            fingerprint: "fingerprint".into(),
            sender: sender.to_owned(),
            recipients: vec!["recipient@example.com".into()],
            not_before: not_before.map(str::to_owned),
            dsn_notify: None,
        }),
    }
}

fn open(entries: &[Entry], bodies: &[(String, Vec<u8>)]) -> (tempfile::TempDir, Cache) {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(entries, "3owner00000000"))
        .unwrap();
    for (cid, raw) in bodies {
        cache.store_body(cid, raw).unwrap();
    }
    (dir, cache)
}

#[test]
fn empty_store_is_unknown() {
    let (_dir, cache) = open(&base_entries(), &[]);
    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Unknown);
    assert_eq!(owner.address, None);
}

#[test]
fn config_wins_then_sender_then_heuristic() {
    let mut entries = base_entries();
    entries.push(intent_entry(
        "submission-intent",
        "sender@comail.at",
        Some("2026-12-01T00:00:00Z"),
    ));
    let raw = raw_message(0, "Friend <friend@example.com>", "guessed@comail.at", None);
    let (_, cid, raw) = add_inbound(&mut entries, &raw, 0);
    let (_dir, cache) = open(&entries, &[(cid.clone(), raw.clone())]);

    let owner = cache.owner_address(Some("alias@other.example")).unwrap();
    assert_eq!(owner.source, AddressSource::Config);
    assert_eq!(owner.address.as_deref(), Some("alias@other.example"));

    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Sender);
    assert_eq!(owner.address.as_deref(), Some("sender@comail.at"));

    let mut without_sender = entries.clone();
    without_sender.retain(|entry| !matches!(entry.record, Record::SubmissionIntent(_)));
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(&without_sender, "3owner00000000"))
        .unwrap();
    cache.store_body(&cid, &raw).unwrap();
    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Heuristic);
    assert_eq!(owner.address.as_deref(), Some("guessed@comail.at"));
}

#[test]
fn latest_intent_wins_by_timestamp_then_by_rkey() {
    let mut entries = base_entries();
    entries.push(intent_entry(
        "submission-a",
        "old@comail.at",
        Some("2026-12-01T00:00:00Z"),
    ));
    entries.push(intent_entry(
        "submission-z",
        "new@comail.at",
        Some("2026-12-02T00:00:00Z"),
    ));
    let (_dir, cache) = open(&entries, &[]);
    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Sender);
    assert_eq!(owner.address.as_deref(), Some("new@comail.at"));

    let mut entries = base_entries();
    entries.push(intent_entry("submission-001", "low@comail.at", None));
    entries.push(intent_entry("submission-002", "high@comail.at", None));
    let (_dir, cache) = open(&entries, &[]);
    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Sender);
    assert_eq!(owner.address.as_deref(), Some("high@comail.at"));
}

#[test]
fn heuristic_counts_to_and_cc_on_the_domain_and_ignores_other_domains() {
    let mut entries = base_entries();
    let mut bodies = Vec::new();
    let messages = [
        (
            "Friend <friend@example.com>",
            "Alice <alice@comail.at>",
            Some("other@example.com"),
        ),
        (
            "Friend <friend@example.com>",
            "alice@comail.at",
            Some("Bob <bob@comail.at>"),
        ),
        (
            "Friend <friend@example.com>",
            "alice@comail.at, noisy@example.com",
            None,
        ),
        ("Friend <friend@example.com>", "Bob <bob@comail.at>", None),
    ];
    for (seq, (from, to, cc)) in messages.into_iter().enumerate() {
        let raw = raw_message(seq, from, to, cc);
        let (_, cid, raw) = add_inbound(&mut entries, &raw, seq);
        bodies.push((cid, raw));
    }
    let (_dir, cache) = open(&entries, &bodies);
    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Heuristic);
    assert_eq!(owner.address.as_deref(), Some("alice@comail.at"));
}

#[test]
fn heuristic_ties_pick_deterministically() {
    let mut entries = base_entries();
    let mut bodies = Vec::new();
    for (seq, to) in ["zeta@comail.at", "alpha@comail.at"]
        .into_iter()
        .enumerate()
    {
        let raw = raw_message(seq, "Friend <friend@example.com>", to, None);
        let (_, cid, raw) = add_inbound(&mut entries, &raw, seq);
        bodies.push((cid, raw));
    }
    let (_dir, cache) = open(&entries, &bodies);
    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Heuristic);
    assert_eq!(owner.address.as_deref(), Some("alpha@comail.at"));
}

#[test]
fn heuristic_takes_the_domain_from_sent_mail_and_ignores_sent_messages() {
    let mut entries = base_entries();
    let mut bodies = Vec::new();

    let sent_raw = raw_message(0, "Me <me@custom.example>", "aaa@custom.example", None);
    let (_, cid, raw) = add_sent(&mut entries, &sent_raw, "webmail-send:one", 0);
    bodies.push((cid, raw));

    let received_raw = raw_message(
        1,
        "Friend <friend@example.com>",
        "owner@custom.example",
        None,
    );
    let (_, cid, raw) = add_inbound(&mut entries, &received_raw, 1);
    bodies.push((cid, raw));

    let (_dir, cache) = open(&entries, &bodies);
    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Heuristic);
    assert_eq!(owner.address.as_deref(), Some("owner@custom.example"));
}

#[test]
fn malformed_intents_are_skipped_and_valid_ones_still_resolve() {
    let mut entries = base_entries();
    entries.push(intent_entry(
        "submission-good",
        "good@comail.at",
        Some("2026-12-01T00:00:00Z"),
    ));
    let (_dir, cache) = open(&entries, &[]);
    let db = rusqlite::Connection::open(cache.dir().join("state.sqlite")).unwrap();
    for (rkey, value) in [
        ("submission-bad-json", "{ not json"),
        (
            "submission-bad-shape",
            "{\"$type\":\"email.atmos.submissionIntent\"}",
        ),
    ] {
        db.execute(
            "INSERT INTO records (collection, rkey, cid, subject, value)
             VALUES (?1, ?2, ?3, NULL, ?4)",
            rusqlite::params![collection::SUBMISSION_INTENT, rkey, "bad-cid", value],
        )
        .unwrap();
    }
    drop(db);

    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, AddressSource::Sender);
    assert_eq!(owner.address.as_deref(), Some("good@comail.at"));
}
