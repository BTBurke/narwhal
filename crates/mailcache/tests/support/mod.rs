#![allow(dead_code)]

//! Helpers shared by the tests: a small synthetic comail mailbox, CIDs, and
//! snapshots built the way the sync protocol folds records.

use std::collections::{BTreeMap, BTreeSet};

use atproto_space::commit::Commit;
use atproto_space::set_hash::{LtHash, SetHash, record_element_bytes};
use comail::{Batch, Entry, Mailbox, Record, Role};

pub const DID: &str = "did:plc:cachetest1234567890abcdef";
pub const CREATED_AT: &str = "2026-12-01T09:00:00Z";

pub fn cid(record: &Record) -> String {
    atproto_dasl::atproto_json::compute_cid(&record.to_value())
        .expect("record encodes")
        .to_string()
}

pub fn snapshot(entries: &[Entry], rev: &str) -> comail::Snapshot {
    let mut set_hash = LtHash::empty();
    let mut with_cids = Vec::new();
    for entry in entries {
        let record_cid = cid(&entry.record);
        set_hash.add(&record_element_bytes(
            entry.record.collection(),
            &entry.rkey,
            &record_cid,
        ));
        with_cids.push((entry.clone(), record_cid));
    }
    comail::Snapshot {
        commit: Commit {
            ver: 1,
            repo: DID.to_owned(),
            space: comail::mailbox_space(DID),
            rev: rev.to_owned(),
            data: set_hash.digest(),
        },
        set_hash,
        entries: with_cids,
    }
}

pub fn entries_of(batch: &Batch) -> Vec<Entry> {
    batch
        .writes
        .iter()
        .map(|(rkey, record)| Entry {
            rkey: rkey.clone(),
            record: record.clone(),
        })
        .collect()
}

pub fn merge(entries: &mut Vec<Entry>, batch: &Batch) {
    for (rkey, record) in &batch.writes {
        if let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry.rkey == *rkey && entry.record.collection() == record.collection())
        {
            entry.record = record.clone();
        } else {
            entries.push(Entry {
                rkey: rkey.clone(),
                record: record.clone(),
            });
        }
    }
}

pub fn raw(seq: usize) -> Vec<u8> {
    format!(
        "From: Sender {seq} <s{seq}@example.com>\r\n\
         To: Me <me@example.com>\r\n\
         Subject: Subject {seq}\r\n\
         Date: Tue, 08 Dec 2026 14:0{seq}:00 +0000\r\n\
         Message-ID: <{seq}@example.com>\r\n\
         \r\n\
         Hello number {seq}.\r\n\
         A second line of body text.\r\n"
    )
    .into_bytes()
}

pub struct MailboxFixture {
    pub entries: Vec<Entry>,
    /// `(logical id, body CID, raw bytes)` for each message.
    pub messages: Vec<(String, String, Vec<u8>)>,
    pub inbox: String,
    pub archive: String,
}

/// Seven folders, three messages delivered a day apart, the newest moved to
/// the Archive. The bodies are not in the cache: the tests store them.
pub fn fixture() -> MailboxFixture {
    let mut entries = entries_of(&comail::intent::standard_folders(DID, CREATED_AT).unwrap());
    let inbox = comail::ids::standard_folder_id(DID, Role::Inbox);
    let archive = comail::ids::standard_folder_id(DID, Role::Archive);

    let mut messages = Vec::new();
    for seq in 0..3 {
        let raw = raw(seq);
        let at = format!("2026-12-0{}T10:00:00Z", seq + 1);
        let batch =
            comail::intent::store_inbound(DID, &raw, comail::BlobRef::for_message(&raw), &at)
                .unwrap();
        let logical = match &batch.writes[0].1 {
            Record::Message(message) => message.logical_message_id.clone(),
            _ => unreachable!(),
        };
        let blob = comail::BlobRef::for_message(&raw).link.cid;
        messages.push((logical, blob, raw));
        merge(&mut entries, &batch);
    }

    let mailbox = Mailbox::reduce(DID, entries.clone());
    let newest = &messages[2].0;
    let change = comail::intent::change(
        DID,
        &mailbox.messages[newest],
        "move-archive",
        &comail::Change::move_to(archive.clone()),
        "2026-12-04T10:00:00Z",
        "snapshot",
    )
    .unwrap();
    merge(&mut entries, &change);

    MailboxFixture {
        entries,
        messages,
        inbox,
        archive,
    }
}

pub fn reduce(entries: &[Entry]) -> Mailbox {
    Mailbox::reduce(DID, entries.iter().cloned())
}

/// A read-only view of what the cache shows, so a test can compare two stores
/// or a store with `Mailbox::reduce`.
#[derive(Debug, PartialEq, Eq)]
pub struct View {
    pub folders: Vec<mailcache::Folder>,
    pub messages: Vec<mailcache::MessageSummary>,
    pub by_folder: BTreeMap<String, Vec<String>>,
    pub counts: mailcache::Counts,
    pub cursor: Option<String>,
}

pub fn view(cache: &mailcache::Cache) -> View {
    let folders = cache.folders().unwrap();
    let mut messages = Vec::new();
    let mut by_folder = BTreeMap::new();
    for folder in &folders {
        let list = cache.messages_in(&folder.folder_id).unwrap();
        by_folder.insert(
            folder.folder_id.clone(),
            list.iter().map(|m| m.logical_id.clone()).collect(),
        );
        for message in list {
            if !messages
                .iter()
                .any(|m: &mailcache::MessageSummary| m.logical_id == message.logical_id)
            {
                messages.push(message);
            }
        }
    }
    // Include tombstoned messages too, which no folder lists.
    for message in &messages_from_all(cache, &folders) {
        if !messages.iter().any(|m| m.logical_id == message.logical_id) {
            messages.push(message.clone());
        }
    }
    messages.sort_by(|a, b| a.logical_id.cmp(&b.logical_id));
    View {
        folders,
        messages,
        by_folder,
        counts: cache.counts().unwrap(),
        cursor: cache.cursor().unwrap().map(|cursor| cursor.rev),
    }
}

fn messages_from_all(
    cache: &mailcache::Cache,
    folders: &[mailcache::Folder],
) -> Vec<mailcache::MessageSummary> {
    // `Cache` has no "every message" read; the live sets plus direct lookups
    // cover what the tests compare.
    let mut out = Vec::new();
    for folder in folders {
        for message in cache.messages_in(&folder.folder_id).unwrap() {
            out.push(message);
        }
    }
    out
}

/// The message ids a `Mailbox` has in a folder, live only.
pub fn mailbox_folder(mailbox: &Mailbox, folder_id: &str) -> Vec<String> {
    let mut ids: Vec<String> = mailbox
        .messages_in(folder_id)
        .iter()
        .map(|(state, _)| state.logical_message_id.clone())
        .collect();
    ids.sort();
    ids
}

pub fn cid_set(entries: &[Entry]) -> BTreeSet<String> {
    entries
        .iter()
        .map(|entry| format!("{}/{}", entry.record.collection(), entry.rkey))
        .collect()
}
