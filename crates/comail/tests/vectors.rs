//! Keys and digests checked against records comail wrote for a test account
//! (hashes and ids only, no message content), and mailbox flows on a
//! synthetic mailbox.

use comail::ids::{self, Role};
use comail::intent::{self, Change};
use comail::records::{Entry, Record};
use comail::{BlobRef, Mailbox};
use serde_json::json;

const DID: &str = "did:plc:xripx34v4btov2oxh6na5z3s";

#[test]
fn standard_folder_ids() {
    let expected = [
        (
            Role::Inbox,
            "folder-c8dd391702c557f0cb051929b568db8489996e8946190d18a2cd51ce9c59e279",
        ),
        (
            Role::Archive,
            "folder-321851a96806a5b91014256085e4c4f0d1a750b6e650c08b5aa8157900a24eba",
        ),
        (
            Role::Drafts,
            "folder-e99e51d13541e002d6990a646f8f78dd12c83e999891da74b3180c5e13140a50",
        ),
        (
            Role::Sent,
            "folder-1b76cc0566460ac645fa650869bf4ff6d2882551e32a9b507f79dacbead7c89a",
        ),
        (
            Role::Junk,
            "folder-38441456e670d1642cd66abfac38e4c0123e5037cd47227633e25a7427e15c51",
        ),
        (
            Role::Trash,
            "folder-9dcc2ca6894115adc93bd6f63c4d1b0f7e20522584ec101270cf53c8ba14ae95",
        ),
        (
            Role::Important,
            "folder-234dcc4bb9b9bbcbbc733caa5aa2d0c1754051d5a3f277c6af3a4e4a5071277b",
        ),
    ];
    for (role, id) in expected {
        assert_eq!(ids::standard_folder_id(DID, role), id, "{role:?}");
        assert_eq!(ids::standard_role(DID, id), Some(role));
    }
}

fn decode(collection: &str, rkey: &str, value: serde_json::Value) -> Entry {
    let entry = Entry {
        rkey: rkey.into(),
        record: Record::decode(collection, &value).unwrap(),
    };
    comail::validate::validate(DID, &entry.rkey, &entry.record).unwrap();
    entry
}

#[test]
fn recorded_keys() {
    // An inbound message's first revision and its claim, then the webmail
    // marking it read.
    decode(
        "email.atmos.messageStateRevision",
        "state-96b104517ee3ec6f8728f2f77a8c67be2df47a6b5db84323e60a04d7968b8eab",
        json!({"$type":"email.atmos.messageStateRevision","parents":[],"version":"sha256-749279fc039c4ccb6bd97a67e59fa288e29d810a7aa9b4e5746aa5f06e39bd9b","revision":1,"createdAt":"2026-12-08T14:18:23.503808568Z","mailboxIds":["folder-c8dd391702c557f0cb051929b568db8489996e8946190d18a2cd51ce9c59e279"],"operationId":"initial","logicalMessageId":"sha256-749279fc039c4ccb6bd97a67e59fa288e29d810a7aa9b4e5746aa5f06e39bd9b"}),
    );
    decode(
        "email.atmos.messageStateOperation",
        "operation-ed450834e56889286dc4f35c52212b38095fd77ae0300f7548cfd5640c8c31c2",
        json!({"$type":"email.atmos.messageStateOperation","operationId":"initial","revisionRkey":"state-96b104517ee3ec6f8728f2f77a8c67be2df47a6b5db84323e60a04d7968b8eab","requestDigest":"sha256-628860d3bbe47032c7a32401d4d96c60b0032dab2c053d62ab9486f9a44406d5","logicalMessageId":"sha256-749279fc039c4ccb6bd97a67e59fa288e29d810a7aa9b4e5746aa5f06e39bd9b"}),
    );
    decode(
        "email.atmos.messageStateRevision",
        "state-e4306572f359d122e6ac8fa6dea07372ac3ff54b0ebabfe5a6b3a10b865f051c",
        json!({"$type":"email.atmos.messageStateRevision","parents":["state-96b104517ee3ec6f8728f2f77a8c67be2df47a6b5db84323e60a04d7968b8eab"],"version":"sha256-749279fc039c4ccb6bd97a67e59fa288e29d810a7aa9b4e5746aa5f06e39bd9b","keywords":[{"name":"$seen","present":true}],"revision":2,"createdAt":"2026-12-08T14:18:41.66764042Z","mailboxIds":["folder-c8dd391702c557f0cb051929b568db8489996e8946190d18a2cd51ce9c59e279"],"operationId":"b7a927b0-c610-4725-b632-6408e804f273","deletePending":false,"logicalMessageId":"sha256-749279fc039c4ccb6bd97a67e59fa288e29d810a7aa9b4e5746aa5f06e39bd9b"}),
    );
    // A standard folder's first revision and two folder claims.
    decode(
        "email.atmos.folderRevision",
        "folder-state-27184eae67901fbac3f2870a2f485b67e8ecc645e7b0c5f04ce5992acdcaaa6b",
        json!({"name":"Inbox","role":"inbox","$type":"email.atmos.folderRevision","parents":[],"folderId":"folder-c8dd391702c557f0cb051929b568db8489996e8946190d18a2cd51ce9c59e279","revision":1,"createdAt":"2026-12-08T14:13:24.930007641Z","operationId":"initial"}),
    );
    decode(
        "email.atmos.folderOperation",
        "folder-operation-e0cb48724bef4b11061609bd18c4c895f22c1cf6024c7d03ee4ce86662593c9e",
        json!({"$type":"email.atmos.folderOperation","folderId":"folder-1b76cc0566460ac645fa650869bf4ff6d2882551e32a9b507f79dacbead7c89a","operationId":"initial","revisionRkey":"folder-state-ab1bd8e17e8dccabdfd5b066811baf76dfa3531305c7fcf2965f0a2eb7ab6168"}),
    );
}

#[test]
fn strict_decoding() {
    let base = json!({"$type":"email.atmos.folderOperation","folderId":"folder-1b76cc0566460ac645fa650869bf4ff6d2882551e32a9b507f79dacbead7c89a","operationId":"initial","revisionRkey":"folder-state-ab1bd8e17e8dccabdfd5b066811baf76dfa3531305c7fcf2965f0a2eb7ab6168"});
    let mut extra = base.clone();
    extra["note"] = json!("x");
    let mut null = base.clone();
    null["operationId"] = serde_json::Value::Null;
    let mut missing = base.clone();
    missing.as_object_mut().unwrap().remove("revisionRkey");
    let mut wrong_type = base.clone();
    wrong_type["$type"] = json!("email.atmos.folderRevision");
    for bad in [extra, null, missing, wrong_type] {
        assert!(
            Record::decode("email.atmos.folderOperation", &bad).is_err(),
            "{bad}"
        );
    }
    // A tampered record no longer matches its key.
    let mut renamed = Record::decode("email.atmos.folderOperation", &base).unwrap();
    if let Record::FolderOperation(op) = &mut renamed {
        op.operation_id = "other".into();
    }
    assert!(
        comail::validate::validate(
            DID,
            "folder-operation-e0cb48724bef4b11061609bd18c4c895f22c1cf6024c7d03ee4ce86662593c9e",
            &renamed
        )
        .is_err()
    );
}

#[test]
fn timestamps() {
    let at: jiff::Timestamp = "2026-12-08T14:18:41.667640420Z".parse().unwrap();
    assert_eq!(intent::timestamp(at), "2026-12-08T14:18:41.66764042Z");
    let whole: jiff::Timestamp = "2020-02-03T04:05:06Z".parse().unwrap();
    assert_eq!(intent::timestamp(whole), "2020-02-03T04:05:06Z");
}

const T0: &str = "2026-12-08T10:00:00Z";

fn raw(subject: &str) -> Vec<u8> {
    format!("From: <a@example.com>\r\nTo: <b@example.com>\r\nSubject: {subject}\r\n\r\nhello\r\n")
        .into_bytes()
}

/// A synthetic mailbox: the standard folders and one inbound message.
fn mailbox_with_one_message() -> (Vec<Entry>, String) {
    let mut entries = Vec::new();
    let mut add = |batch: comail::Batch| {
        entries.extend(
            batch
                .writes
                .into_iter()
                .map(|(rkey, record)| Entry { rkey, record }),
        );
    };
    add(intent::standard_folders(DID, T0).unwrap());
    let bytes = raw("one");
    add(intent::store_inbound(
        DID,
        &bytes,
        BlobRef::for_message(&bytes),
        "2026-12-08T10:01:00Z",
    )
    .unwrap());
    let logical = ids::delivery_fingerprint(DID, "", &bytes);
    (entries, logical)
}

fn apply(entries: &mut Vec<Entry>, batch: comail::Batch) {
    entries.extend(
        batch
            .writes
            .into_iter()
            .map(|(rkey, record)| Entry { rkey, record }),
    );
}

#[test]
fn inbound_message_lands_in_inbox() {
    let (entries, logical) = mailbox_with_one_message();
    let mailbox = Mailbox::reduce(DID, entries);
    assert!(mailbox.problems.is_empty(), "{:?}", mailbox.problems);
    assert_eq!(mailbox.live_folders().len(), 7);
    let inbox = mailbox.folder(Role::Inbox).unwrap();
    let messages = mailbox.messages_in(&inbox.folder_id);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].0.logical_message_id, logical);
    assert!(messages[0].0.keywords.is_empty());
}

#[test]
fn inbound_matches_comails_relay_digest() {
    // The relay's store request: no source key, Inbox by role, no keywords.
    let bytes = raw("digest");
    let batch = intent::store_inbound(DID, &bytes, BlobRef::for_message(&bytes), T0).unwrap();
    let Record::MessageOperation(claim) = &batch.writes[2].1 else {
        panic!()
    };
    assert_eq!(
        claim.request_digest,
        ids::store_request_digest(
            DID,
            "",
            &[ids::FolderSelection::standard(Role::Inbox)],
            &[],
            &bytes
        )
    );
}

#[test]
fn move_and_flag() {
    let (mut entries, logical) = mailbox_with_one_message();
    let state = Mailbox::reduce(DID, entries.clone()).messages[&logical].clone();
    let archive = ids::standard_folder_id(DID, Role::Archive);
    apply(
        &mut entries,
        intent::change(
            DID,
            &state,
            "op-move",
            &Change::move_to(&archive),
            T0,
            "rev1",
        )
        .unwrap(),
    );

    let state = Mailbox::reduce(DID, entries.clone()).messages[&logical].clone();
    assert_eq!(state.mailbox_ids, vec![archive.clone()]);
    assert_eq!(state.height, 2);
    apply(
        &mut entries,
        intent::change(
            DID,
            &state,
            "op-seen",
            &Change::keyword("$seen", true),
            T0,
            "rev2",
        )
        .unwrap(),
    );

    let mailbox = Mailbox::reduce(DID, entries);
    assert!(mailbox.problems.is_empty(), "{:?}", mailbox.problems);
    let state = &mailbox.messages[&logical];
    assert_eq!(state.mailbox_ids, vec![archive]);
    assert_eq!(state.keywords, vec!["$seen"]);
    assert_eq!(state.heads.len(), 1);
}

#[test]
fn concurrent_changes_to_different_fields_both_survive() {
    let (mut entries, logical) = mailbox_with_one_message();
    let state = Mailbox::reduce(DID, entries.clone()).messages[&logical].clone();
    let archive = ids::standard_folder_id(DID, Role::Archive);
    // Two writers build on the same head without seeing each other.
    apply(
        &mut entries,
        intent::change(DID, &state, "zzz-move", &Change::move_to(&archive), T0, "r").unwrap(),
    );
    apply(
        &mut entries,
        intent::change(
            DID,
            &state,
            "aaa-seen",
            &Change::keyword("$seen", true),
            T0,
            "r",
        )
        .unwrap(),
    );
    let state = Mailbox::reduce(DID, entries.clone()).messages[&logical].clone();
    assert_eq!(state.heads.len(), 2);
    assert_eq!(state.mailbox_ids, vec![archive.clone()]);
    assert_eq!(state.keywords, vec!["$seen"]);

    // The next change joins both heads.
    apply(
        &mut entries,
        intent::change(
            DID,
            &state,
            "op-flag",
            &Change::keyword("$flagged", true),
            T0,
            "r",
        )
        .unwrap(),
    );
    let state = &Mailbox::reduce(DID, entries).messages[&logical];
    assert_eq!(state.heads.len(), 1);
    assert_eq!(state.height, 3);
    assert_eq!(state.keywords, vec!["$flagged", "$seen"]);
}

#[test]
fn concurrent_full_state_write_wins_by_operation_id() {
    // What comail's webmail does: every revision carries the full state. A
    // concurrent one with a later operation id undoes our move.
    let (mut entries, logical) = mailbox_with_one_message();
    let state = Mailbox::reduce(DID, entries.clone()).messages[&logical].clone();
    let archive = ids::standard_folder_id(DID, Role::Archive);
    let inbox = ids::standard_folder_id(DID, Role::Inbox);
    apply(
        &mut entries,
        intent::change(DID, &state, "aaa-move", &Change::move_to(&archive), T0, "r").unwrap(),
    );
    let full_state = Change {
        mailbox_ids: Some(vec![inbox.clone()]),
        keywords: vec![("$seen".into(), true)],
        version: Some(state.version.clone()),
        delete_pending: Some(false),
        tombstone: false,
    };
    apply(
        &mut entries,
        intent::change(DID, &state, "zzz-webmail", &full_state, T0, "r").unwrap(),
    );
    let state = &Mailbox::reduce(DID, entries).messages[&logical];
    assert_eq!(state.mailbox_ids, vec![inbox]);
}

#[test]
fn deletion_sticks() {
    let (mut entries, logical) = mailbox_with_one_message();
    let state = Mailbox::reduce(DID, entries.clone()).messages[&logical].clone();
    apply(
        &mut entries,
        intent::change(DID, &state, "op-delete", &Change::delete(), T0, "r").unwrap(),
    );
    let mailbox = Mailbox::reduce(DID, entries);
    let state = &mailbox.messages[&logical];
    assert!(state.tombstone);
    assert_eq!(mailbox.live_messages().count(), 0);
    assert!(
        intent::change(
            DID,
            state,
            "op-after",
            &Change::keyword("$seen", true),
            T0,
            "r"
        )
        .is_err()
    );
}

#[test]
fn refuses_bad_changes() {
    let (entries, logical) = mailbox_with_one_message();
    let state = Mailbox::reduce(DID, entries).messages[&logical].clone();
    assert!(
        intent::change(DID, &state, "op", &Change::default(), T0, "r").is_err(),
        "empty change"
    );
    assert!(
        intent::change(
            DID,
            &state,
            "has space",
            &Change::keyword("$seen", true),
            T0,
            "r"
        )
        .is_err()
    );
    let not_rfc3339 = intent::change(
        DID,
        &state,
        "op",
        &Change::keyword("$seen", true),
        "yesterday",
        "r",
    );
    assert!(not_rfc3339.is_err());
    let bytes = raw("x");
    assert!(
        intent::store_inbound(DID, &bytes, BlobRef::for_message(b"other"), T0).is_err(),
        "blob mismatch"
    );
}

#[test]
fn broken_graph_is_reported_not_fatal() {
    let (mut entries, logical) = mailbox_with_one_message();
    let bytes = raw("two");
    apply(
        &mut entries,
        intent::store_inbound(DID, &bytes, BlobRef::for_message(&bytes), T0).unwrap(),
    );
    // Drop the first message's claim: its graph is incomplete.
    entries.retain(
        |e| !matches!(&e.record, Record::MessageOperation(op) if op.logical_message_id == logical),
    );
    let mailbox = Mailbox::reduce(DID, entries);
    assert_eq!(mailbox.problems.len(), 1);
    assert_eq!(mailbox.problems[0].subject, logical);
    assert_eq!(mailbox.live_messages().count(), 1);
}

#[test]
fn sent_copy_and_intent() {
    let bytes = raw("sent");
    let operation = "8a98d1bf-0000-4000-8000-000000000000";
    let source_key = format!("webmail-send:{operation}");
    let copy = intent::store_sent_copy(DID, &bytes, BlobRef::for_message(&bytes), &source_key, T0)
        .unwrap();
    let Record::Message(message) = &copy.writes[0].1 else {
        panic!()
    };
    let batch = intent::submission_intent(
        DID,
        operation,
        &message.logical_message_id,
        &message.delivery_fingerprint,
        "me@comail.at",
        &["you@example.com".to_owned()],
        "2026-12-08T10:00:03Z",
    )
    .unwrap();
    assert_eq!(
        batch.writes[0].0,
        ids::submission_intent_rkey(DID, operation)
    );
    let input = batch.apply_writes_input(DID);
    assert_eq!(input["validate"], json!(false));
    assert_eq!(
        input["writes"][0]["collection"],
        json!("email.atmos.submissionIntent")
    );
}
