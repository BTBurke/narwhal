mod support;

use std::collections::BTreeSet;

use atproto_space::commit::Commit;
use atproto_space::set_hash::SetHash as _;
use comail::{Mailbox, Record, Role};
use mailcache::{Cache, Op};
use support::{DID, cid, fixture, mailbox_folder, merge, reduce, snapshot, view};

/// The fields of one message row match the reduced state and its version.
fn assert_message_matches(cache: &Cache, mailbox: &Mailbox, logical_id: &str) {
    let state = &mailbox.messages[logical_id];
    let version = &mailbox.versions[&state.version];
    let got = cache.message(logical_id).unwrap().expect("message row");
    assert_eq!(got.version_rkey, state.version);
    assert_eq!(got.blob_cid, version.raw.link.cid);
    assert_eq!(got.size, version.size as i64);
    assert_eq!(got.delivered_at, version.delivered_at);
    assert_eq!(got.keywords, state.keywords);
    assert_eq!(got.heads, state.heads);
    assert_eq!(got.live, !state.tombstone);
}

fn assert_reads_match(cache: &Cache, mailbox: &Mailbox) {
    let counts = cache.counts().unwrap();
    assert_eq!(counts.folders as usize, mailbox.folders.len());
    assert_eq!(counts.messages as usize, mailbox.messages.len());
    assert_eq!(
        counts.live_messages as usize,
        mailbox.live_messages().count()
    );
    assert_eq!(counts.problems as usize, mailbox.problems.len());

    let folders = cache.folders().unwrap();
    assert_eq!(folders.len(), mailbox.folders.len());
    for folder in &folders {
        let want = &mailbox.folders[&folder.folder_id];
        assert_eq!(folder.name, want.name);
        assert_eq!(folder.role.as_deref(), want.role.map(Role::as_str));
        assert_eq!(folder.live, !want.tombstone);
    }

    for logical_id in mailbox.messages.keys() {
        assert_message_matches(cache, mailbox, logical_id);
    }

    for folder in mailbox.live_folders() {
        let want: BTreeSet<String> = mailbox_folder(mailbox, &folder.folder_id)
            .into_iter()
            .collect();
        let got: BTreeSet<String> = cache
            .messages_in(&folder.folder_id)
            .unwrap()
            .into_iter()
            .map(|message| message.logical_id)
            .collect();
        assert_eq!(got, want, "folder {}", folder.folder_id);
    }
}

#[test]
fn replace_all_reads_match_the_reduction() {
    let fixture = fixture();
    let mailbox = reduce(&fixture.entries);
    let snapshot = snapshot(&fixture.entries, "3rev000000000");
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache.replace_all(&snapshot).unwrap();

    assert_reads_match(&cache, &mailbox);

    // The cursor is the snapshot's, in its compact form.
    let cursor = cache.cursor().unwrap().expect("a cursor");
    assert_eq!(cursor.rev, "3rev000000000");
    assert_eq!(cursor.set_hash.digest(), snapshot.set_hash.digest());

    // Inbox messages are newest first.
    let inbox = cache.messages_in(&fixture.inbox).unwrap();
    assert_eq!(inbox.len(), 2);
    assert_eq!(inbox[0].logical_id, fixture.messages[1].0);
    assert_eq!(inbox[1].logical_id, fixture.messages[0].0);

    // Header columns wait for the body.
    assert_eq!(inbox[0].from_addr, None);
    assert_eq!(inbox[0].subject, None);
}

#[test]
fn incremental_matches_a_full_rebuild() {
    let fixture = fixture();
    let initial = snapshot(&fixture.entries, "3rev000000000");
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache.replace_all(&initial).unwrap();

    // Update the oldest message's record: its `deliveredAt` moves.
    let oldest = &fixture.messages[0].0;
    let (old_cid, new_record) = {
        let entry = fixture
            .entries
            .iter()
            .find(|entry| entry.rkey == *oldest)
            .expect("message record");
        let Record::Message(message) = &entry.record else {
            panic!("not a message record");
        };
        let mut updated = message.clone();
        updated.delivered_at = Some("2026-12-09T08:00:00Z".to_owned());
        (cid(&entry.record), Record::Message(updated))
    };
    let new_value = new_record.to_value();
    let new_cid = cid(&new_record);
    let update = (
        atproto_space::sync::RepoOp {
            rev: "3rev000000001".to_owned(),
            collection: comail::records::collection::MESSAGE.to_owned(),
            rkey: oldest.clone(),
            cid: Some(new_cid),
            prev: Some(old_cid),
        },
        Some(new_value),
    );

    // The records the incremental run should leave behind.
    let mut final_entries = fixture.entries.clone();
    final_entries
        .iter_mut()
        .find(|entry| entry.rkey == *oldest)
        .expect("message record")
        .record = new_record;

    // Move the middle message to the Archive in the same batch.
    let mailbox = reduce(&fixture.entries);
    let change = comail::intent::change(
        DID,
        &mailbox.messages[&fixture.messages[1].0],
        "move-second",
        &comail::Change::move_to(fixture.archive.clone()),
        "2026-12-10T10:00:00Z",
        "snapshot",
    )
    .unwrap();
    merge(&mut final_entries, &change);

    let mut ops = vec![update];
    for (rkey, record) in &change.writes {
        ops.push((
            atproto_space::sync::RepoOp {
                rev: "3rev000000001".to_owned(),
                collection: record.collection().to_owned(),
                rkey: rkey.clone(),
                cid: Some(cid(record)),
                prev: None,
            },
            Some(record.to_value()),
        ));
    }

    let expected = reduce(&final_entries);
    let head = snapshot(&final_entries, "3rev000000001");

    {
        let mut sync = cache.begin_sync().unwrap();
        let page: Vec<Op> = ops
            .iter()
            .map(|(op, value)| Op::new(op, value.as_ref()))
            .collect();
        assert_eq!(sync.apply_page(&page).unwrap(), ops.len());
        sync.finish(&head.commit).unwrap();
    }

    assert_reads_match(&cache, &expected);
    let incremental = view(&cache);
    assert_eq!(incremental.cursor.as_deref(), Some("3rev000000001"));

    cache.rebuild().unwrap();
    assert_eq!(view(&cache), incremental, "a rebuild gives the same rows");
    assert_reads_match(&cache, &expected);
}

#[test]
fn a_delete_op_restores_the_derived_tables() {
    let fixture = fixture();
    let initial = snapshot(&fixture.entries, "3rev000000000");
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache.replace_all(&initial).unwrap();

    // Move the middle message to the Archive.
    let mailbox = reduce(&fixture.entries);
    let change = comail::intent::change(
        DID,
        &mailbox.messages[&fixture.messages[1].0],
        "move-second",
        &comail::Change::move_to(fixture.archive.clone()),
        "2026-12-10T10:00:00Z",
        "snapshot",
    )
    .unwrap();
    let mut moved_entries = fixture.entries.clone();
    merge(&mut moved_entries, &change);
    let moved = snapshot(&moved_entries, "3rev000000001");
    let created: Vec<(atproto_space::sync::RepoOp, Option<serde_json::Value>)> = change
        .writes
        .iter()
        .map(|(rkey, record)| {
            (
                atproto_space::sync::RepoOp {
                    rev: "3rev000000001".to_owned(),
                    collection: record.collection().to_owned(),
                    rkey: rkey.clone(),
                    cid: Some(cid(record)),
                    prev: None,
                },
                Some(record.to_value()),
            )
        })
        .collect();
    {
        let mut sync = cache.begin_sync().unwrap();
        let page: Vec<Op> = created
            .iter()
            .map(|(op, value)| Op::new(op, value.as_ref()))
            .collect();
        assert_eq!(sync.apply_page(&page).unwrap(), created.len());
        sync.finish(&moved.commit).unwrap();
    }
    assert_reads_match(&cache, &reduce(&moved_entries));
    assert_eq!(cache.messages_in(&fixture.inbox).unwrap().len(), 1);

    // Delete those records again: the same records as before, a rev ahead.
    let deleted: Vec<(atproto_space::sync::RepoOp, Option<serde_json::Value>)> = created
        .iter()
        .map(|(op, _)| {
            (
                atproto_space::sync::RepoOp {
                    rev: "3rev000000002".to_owned(),
                    collection: op.collection.clone(),
                    rkey: op.rkey.clone(),
                    cid: None,
                    prev: op.cid.clone(),
                },
                None,
            )
        })
        .collect();
    let restored = snapshot(&fixture.entries, "3rev000000002");
    {
        let mut sync = cache.begin_sync().unwrap();
        let page: Vec<Op> = deleted
            .iter()
            .map(|(op, value)| Op::new(op, value.as_ref()))
            .collect();
        assert_eq!(sync.apply_page(&page).unwrap(), deleted.len());
        sync.finish(&restored.commit).unwrap();
    }

    assert_reads_match(&cache, &reduce(&fixture.entries));
    let incremental = view(&cache);
    assert_eq!(incremental.cursor.as_deref(), Some("3rev000000002"));
    cache.rebuild().unwrap();
    assert_eq!(view(&cache), incremental);
}

#[test]
fn a_wrong_prev_rolls_back_completely() {
    let fixture = fixture();
    let snapshot = snapshot(&fixture.entries, "3rev000000000");
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache.replace_all(&snapshot).unwrap();

    let before = view(&cache);
    let before_cursor = cache.cursor().unwrap().unwrap();
    let before_digest = before_cursor.set_hash.digest();

    let target = &fixture.messages[0].0;
    let entry = fixture
        .entries
        .iter()
        .find(|entry| entry.rkey == *target)
        .expect("message record");
    let op = atproto_space::sync::RepoOp {
        rev: "3rev000000001".to_owned(),
        collection: comail::records::collection::MESSAGE.to_owned(),
        rkey: target.clone(),
        cid: Some(cid(&entry.record)),
        prev: Some("bafyreiwrongwrongwrongwrongwrongwrongwrongwrong".to_owned()),
    };
    let value = entry.record.to_value();

    let error = {
        let mut sync = cache.begin_sync().unwrap();
        sync.apply_page(&[Op::new(&op, Some(&value))]).unwrap_err()
    };
    assert!(error.needs_full_recovery(), "{error}");

    assert_eq!(view(&cache), before);
    let cursor = cache.cursor().unwrap().unwrap();
    assert_eq!(cursor.rev, before_cursor.rev);
    assert_eq!(cursor.set_hash.digest(), before_digest);
}

#[test]
fn a_head_that_does_not_match_rolls_back_completely() {
    let fixture = fixture();
    let snapshot = snapshot(&fixture.entries, "3rev000000000");
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache.replace_all(&snapshot).unwrap();

    let before = view(&cache);
    let before_cursor = cache.cursor().unwrap().unwrap();
    let before_digest = before_cursor.set_hash.digest();

    let target = &fixture.messages[0].0;
    let entry = fixture
        .entries
        .iter()
        .find(|entry| entry.rkey == *target)
        .expect("message record");
    let op = atproto_space::sync::RepoOp {
        rev: "3rev000000001".to_owned(),
        collection: comail::records::collection::MESSAGE.to_owned(),
        rkey: target.clone(),
        cid: Some(cid(&entry.record)),
        prev: Some(cid(&entry.record)),
    };
    let value = entry.record.to_value();
    let head = Commit {
        ver: 1,
        repo: DID.to_owned(),
        space: comail::mailbox_space(DID),
        rev: "3rev000000001".to_owned(),
        data: vec![0; 32],
    };

    let error = {
        let mut sync = cache.begin_sync().unwrap();
        sync.apply_page(&[Op::new(&op, Some(&value))]).unwrap();
        sync.finish(&head).unwrap_err()
    };
    assert!(error.needs_full_recovery(), "{error}");

    assert_eq!(view(&cache), before);
    let cursor = cache.cursor().unwrap().unwrap();
    assert_eq!(cursor.rev, before_cursor.rev);
    assert_eq!(cursor.set_hash.digest(), before_digest);
}

#[test]
fn reopen_keeps_everything() {
    let fixture = fixture();
    let snapshot = snapshot(&fixture.entries, "3rev000000000");
    let dir = tempfile::tempdir().unwrap();
    let first = {
        let mut cache = Cache::open(dir.path(), DID).unwrap();
        cache.replace_all(&snapshot).unwrap();
        let (logical, body_cid, bytes) = &fixture.messages[0];
        cache.store_body(body_cid, bytes).unwrap();
        let before = view(&cache);
        assert_eq!(
            cache
                .message(logical)
                .unwrap()
                .unwrap()
                .from_addr
                .as_deref(),
            Some("s0@example.com")
        );
        before
    };

    let cache = Cache::open(dir.path(), DID).unwrap();
    assert_eq!(view(&cache), first);
    let cursor = cache.cursor().unwrap().unwrap();
    assert_eq!(cursor.rev, "3rev000000000");
    assert_eq!(
        cache.read_body(&fixture.messages[0].1).unwrap().unwrap(),
        fixture.messages[0].2
    );
}

#[test]
fn body_queue_orders_inbox_first_and_backs_off() {
    let fixture = fixture();
    let snapshot = snapshot(&fixture.entries, "3rev000000000");
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache.replace_all(&snapshot).unwrap();

    assert_eq!(cache.enqueue_bodies().unwrap(), 3);
    assert_eq!(cache.counts().unwrap().queued, 3);

    let batch = cache.next_batch(10).unwrap();
    assert_eq!(batch.len(), 3);
    // Inbox newest (message 1), then Inbox older (message 0), then Archive.
    assert_eq!(batch[0].cid, fixture.messages[1].1);
    assert_eq!(batch[1].cid, fixture.messages[0].1);
    assert_eq!(batch[2].cid, fixture.messages[2].1);

    // A failed download backs off: it is not offered again immediately.
    cache.failed(&batch[0].cid, "503").unwrap();
    let after = cache.next_batch(10).unwrap();
    assert!(
        !after.iter().any(|queued| queued.cid == batch[0].cid),
        "a failed body must back off"
    );

    // A good body is stored, its headers fill the row, and it leaves the queue.
    let (logical, body_cid, bytes) = &fixture.messages[0];
    cache.store_body(body_cid, bytes).unwrap();
    assert_eq!(
        cache.read_body(body_cid).unwrap().as_deref(),
        Some(&bytes[..])
    );
    let message = cache.message(logical).unwrap().unwrap();
    assert_eq!(message.from_addr.as_deref(), Some("s0@example.com"));
    assert_eq!(message.from_name.as_deref(), Some("Sender 0"));
    assert_eq!(message.subject.as_deref(), Some("Subject 0"));
    assert_eq!(
        message.snippet.as_deref(),
        Some("Hello number 0. A second line of body text.")
    );
    assert_eq!(message.has_attachments, Some(false));
    assert!(message.sent_at.is_some());
    assert!(
        !cache
            .next_batch(10)
            .unwrap()
            .iter()
            .any(|queued| queued.cid == **body_cid)
    );

    // A body that fails message_bytes is refused, and nothing is stored.
    let (_, bad_cid, _) = &fixture.messages[2];
    let error = cache.store_body(bad_cid, b"not the body").unwrap_err();
    assert!(!error.needs_full_recovery());
    assert!(cache.read_body(bad_cid).unwrap().is_none());
    assert!(
        cache
            .next_batch(10)
            .unwrap()
            .iter()
            .any(|queued| queued.cid == *bad_cid),
        "a refused body stays queued"
    );
}
