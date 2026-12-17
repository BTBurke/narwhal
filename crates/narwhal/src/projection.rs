//! The local store's mailbox as the rest of the app sees it.
//!
//! One [`mailcache::Cache`] becomes one account's folders and messages in a
//! [`fixtures::MailStore`]. The projection is the only owner of the two-way
//! ids: the UI's [`MessageId`]s and [`MailboxId`]s map to comail's logical
//! message ids and folder ids, which writes need.
//!
//! Re-projecting after a sync keeps a message's [`MessageId`] for as long as
//! its logical id is live, so the selection and the open message survive a
//! sync. Messages that disappeared are removed from the store. Bodies are
//! read only when they are new or their CID changed; [`Projection::refresh_body`]
//! updates the messages a single body arrival filled in.
//!
//! No gpui here: the projection is plain data and is tested without a window.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use fixtures::{
    Attachment, ContactId, Flags, ImportedMessage, MailStore, MailboxId, MailboxRole, MessageId,
};
use jiff::Timestamp;
use mailcache::{Cache, MessageSummary};

/// One account in a [`MailStore`], and the ids that connect it to comail.
#[derive(Default)]
pub struct Projection {
    mailbox_by_folder: HashMap<String, MailboxId>,
    folder_by_mailbox: HashMap<MailboxId, String>,
    message_by_logical: HashMap<String, MessageId>,
    logical_by_message: HashMap<MessageId, String>,
    body_by_message: HashMap<MessageId, String>,
}

impl Projection {
    pub fn new() -> Projection {
        Projection::default()
    }

    /// Project every live folder and message into `store`.
    ///
    /// Folder mappings are kept forever (a folder that comes back gets the
    /// same [`MailboxId`]); a standard folder adopts the store's folder with
    /// the same role if one exists. Messages that are no longer live are
    /// destroyed and forgotten.
    pub fn project(&mut self, cache: &Cache, store: &mut MailStore) -> mailcache::Result<()> {
        let folders = cache.folders()?;
        let mut live_folders = Vec::new();
        for folder in &folders {
            if !folder.live {
                continue;
            }
            let role = role_of(folder.role.as_deref());
            let known = self.mailbox_by_folder.get(&folder.folder_id).copied();
            let mailbox = match known {
                Some(id) => {
                    store.update_mailbox(id, None, &folder.name, role);
                    id
                }
                None => {
                    // The standard folders an empty store starts with stand
                    // in for the account's, so the UI has an Inbox before the
                    // first sync commits.
                    let adopt = role.and_then(|role| {
                        store
                            .mailboxes()
                            .iter()
                            .find(|mailbox| {
                                mailbox.role == Some(role)
                                    && !self.folder_by_mailbox.contains_key(&mailbox.id)
                            })
                            .map(|mailbox| mailbox.id)
                    });
                    let id = match adopt {
                        Some(id) => {
                            store.update_mailbox(id, None, &folder.name, role);
                            id
                        }
                        None => store.add_mailbox(None, &folder.name, role),
                    };
                    self.mailbox_by_folder.insert(folder.folder_id.clone(), id);
                    self.folder_by_mailbox.insert(id, folder.folder_id.clone());
                    id
                }
            };
            live_folders.push((folder.folder_id.clone(), mailbox));
        }

        let mut present = HashSet::new();
        for (folder_id, mailbox) in live_folders {
            for summary in cache.messages_in(&folder_id)? {
                if !present.insert(summary.logical_id.clone()) {
                    // A message in more than one folder: the first folder in
                    // comail's order (standard roles first) owns its row.
                    continue;
                }
                self.upsert(cache, store, mailbox, &summary)?;
            }
        }

        let gone: Vec<(MessageId, String)> = self
            .logical_by_message
            .iter()
            .filter(|(_, logical)| !present.contains(*logical))
            .map(|(id, logical)| (*id, logical.clone()))
            .collect();
        for (id, logical) in gone {
            store.destroy(id);
            self.logical_by_message.remove(&id);
            self.message_by_logical.remove(&logical);
            self.body_by_message.remove(&id);
        }
        Ok(())
    }

    /// Update the messages whose body `cid` is, after a [`mailcache`] body
    /// arrived. Returns the message ids that changed.
    pub fn refresh_body(
        &mut self,
        cache: &Cache,
        store: &mut MailStore,
        cid: &str,
    ) -> Vec<MessageId> {
        let ids: Vec<MessageId> = self
            .body_by_message
            .iter()
            .filter(|(_, body)| body.as_str() == cid)
            .map(|(id, _)| *id)
            .collect();
        let mut refreshed = Vec::new();
        for id in ids {
            let Some(logical) = self.logical_by_message.get(&id).cloned() else {
                continue;
            };
            let Ok(Some(summary)) = cache.message(&logical) else {
                continue;
            };
            if !summary.live {
                continue;
            }
            let Ok(Some(bytes)) = cache.read_body(&summary.blob_cid) else {
                continue;
            };
            let raw: Arc<[u8]> = Arc::from(bytes);
            let parsed = Parsed::from_raw(&raw);
            let message = imported(&summary, raw, parsed);
            let mailbox = store.message(id).mailbox;
            store.replace_message(id, mailbox, message);
            self.body_by_message.insert(id, summary.blob_cid);
            refreshed.push(id);
        }
        refreshed
    }

    /// The comail logical id behind a message.
    // The write commands the coordinator adds next use these; today the
    // projection itself and the tests are the only callers.
    #[allow(dead_code)]
    pub fn logical_id(&self, id: MessageId) -> Option<&str> {
        self.logical_by_message.get(&id).map(String::as_str)
    }

    /// The message with a comail logical id, if it is projected.
    #[allow(dead_code)]
    pub fn message_id(&self, logical_id: &str) -> Option<MessageId> {
        self.message_by_logical.get(logical_id).copied()
    }

    /// The comail folder id behind a mailbox.
    #[allow(dead_code)]
    pub fn folder_id(&self, id: MailboxId) -> Option<&str> {
        self.folder_by_mailbox.get(&id).map(String::as_str)
    }

    /// The mailbox for a comail folder id, if it is projected.
    #[allow(dead_code)]
    pub fn mailbox_id(&self, folder_id: &str) -> Option<MailboxId> {
        self.mailbox_by_folder.get(folder_id).copied()
    }

    /// The body CID of a projected message, whether or not it is stored yet.
    pub fn body_cid(&self, id: MessageId) -> Option<&str> {
        self.body_by_message.get(&id).map(String::as_str)
    }

    fn upsert(
        &mut self,
        cache: &Cache,
        store: &mut MailStore,
        mailbox: MailboxId,
        summary: &MessageSummary,
    ) -> mailcache::Result<()> {
        let existing = self.message_by_logical.get(&summary.logical_id).copied();
        let same_body =
            existing.is_some_and(|id| self.body_by_message.get(&id) == Some(&summary.blob_cid));
        let body_here = existing.is_some_and(|id| store.raw(id).is_some_and(|raw| !raw.is_empty()));
        let (raw, parsed) = if same_body && body_here {
            let id = existing.expect("checked above");
            let raw = store.raw(id).unwrap_or_else(|| Arc::from(Vec::new()));
            (raw, Parsed::already_in(store, id))
        } else {
            match cache.read_body(&summary.blob_cid)? {
                Some(bytes) => {
                    let raw: Arc<[u8]> = Arc::from(bytes);
                    let parsed = Parsed::from_raw(&raw);
                    (raw, parsed)
                }
                None => (Arc::from(Vec::new()), Parsed::default()),
            }
        };
        let message = imported(summary, raw, parsed);
        match existing {
            Some(id) => {
                store.replace_message(id, mailbox, message);
                self.body_by_message.insert(id, summary.blob_cid.clone());
            }
            None => {
                let id = store.insert_message(mailbox, message);
                self.message_by_logical
                    .insert(summary.logical_id.clone(), id);
                self.logical_by_message
                    .insert(id, summary.logical_id.clone());
                self.body_by_message.insert(id, summary.blob_cid.clone());
            }
        }
        Ok(())
    }
}

/// The app's role for a comail folder role. Custom folders, and comail's
/// `important` (which has no app role), are plain folders.
fn role_of(role: Option<&str>) -> Option<MailboxRole> {
    match role? {
        "inbox" => Some(MailboxRole::Inbox),
        "drafts" => Some(MailboxRole::Drafts),
        "sent" => Some(MailboxRole::Sent),
        "archive" => Some(MailboxRole::Archive),
        "junk" => Some(MailboxRole::Spam),
        "trash" => Some(MailboxRole::Trash),
        _ => None,
    }
}

fn imported(summary: &MessageSummary, raw: Arc<[u8]>, parsed: Parsed) -> ImportedMessage {
    let received_at = summary
        .sent_at
        .as_deref()
        .and_then(parse_timestamp)
        .or_else(|| summary.delivered_at.as_deref().and_then(parse_timestamp))
        .unwrap_or_else(Timestamp::now);
    ImportedMessage {
        from: (
            summary.from_name.clone(),
            summary.from_addr.clone().unwrap_or_default(),
        ),
        to: parsed.to,
        cc: parsed.cc,
        subject: summary.subject.clone().unwrap_or_default(),
        snippet: summary.snippet.clone().unwrap_or_default(),
        received_at,
        attachments: parsed.attachments,
        flags: Flags {
            seen: has_keyword(summary, "$seen"),
            flagged: has_keyword(summary, "$flagged"),
            answered: has_keyword(summary, "$answered"),
            draft: has_keyword(summary, "$draft"),
        },
        raw,
    }
}

fn parse_timestamp(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

fn has_keyword(summary: &MessageSummary, keyword: &str) -> bool {
    summary.keywords.iter().any(|k| k == keyword)
}

/// What comes from a message's bytes rather than its records: comail's
/// records don't name the recipients. Empty until the body is downloaded.
#[derive(Default)]
struct Parsed {
    to: Vec<(Option<String>, String)>,
    cc: Vec<(Option<String>, String)>,
    attachments: Vec<Attachment>,
}

impl Parsed {
    fn from_raw(raw: &[u8]) -> Self {
        let message = mailbody::Message::parse(raw);
        Self {
            to: message.to(),
            cc: message.cc(),
            attachments: message
                .attachments()
                .into_iter()
                .map(|a| Attachment {
                    name: a.name,
                    mime_type: a.mime_type,
                    size: a.size,
                })
                .collect(),
        }
    }

    /// As the store has them, parsed when the body came.
    fn already_in(store: &MailStore, id: MessageId) -> Self {
        let message = store.message(id);
        let people = |ids: &[ContactId]| {
            ids.iter()
                .map(|id| {
                    let contact = store.contact(*id);
                    (Some(contact.name.clone()), contact.email.clone())
                })
                .collect()
        };
        Self {
            to: people(&message.to),
            cc: people(&message.cc),
            attachments: message.attachments.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use atproto_space::commit::Commit;
    use atproto_space::set_hash::{LtHash, SetHash as _, record_element_bytes};
    use comail::{Entry, Mailbox, Record, Role};
    use mailcache::Cache;

    const DID: &str = "did:plc:projectiontest1234567890abcd";
    const CREATED_AT: &str = "2026-12-01T09:00:00Z";

    fn cid(record: &Record) -> String {
        atproto_dasl::atproto_json::compute_cid(&record.to_value())
            .expect("record encodes")
            .to_string()
    }

    fn snapshot(entries: &[Entry], rev: &str) -> comail::Snapshot {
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

    fn entries_of(batch: &comail::Batch) -> Vec<Entry> {
        batch
            .writes
            .iter()
            .map(|(rkey, record)| Entry {
                rkey: rkey.clone(),
                record: record.clone(),
            })
            .collect()
    }

    fn merge(entries: &mut Vec<Entry>, batch: &comail::Batch) {
        for (rkey, record) in &batch.writes {
            if let Some(entry) = entries.iter_mut().find(|entry| {
                entry.rkey == *rkey && entry.record.collection() == record.collection()
            }) {
                entry.record = record.clone();
            } else {
                entries.push(Entry {
                    rkey: rkey.clone(),
                    record: record.clone(),
                });
            }
        }
    }

    fn reduce(entries: &[Entry]) -> Mailbox {
        Mailbox::reduce(DID, entries.iter().cloned())
    }

    fn raw(seq: usize) -> Vec<u8> {
        let day = seq + 1;
        format!(
            "From: Sender {seq} <s{seq}@example.com>\r\n\
             To: Me <me@example.com>\r\n\
             Cc: Bob <bob@example.com>, carol@example.com\r\n\
             Subject: Subject {seq}\r\n\
             Date: Tue, {day:02} Dec 2026 14:0{seq}:00 +0000\r\n\
             Message-ID: <{seq}@example.com>\r\n\
             \r\n\
             Hello number {seq}.\r\n\
             A second line of body text.\r\n"
        )
        .into_bytes()
    }

    fn custom_folder(folder_id: &str, name: &str) -> Vec<Entry> {
        let revision = comail::records::FolderRevision {
            kind: comail::records::collection::FOLDER_REVISION.into(),
            folder_id: folder_id.to_owned(),
            operation_id: "initial".into(),
            parents: Vec::new(),
            revision: 1,
            name: Some(name.to_owned()),
            role: None,
            tombstone: false,
            merge: false,
            created_at: CREATED_AT.into(),
        };
        let revision_rkey = comail::ids::folder_revision_rkey(DID, &revision);
        let operation = comail::records::FolderOperation {
            kind: comail::records::collection::FOLDER_OPERATION.into(),
            folder_id: folder_id.to_owned(),
            operation_id: "initial".into(),
            revision_rkey: revision_rkey.clone(),
        };
        vec![
            Entry {
                rkey: revision_rkey,
                record: Record::FolderRevision(revision),
            },
            Entry {
                rkey: comail::ids::folder_operation_rkey(DID, folder_id, "initial"),
                record: Record::FolderOperation(operation),
            },
        ]
    }

    struct Fixture {
        entries: Vec<Entry>,
        /// `(logical id, body CID, raw bytes)`.
        messages: Vec<(String, String, Vec<u8>)>,
        inbox: String,
        archive: String,
        projects: String,
    }

    fn fixture() -> Fixture {
        let mut entries = entries_of(&comail::intent::standard_folders(DID, CREATED_AT).unwrap());
        let projects = format!("folder-{}", "c".repeat(64));
        entries.extend(custom_folder(&projects, "Projects"));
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

        // The middle message moves to the custom folder, the newest to the
        // Archive, and the oldest gets both keywords.
        let mailbox = reduce(&entries);
        for (seq, folder) in [(1, projects.clone()), (2, archive.clone())] {
            let change = comail::intent::change(
                DID,
                &mailbox.messages[&messages[seq].0],
                &format!("move-{seq}"),
                &comail::Change::move_to(folder),
                "2026-12-04T10:00:00Z",
                "snapshot",
            )
            .unwrap();
            merge(&mut entries, &change);
        }
        let mailbox = reduce(&entries);
        let flags = comail::Change {
            keywords: vec![("$seen".into(), true), ("$flagged".into(), true)],
            ..Default::default()
        };
        let change = comail::intent::change(
            DID,
            &mailbox.messages[&messages[0].0],
            "mark-0",
            &flags,
            "2026-12-05T10:00:00Z",
            "snapshot",
        )
        .unwrap();
        merge(&mut entries, &change);

        Fixture {
            entries,
            messages,
            inbox,
            archive,
            projects,
        }
    }

    fn cache(fixture: &Fixture) -> (tempfile::TempDir, Cache) {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path(), DID).unwrap();
        cache
            .replace_all(&snapshot(&fixture.entries, "3proj000000000"))
            .unwrap();
        (dir, cache)
    }

    #[test]
    fn folders_roles_flags_headers_and_a_message_without_a_body() {
        let fixture = fixture();
        let (_dir, mut cache) = cache(&fixture);
        // The oldest message (in the Inbox) has its body; the others wait.
        let (_, body_cid, body) = &fixture.messages[0];
        cache.store_body(body_cid, body).unwrap();

        let mut store = fixtures::empty();
        let mut projection = Projection::new();
        projection.project(&cache, &mut store).unwrap();

        let inbox = projection.mailbox_id(&fixture.inbox).expect("inbox");
        assert_eq!(store.mailbox(inbox).role, Some(MailboxRole::Inbox));
        assert_eq!(store.mailbox(inbox).name, "Inbox");
        let archive = projection.mailbox_id(&fixture.archive).expect("archive");
        assert_eq!(store.mailbox(archive).role, Some(MailboxRole::Archive));
        let projects = projection.mailbox_id(&fixture.projects).expect("projects");
        assert_eq!(store.mailbox(projects).role, None);
        assert_eq!(store.mailbox(projects).name, "Projects");
        // `important` has no app role, so it is an ordinary folder too.
        assert!(
            store
                .mailboxes()
                .iter()
                .any(|m| m.name == "Important" && m.role.is_none())
        );
        // The store's own Inbox was adopted rather than duplicated.
        assert_eq!(
            store
                .mailboxes()
                .iter()
                .filter(|m| m.role == Some(MailboxRole::Inbox))
                .count(),
            1
        );

        let oldest = projection
            .message_id(&fixture.messages[0].0)
            .expect("oldest");
        let message = store.message(oldest);
        assert_eq!(message.mailbox, inbox);
        assert_eq!(message.subject, "Subject 0");
        assert_eq!(
            message.snippet,
            "Hello number 0. A second line of body text."
        );
        assert_eq!(store.contact(message.from).email, "s0@example.com");
        assert_eq!(store.contact(message.from).name, "Sender 0");
        assert!(message.flags.seen);
        assert!(message.flags.flagged);
        assert_eq!(store.raw(oldest).map(|raw| raw.len()), Some(body.len()));
        assert_eq!(
            projection.body_cid(oldest).map(str::to_owned),
            Some(body_cid.clone())
        );
        assert_eq!(store.mailbox(inbox).unread, 0);

        let newest = projection
            .message_id(&fixture.messages[2].0)
            .expect("newest");
        let message = store.message(newest);
        assert_eq!(message.mailbox, archive);
        assert!(message.subject.is_empty());
        assert!(message.snippet.is_empty());
        assert!(!message.flags.seen);
        assert!(store.raw(newest).is_some_and(|raw| raw.is_empty()));
        assert_eq!(store.mailbox(archive).unread, 1);

        // The middle message moved to the custom folder.
        let middle = projection
            .message_id(&fixture.messages[1].0)
            .expect("middle");
        assert_eq!(store.message(middle).mailbox, projects);
    }

    #[test]
    fn body_arrival_fills_the_header_and_keeps_the_id() {
        let fixture = fixture();
        let (_dir, mut cache) = cache(&fixture);
        let mut store = fixtures::empty();
        let mut projection = Projection::new();
        projection.project(&cache, &mut store).unwrap();

        let id = projection
            .message_id(&fixture.messages[1].0)
            .expect("message");
        assert!(store.message(id).subject.is_empty());
        assert!(store.raw(id).is_some_and(|raw| raw.is_empty()));

        let (_, body_cid, body) = &fixture.messages[1];
        cache.store_body(body_cid, body).unwrap();
        let refreshed = projection.refresh_body(&cache, &mut store, body_cid);

        assert_eq!(refreshed, vec![id]);
        assert_eq!(projection.message_id(&fixture.messages[1].0), Some(id));
        assert_eq!(store.message(id).subject, "Subject 1");
        assert_eq!(
            store.contact(store.message(id).from).email,
            "s1@example.com"
        );
        assert_eq!(store.raw(id).map(|raw| raw.len()), Some(body.len()));

        // The recipients come from the body, and outlast the next projection.
        let emails = |store: &MailStore, ids: &[ContactId]| -> Vec<String> {
            ids.iter()
                .map(|c| store.contact(*c).email.clone())
                .collect()
        };
        for _ in 0..2 {
            let message = store.message(id);
            assert_eq!(emails(&store, &message.to), ["me@example.com"]);
            assert_eq!(
                emails(&store, &message.cc),
                ["bob@example.com", "carol@example.com"]
            );
            projection.project(&cache, &mut store).unwrap();
        }
    }

    #[test]
    fn ids_survive_a_reprojection_that_adds_moves_and_removes() {
        let fixture = fixture();
        let (_dir, mut cache) = cache(&fixture);
        let mut store = fixtures::empty();
        let mut projection = Projection::new();
        projection.project(&cache, &mut store).unwrap();

        let inbox_before = projection.mailbox_id(&fixture.inbox).unwrap();
        let archive_before = projection.mailbox_id(&fixture.archive).unwrap();
        let kept = projection
            .message_id(&fixture.messages[1].0)
            .expect("middle");
        let removed = projection
            .message_id(&fixture.messages[2].0)
            .expect("newest");
        let unchanged = projection
            .message_id(&fixture.messages[0].0)
            .expect("oldest");

        // Delete the newest, move the middle to the Archive, and deliver one
        // more message to the Inbox.
        let mut entries = fixture.entries.clone();
        let mailbox = reduce(&entries);
        let delete = comail::intent::change(
            DID,
            &mailbox.messages[&fixture.messages[2].0],
            "delete-2",
            &comail::Change::delete(),
            "2026-12-06T10:00:00Z",
            "snapshot",
        )
        .unwrap();
        merge(&mut entries, &delete);
        let mailbox = reduce(&entries);
        let move_middle = comail::intent::change(
            DID,
            &mailbox.messages[&fixture.messages[1].0],
            "move-middle-archive",
            &comail::Change::move_to(fixture.archive.clone()),
            "2026-12-06T11:00:00Z",
            "snapshot",
        )
        .unwrap();
        merge(&mut entries, &move_middle);
        let raw = raw(9);
        let added = comail::intent::store_inbound(
            DID,
            &raw,
            comail::BlobRef::for_message(&raw),
            "2026-12-06T12:00:00Z",
        )
        .unwrap();
        let added_logical = match &added.writes[0].1 {
            Record::Message(message) => message.logical_message_id.clone(),
            _ => unreachable!(),
        };
        merge(&mut entries, &added);
        cache
            .replace_all(&snapshot(&entries, "3proj000000001"))
            .unwrap();
        let added_body = comail::BlobRef::for_message(&raw).link.cid;
        cache.store_body(&added_body, &raw).unwrap();

        projection.project(&cache, &mut store).unwrap();

        assert_eq!(projection.mailbox_id(&fixture.inbox), Some(inbox_before));
        assert_eq!(
            projection.mailbox_id(&fixture.archive),
            Some(archive_before)
        );
        assert_eq!(projection.message_id(&fixture.messages[1].0), Some(kept));
        assert_eq!(store.message(kept).mailbox, archive_before);
        assert_eq!(
            projection.message_id(&fixture.messages[0].0),
            Some(unchanged)
        );
        assert_eq!(store.message(unchanged).mailbox, inbox_before);
        assert_eq!(projection.message_id(&fixture.messages[2].0), None);
        assert!(!store.exists(removed));
        let new = projection.message_id(&added_logical).expect("added");
        assert_ne!(new, removed);
        assert_eq!(store.message(new).mailbox, inbox_before);
        assert_eq!(store.message(new).subject, "Subject 9");
    }
}
