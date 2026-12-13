//! Writing: pending intents, the optimistic view, confirmation and rebase
//! (`docs/local-store.md`, "Writing").
//!
//! The rule under test: the derived tables always show confirmed state with
//! the message's still-pending intents applied in order, and a confirmed
//! claim drops its intent in the same transaction.

mod support;

use comail::{Batch, Entry};
use mailcache::{Cache, Op, Pending};
use serde_json::Value;
use support::{DID, cid, fixture, merge, reduce, snapshot};

/// Apply a real batch the way the PDS's ops arrive, and commit the page.
fn apply_batch(cache: &mut Cache, entries: &mut Vec<Entry>, batch: &Batch, rev: &str) {
    merge(entries, batch);
    let head = snapshot(entries, rev);
    let ops: Vec<(atproto_space::sync::RepoOp, Option<Value>)> = batch
        .writes
        .iter()
        .map(|(rkey, record)| {
            (
                atproto_space::sync::RepoOp {
                    rev: rev.to_owned(),
                    collection: record.collection().to_owned(),
                    rkey: rkey.clone(),
                    cid: Some(cid(record)),
                    prev: None,
                },
                Some(record.to_value()),
            )
        })
        .collect();
    let mut sync = cache.begin_sync().unwrap();
    let page: Vec<Op> = ops
        .iter()
        .map(|(op, value)| Op::new(op, value.as_ref()))
        .collect();
    assert_eq!(sync.apply_page(&page).unwrap(), ops.len());
    sync.finish(&head.commit).unwrap();
}

/// The batch the worker would build for `intent`, on current confirmed state.
fn batch_for(cache: &Cache, intent: &Pending) -> Batch {
    let state = cache.confirmed_state(&intent.logical_id).unwrap().unwrap();
    comail::intent::change(
        DID,
        &state,
        &intent.operation_id,
        &intent.change,
        "2026-12-12T10:00:00Z",
        "snapshot",
    )
    .unwrap()
}

fn keywords(cache: &Cache, logical: &str) -> Vec<String> {
    cache.message(logical).unwrap().unwrap().keywords
}

fn in_folder(cache: &Cache, folder: &str, logical: &str) -> bool {
    cache
        .messages_in(folder)
        .unwrap()
        .iter()
        .any(|message| message.logical_id == logical)
}

#[test]
fn submit_shows_at_once_and_a_second_cache_can_write() {
    let fixture = fixture();
    let entries = fixture.entries.clone();
    let first = snapshot(&entries, "3rev000000000");
    let dir = tempfile::tempdir().unwrap();

    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache.replace_all(&first).unwrap();
    // A second `Cache` on the same directory, as the app has while the worker
    // syncs on its own connection.
    let mut other = Cache::open(dir.path(), DID).unwrap();

    let logical = &fixture.messages[0].0;
    let operation = other
        .submit(logical, &comail::Change::move_to(fixture.archive.clone()))
        .unwrap();

    // The other connection's derived tables show it already.
    let view = cache.message(logical).unwrap().unwrap();
    assert!(in_folder(&cache, &fixture.archive, logical));
    assert!(!in_folder(&cache, &fixture.inbox, logical));
    assert!(view.live);
    assert_eq!(cache.counts().unwrap().pending, 1);
    // The optimistic move is the only change.
    assert_eq!(keywords(&cache, logical), Vec::<String>::new());

    // Confirmed state, without pending, is still the Inbox.
    let confirmed = cache.confirmed_state(logical).unwrap().unwrap();
    assert_eq!(confirmed.mailbox_ids, vec![fixture.inbox.clone()]);
    assert!(!confirmed.tombstone);

    // Dropping the intent reverts the view.
    cache.drop_pending(&operation).unwrap();
    assert_eq!(cache.counts().unwrap().pending, 0);
    assert!(in_folder(&cache, &fixture.inbox, logical));
    assert!(!in_folder(&cache, &fixture.archive, logical));
}

#[test]
fn a_foreign_revision_is_rebased_under_the_pending_intent() {
    let fixture = fixture();
    let mut entries = fixture.entries.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(&entries, "3rev000000000"))
        .unwrap();

    let logical = &fixture.messages[0].0;
    // Ours: move it to the Archive.
    cache
        .submit(logical, &comail::Change::move_to(fixture.archive.clone()))
        .unwrap();

    // Someone else marks it read, and that arrives as a confirmed revision.
    let mailbox = reduce(&entries);
    let foreign = comail::intent::change(
        DID,
        &mailbox.messages[logical],
        "foreign-seen",
        &comail::Change::keyword("$seen", true),
        "2026-12-12T11:00:00Z",
        "snapshot",
    )
    .unwrap();
    apply_batch(&mut cache, &mut entries, &foreign, "3rev000000001");

    // Confirmed: Inbox + $seen. The view: Archive + $seen (our move rebased on
    // top of it), and the intent is still pending.
    let confirmed = cache.confirmed_state(logical).unwrap().unwrap();
    assert_eq!(confirmed.mailbox_ids, vec![fixture.inbox.clone()]);
    assert_eq!(confirmed.keywords, vec!["$seen".to_owned()]);
    assert_eq!(cache.counts().unwrap().pending, 1);
    let view = cache.message(logical).unwrap().unwrap();
    assert_eq!(view.keywords, vec!["$seen".to_owned()]);
    assert!(in_folder(&cache, &fixture.archive, logical));
}

#[test]
fn a_confirmed_claim_drops_its_intent_in_the_same_sync() {
    let fixture = fixture();
    let mut entries = fixture.entries.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(&entries, "3rev000000000"))
        .unwrap();

    let logical = &fixture.messages[1].0;
    let operation = cache
        .submit(logical, &comail::Change::move_to(fixture.archive.clone()))
        .unwrap();
    let pending = cache.pending().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].operation_id, operation);
    assert!(!pending[0].sent);

    let batch = batch_for(&cache, &pending[0]);
    apply_batch(&mut cache, &mut entries, &batch, "3rev000000001");

    // The claim was in the page: the intent is gone, the view shows the
    // confirmed move, and nothing is pending twice.
    assert_eq!(cache.counts().unwrap().pending, 0);
    let confirmed = cache.confirmed_state(logical).unwrap().unwrap();
    assert_eq!(confirmed.mailbox_ids, vec![fixture.archive.clone()]);
    let listed: Vec<String> = cache
        .messages_in(&fixture.archive)
        .unwrap()
        .into_iter()
        .map(|m| m.logical_id)
        .collect();
    assert_eq!(
        listed.iter().filter(|id| *id == logical).count(),
        1,
        "the move is shown once"
    );
    assert!(!in_folder(&cache, &fixture.inbox, logical));
}

#[test]
fn a_pending_tombstone_hides_the_message_and_reverts_when_dropped() {
    let fixture = fixture();
    let entries = fixture.entries.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(&entries, "3rev000000000"))
        .unwrap();

    let logical = &fixture.messages[2].0;
    let operation = cache.submit(logical, &comail::Change::delete()).unwrap();
    let view = cache.message(logical).unwrap().unwrap();
    assert!(!view.live, "a pending tombstone hides it");
    assert!(
        cache.messages_in(&fixture.archive).unwrap().is_empty(),
        "a deleted message lists in no folder"
    );
    assert!(!cache.confirmed_state(logical).unwrap().unwrap().tombstone);

    cache.drop_pending(&operation).unwrap();
    assert!(cache.message(logical).unwrap().unwrap().live);
    assert_eq!(
        cache.messages_in(&fixture.archive).unwrap()[0].logical_id,
        *logical
    );
}

#[test]
fn two_intents_stay_in_order_and_neither_is_lost() {
    let fixture = fixture();
    let mut entries = fixture.entries.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(&entries, "3rev000000000"))
        .unwrap();

    let logical = &fixture.messages[0].0;
    let seen = cache
        .submit(logical, &comail::Change::keyword("$seen", true))
        .unwrap();
    let moved = cache
        .submit(logical, &comail::Change::move_to(fixture.archive.clone()))
        .unwrap();
    let pending = cache.pending().unwrap();
    assert_eq!(
        pending
            .iter()
            .map(|intent| intent.operation_id.as_str())
            .collect::<Vec<_>>(),
        vec![seen.as_str(), moved.as_str()],
        "oldest first"
    );
    assert_eq!(cache.message(logical).unwrap().unwrap().keywords, ["$seen"]);
    assert!(in_folder(&cache, &fixture.archive, logical));

    // Confirm the first: the move is still pending, so the view keeps it.
    let first = pending[0].clone();
    let batch = batch_for(&cache, &first);
    apply_batch(&mut cache, &mut entries, &batch, "3rev000000001");
    assert_eq!(cache.counts().unwrap().pending, 1);
    let view = cache.message(logical).unwrap().unwrap();
    assert_eq!(view.keywords, vec!["$seen".to_owned()]);
    assert!(in_folder(&cache, &fixture.archive, logical));

    // Confirm the second: it builds on the read state and keeps it.
    let second = cache.pending().unwrap().into_iter().next().unwrap();
    let batch = batch_for(&cache, &second);
    apply_batch(&mut cache, &mut entries, &batch, "3rev000000002");
    assert_eq!(cache.counts().unwrap().pending, 0);
    let confirmed = cache.confirmed_state(logical).unwrap().unwrap();
    assert_eq!(confirmed.keywords, vec!["$seen".to_owned()]);
    assert_eq!(confirmed.mailbox_ids, vec![fixture.archive.clone()]);
}

#[test]
fn a_pending_intent_on_a_confirmed_tombstone_applies_as_nothing() {
    let fixture = fixture();
    let mut entries = fixture.entries.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(&entries, "3rev000000000"))
        .unwrap();

    let logical = &fixture.messages[0].0;
    let delete = comail::intent::change(
        DID,
        &cache.confirmed_state(logical).unwrap().unwrap(),
        "delete-first",
        &comail::Change::delete(),
        "2026-12-12T10:00:00Z",
        "snapshot",
    )
    .unwrap();
    apply_batch(&mut cache, &mut entries, &delete, "3rev000000001");
    assert!(cache.confirmed_state(logical).unwrap().unwrap().tombstone);

    // A late intent on the deleted message can't bring it back.
    cache
        .submit(logical, &comail::Change::keyword("$seen", true))
        .unwrap();
    let view = cache.message(logical).unwrap().unwrap();
    assert!(!view.live);
    assert!(view.keywords.is_empty(), "a tombstone takes no keywords");
    assert_eq!(cache.counts().unwrap().pending, 1);
    assert!(cache.confirmed_state(logical).unwrap().unwrap().tombstone);
}

#[test]
fn full_recovery_keeps_pending_intents_and_reapplies_them() {
    let fixture = fixture();
    let mut entries = fixture.entries.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(&entries, "3rev000000000"))
        .unwrap();

    let logical = &fixture.messages[0].0;
    let operation = cache
        .submit(logical, &comail::Change::move_to(fixture.archive.clone()))
        .unwrap();

    // A new snapshot with an unrelated change: full recovery replaces the
    // records but must keep the intent and show it on top.
    let raw = support::raw(9);
    let store = comail::intent::store_inbound(
        DID,
        &raw,
        comail::BlobRef::for_message(&raw),
        "2026-12-12T12:00:00Z",
    )
    .unwrap();
    merge(&mut entries, &store);
    cache
        .replace_all(&snapshot(&entries, "3rev000000009"))
        .unwrap();

    assert_eq!(cache.counts().unwrap().pending, 1);
    assert_eq!(
        cache.pending().unwrap()[0].operation_id,
        operation,
        "the intent survived recovery"
    );
    let listed: Vec<String> = cache
        .messages_in(&fixture.archive)
        .unwrap()
        .into_iter()
        .map(|m| m.logical_id)
        .collect();
    assert!(listed.contains(logical));
    assert_eq!(
        cache.confirmed_state(logical).unwrap().unwrap().mailbox_ids,
        vec![fixture.inbox.clone()]
    );
}
