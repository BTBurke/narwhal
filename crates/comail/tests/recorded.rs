//! Checks against records dumped from a real comail test account. The dumps
//! hold real mail, so they live in the gitignored `testdata/comail/`; the test
//! does nothing when they're absent.

use std::path::PathBuf;

use comail::records::{Entry, Record};
use comail::{Mailbox, Role, validate};

const DID: &str = "did:plc:xripx34v4btov2oxh6na5z3s";

fn dir() -> PathBuf {
    // MAIL_TESTDATA (set by devenv.nix) points jj workspaces, which have no
    // gitignored files, at the main checkout's copy.
    std::env::var_os("MAIL_TESTDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata"))
        .join("comail")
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

/// A `getRepo` archive saved with the listing taken right after it
/// (`repo-N.star`, `dump-N.jsonl`) and its `getLatestCommit` answer.
#[test]
fn snapshot_matches_listing_and_commit() {
    let star_path = dir().join("repo-4.star");
    let Ok(star) = std::fs::read(&star_path) else {
        return;
    };
    let snapshot = comail::snapshot::read(DID, &star).unwrap();

    let commit: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir().join("repo-4.commit.json")).unwrap())
            .unwrap();
    assert_eq!(
        snapshot.commit.rev,
        commit["commit"]["rev"].as_str().unwrap()
    );

    // Same records, same values, same CIDs as listRecords reported.
    let listing = std::fs::read_to_string(dir().join("dump-4.jsonl")).unwrap();
    let listed: Vec<(Entry, String)> = listing
        .lines()
        .map(|line| {
            let item: serde_json::Value = serde_json::from_str(line).unwrap();
            (
                Entry::from_list_item(&item).unwrap(),
                item["cid"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let mut from_star = snapshot.entries.clone();
    let mut from_list = listed;
    // Attempt and result records share a key, so order by collection too.
    from_star.sort_by(|a, b| {
        (a.0.record.collection(), &a.0.rkey).cmp(&(b.0.record.collection(), &b.0.rkey))
    });
    from_list.sort_by(|a, b| {
        (a.0.record.collection(), &a.0.rkey).cmp(&(b.0.record.collection(), &b.0.rkey))
    });
    assert_eq!(from_star, from_list);

    let mailbox = Mailbox::reduce(DID, snapshot.entries.into_iter().map(|(entry, _)| entry));
    assert!(mailbox.problems.is_empty(), "{:?}", mailbox.problems);
}

#[test]
fn snapshot_refuses_a_tampered_archive() {
    let Ok(mut star) = std::fs::read(dir().join("repo-4.star")) else {
        return;
    };
    // Flip one byte inside the last record's value.
    let at = star.len() - 10;
    star[at] ^= 0x01;
    assert!(comail::snapshot::read(DID, &star).is_err());
    let Ok(star) = std::fs::read(dir().join("repo-4.star")) else {
        return;
    };
    assert!(comail::snapshot::read("did:plc:someoneelse", &star).is_err());
}
