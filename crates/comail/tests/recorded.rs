//! Checks against records dumped from a real comail test account. The dumps
//! hold real mail, so they live in the gitignored `testdata/comail/`; the test
//! does nothing when they're absent.

use std::path::PathBuf;

use comail::records::{Entry, Record};
use comail::{Mailbox, Role, validate};

const DID: &str = "did:plc:xripx34v4btov2oxh6na5z3s";

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/comail")
}

/// Every dump, with its entries.
fn dumps() -> Vec<(String, Vec<Entry>)> {
    let Ok(files) = std::fs::read_dir(dir()) else {
        return vec![];
    };
    let mut dumps: Vec<(String, Vec<Entry>)> = files
        .filter_map(Result::ok)
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            let entries = text
                .lines()
                .map(|line| {
                    let item: serde_json::Value = serde_json::from_str(line).unwrap();
                    Entry::from_list_item(&item)
                        .unwrap_or_else(|e| panic!("{}: {e}: {line}", path.display()))
                })
                .collect();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                entries,
            )
        })
        .collect();
    dumps.sort_by(|a, b| a.0.cmp(&b.0));
    dumps
}

#[test]
fn every_record_validates() {
    for (name, entries) in dumps() {
        for entry in &entries {
            validate::validate(DID, &entry.rkey, &entry.record).unwrap_or_else(|e| {
                panic!("{name}: {} {}: {e}", entry.record.collection(), entry.rkey)
            });
        }
    }
}

#[test]
fn message_bytes_match() {
    let blobs = dir().join("blobs");
    let mut checked = 0;
    for (_, entries) in dumps() {
        for entry in entries {
            let Record::Message(message) = &entry.record else {
                continue;
            };
            let Ok(raw) = std::fs::read(blobs.join(format!("{}.eml", message.raw.link.cid))) else {
                continue;
            };
            validate::message_bytes(DID, message, &raw)
                .unwrap_or_else(|e| panic!("{}: {e}", entry.rkey));
            checked += 1;
        }
    }
    if dir().exists() {
        assert!(checked > 0, "no blobs found to check");
    }
}

#[test]
fn latest_dump_reduces_to_what_the_webmail_showed() {
    let Some((name, entries)) = dumps().pop() else {
        return;
    };
    let mailbox = Mailbox::reduce(DID, entries);
    assert!(
        mailbox.problems.is_empty(),
        "{name}: {:?}",
        mailbox.problems
    );
    assert_eq!(mailbox.live_folders().len(), 7, "{name}");

    // The draft that was sent got deleted; its versions stay but nothing is live.
    let draft = "sha256-4a9b3e964f6a58b686a687b9cc07eff9f985d1f75c2290a86713dcdb2b1bd8b4";
    assert!(mailbox.messages[draft].tombstone, "{name}");

    // The message we wrote by hand is in the Inbox, read in the webmail.
    let ours = "sha256-448c2e5feaebace9fa62462d2523bec8125d653f2f92fb9c237c0006b6c8cc58";
    let inbox = mailbox.folder(Role::Inbox).unwrap();
    let state = &mailbox.messages[ours];
    assert_eq!(state.mailbox_ids, vec![inbox.folder_id.clone()]);
    assert!(state.has_keyword("$seen"), "{name}");

    let sent = mailbox.folder(Role::Sent).unwrap();
    for (state, message) in mailbox.messages_in(&sent.folder_id) {
        assert_eq!(message.initial_mailbox, "Sent");
        assert!(state.has_keyword("$seen"));
    }
    eprintln!(
        "{name}: {} live messages, inbox {}, sent {}",
        mailbox.live_messages().count(),
        mailbox.messages_in(&inbox.folder_id).len(),
        mailbox.messages_in(&sent.folder_id).len()
    );
}
