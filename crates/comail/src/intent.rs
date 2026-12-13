//! The records to write for each change, as one atomic `applyWrites` batch.
//!
//! Every batch is validated before it is returned. Changes to an existing
//! message build on all of its current heads and carry only the fields they
//! change, so a concurrent change to another field is never undone (see
//! "Writing safely" in `docs/comail.md`).

use serde_json::{Value, json};

use crate::Invalid;
use crate::ids::{self, FolderSelection, Role, StateMutation};
use crate::records::{
    BlobRef, FolderOperation, FolderRevision, KeywordAssignment, Message, MessageOperation,
    MessageRevision, Record, SubmissionIntent, collection,
};
use crate::reduce::MessageState;
use crate::validate;

/// Records to create together.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub writes: Vec<(String, Record)>,
}

impl Batch {
    fn new(did: &str, writes: Vec<(String, Record)>) -> Result<Batch, Invalid> {
        for (rkey, record) in &writes {
            validate::validate(did, rkey, record)?;
            // What we send must decode back to the same thing under comail's rules.
            if Record::decode(record.collection(), &record.to_value())? != *record {
                return Err(Invalid::new("record doesn't round-trip"));
            }
        }
        Ok(Batch { writes })
    }

    /// The `com.atproto.space.applyWrites` input. comail turns the PDS's own
    /// lexicon validation off for its schemas, and so do we.
    pub fn apply_writes_input(&self, did: &str) -> Value {
        let writes: Vec<Value> = self
            .writes
            .iter()
            .map(|(rkey, record)| {
                json!({
                    "$type": "com.atproto.space.applyWrites#create",
                    "collection": record.collection(),
                    "rkey": rkey,
                    "value": record.to_value(),
                })
            })
            .collect();
        json!({ "space": ids::mailbox_space(did), "repo": did, "validate": false, "writes": writes })
    }
}

/// A timestamp as comail writes them: UTC, fractional seconds only as needed.
pub fn timestamp(at: jiff::Timestamp) -> String {
    let whole = jiff::Timestamp::from_second(at.as_second())
        .expect("in range")
        .to_string();
    let nanos = at.subsec_nanosecond();
    if nanos == 0 {
        return whole;
    }
    let fraction = format!("{nanos:09}");
    let fraction = fraction.trim_end_matches('0');
    format!("{}.{fraction}Z", whole.trim_end_matches('Z'))
}

/// A new message: its version, first revision and claim.
#[derive(Debug, Clone)]
pub struct Store<'a> {
    pub raw: &'a [u8],
    /// From `uploadBlob`; must match `raw`.
    pub blob: BlobRef,
    /// `None` for inbound delivery. Drafts and sent mail use a stable key so
    /// every version shares one logical id.
    pub source_key: Option<String>,
    /// The display name stored with the message (`Inbox`, `Sent`, ...).
    pub initial_mailbox: String,
    pub mailbox_ids: Vec<String>,
    pub keywords: Vec<String>,
    pub delivered_at: String,
    pub request_digest: String,
}

/// Inbound mail into the Inbox, exactly as comail's relay stores it.
pub fn store_inbound(
    did: &str,
    raw: &[u8],
    blob: BlobRef,
    delivered_at: &str,
) -> Result<Batch, Invalid> {
    let request_digest =
        ids::store_request_digest(did, "", &[FolderSelection::standard(Role::Inbox)], &[], raw);
    store(
        did,
        Store {
            raw,
            blob,
            source_key: None,
            initial_mailbox: Role::Inbox.name().into(),
            mailbox_ids: vec![ids::standard_folder_id(did, Role::Inbox)],
            keywords: vec![],
            delivered_at: delivered_at.into(),
            request_digest,
        },
    )
}

/// The Sent copy of an outgoing message, read, as comail's Inbox server
/// stores it before queueing the send.
pub fn store_sent_copy(
    did: &str,
    raw: &[u8],
    blob: BlobRef,
    source_key: &str,
    at: &str,
) -> Result<Batch, Invalid> {
    let sent = vec![ids::standard_folder_id(did, Role::Sent)];
    let keywords = vec!["$seen".to_owned()];
    let request_digest = ids::create_request_digest(did, source_key, &sent, &keywords, raw);
    store(
        did,
        Store {
            raw,
            blob,
            source_key: Some(source_key.into()),
            initial_mailbox: Role::Sent.name().into(),
            mailbox_ids: sent,
            keywords,
            delivered_at: at.into(),
            request_digest,
        },
    )
}

pub fn store(did: &str, s: Store<'_>) -> Result<Batch, Invalid> {
    if s.blob != BlobRef::for_message(s.raw) {
        return Err(Invalid::new("blob reference doesn't match the bytes"));
    }
    let source_key = s.source_key.as_deref().unwrap_or("");
    let fingerprint = ids::delivery_fingerprint(did, source_key, s.raw);
    let logical = ids::logical_message_id(did, source_key, &fingerprint);
    let message = Message {
        kind: collection::MESSAGE.into(),
        raw: s.blob,
        size: s.raw.len() as u64,
        sha256: hex::encode(crate::encode::sha256(s.raw)),
        delivery_fingerprint: fingerprint.clone(),
        logical_message_id: logical.clone(),
        source_key: s.source_key.clone(),
        initial_mailbox: s.initial_mailbox,
        delivered_at: Some(s.delivered_at.clone()),
        source_message_id: None,
        message_date: None,
        in_reply_to: None,
        references: None,
    };
    let mut mailbox_ids = s.mailbox_ids;
    mailbox_ids.sort();
    mailbox_ids.dedup();
    let revision = MessageRevision {
        kind: collection::MESSAGE_REVISION.into(),
        logical_message_id: logical.clone(),
        operation_id: "initial".into(),
        parents: vec![],
        revision: 1,
        version: Some(fingerprint.clone()),
        mailbox_ids: Some(mailbox_ids),
        keywords: assignments(s.keywords.iter().map(|k| (k.as_str(), true))),
        delete_pending: None,
        tombstone: false,
        merge: false,
        created_at: s.delivered_at,
    };
    let revision_rkey = ids::message_revision_rkey(did, &revision);
    let claim = MessageOperation {
        kind: collection::MESSAGE_OPERATION.into(),
        logical_message_id: logical.clone(),
        operation_id: "initial".into(),
        request_digest: s.request_digest,
        revision_rkey: revision_rkey.clone(),
    };
    let claim_rkey = ids::message_operation_rkey(did, &logical, "initial");
    Batch::new(
        did,
        vec![
            (fingerprint, Record::Message(message)),
            (revision_rkey, Record::MessageRevision(revision)),
            (claim_rkey, Record::MessageOperation(claim)),
        ],
    )
}

/// A change to one message. Only what is set here is written.
///
/// Serialisable so a client can keep it as a pending intent
/// (`docs/local-store.md`, "Writing"). Fields added later default, so an
/// intent queued by an older build still loads.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Change {
    /// The message's new folders (a move).
    pub mailbox_ids: Option<Vec<String>>,
    /// Keywords to set (`true`) or clear (`false`).
    pub keywords: Vec<(String, bool)>,
    pub delete_pending: Option<bool>,
    /// Delete the message for good. Nothing can change it afterwards.
    pub tombstone: bool,
    /// Select another version (a saved draft).
    pub version: Option<String>,
}

impl Change {
    pub fn move_to(folder_id: impl Into<String>) -> Change {
        Change {
            mailbox_ids: Some(vec![folder_id.into()]),
            ..Default::default()
        }
    }

    pub fn keyword(name: impl Into<String>, present: bool) -> Change {
        Change {
            keywords: vec![(name.into(), present)],
            ..Default::default()
        }
    }

    pub fn delete() -> Change {
        Change {
            tombstone: true,
            ..Default::default()
        }
    }
}

/// The records for `change`, built on all of `state`'s heads.
///
/// `snapshot_id` names the repo state the change was built on (the commit
/// `rev` we caught up to); it goes into the request digest only.
pub fn change(
    did: &str,
    state: &MessageState,
    operation_id: &str,
    change: &Change,
    created_at: &str,
    snapshot_id: &str,
) -> Result<Batch, Invalid> {
    if state.tombstone {
        return Err(Invalid::new("the message is deleted"));
    }
    if change.tombstone
        && (change.mailbox_ids.is_some() || !change.keywords.is_empty() || change.version.is_some())
    {
        return Err(Invalid::new("a deletion can't carry other changes"));
    }
    let mailbox_ids = change.mailbox_ids.clone().map(|mut ids| {
        ids.sort();
        ids.dedup();
        ids
    });
    let keywords = assignments(change.keywords.iter().map(|(k, p)| (k.as_str(), *p)));
    let revision = MessageRevision {
        kind: collection::MESSAGE_REVISION.into(),
        logical_message_id: state.logical_message_id.clone(),
        operation_id: operation_id.into(),
        parents: state.heads.clone(),
        revision: state.height + 1,
        version: change.version.clone(),
        mailbox_ids: mailbox_ids.clone(),
        keywords,
        delete_pending: change.delete_pending.filter(|_| !change.tombstone),
        tombstone: change.tombstone,
        merge: false,
        created_at: created_at.into(),
    };
    if !revision.has_live_assignments() && !revision.tombstone {
        return Err(Invalid::new("the change changes nothing"));
    }

    // The state the change asks for, which comail's request digest commits to.
    let mut result_keywords: Vec<String> = state.keywords.clone();
    for (name, present) in &change.keywords {
        result_keywords.retain(|k| k != name);
        if *present {
            result_keywords.push(name.clone());
        }
    }
    result_keywords.sort();
    let mutation = StateMutation {
        snapshot_id: snapshot_id.into(),
        logical_message_id: state.logical_message_id.clone(),
        operation_id: operation_id.into(),
        expected_heads: state.heads.clone(),
        expected_heads_digest: state.heads_digest(),
        expected_state_digest: state.state_digest(),
        expected_height: state.height,
        expected_revision_count: state.revision_count as u64,
        version: change
            .version
            .clone()
            .unwrap_or_else(|| state.version.clone()),
        mailbox_ids: mailbox_ids.unwrap_or_else(|| state.mailbox_ids.clone()),
        keywords: result_keywords,
        delete_pending: change.delete_pending.unwrap_or(state.delete_pending) && !change.tombstone,
        tombstone: change.tombstone,
    };
    let revision_rkey = ids::message_revision_rkey(did, &revision);
    let claim = MessageOperation {
        kind: collection::MESSAGE_OPERATION.into(),
        logical_message_id: state.logical_message_id.clone(),
        operation_id: operation_id.into(),
        request_digest: ids::state_mutation_digest(&mutation),
        revision_rkey: revision_rkey.clone(),
    };
    let claim_rkey = ids::message_operation_rkey(did, &state.logical_message_id, operation_id);
    Batch::new(
        did,
        vec![
            (revision_rkey, Record::MessageRevision(revision)),
            (claim_rkey, Record::MessageOperation(claim)),
        ],
    )
}

/// Queue a Sent copy for comail's relay. Write it after [`store_sent_copy`]
/// with the same `operation_id` and the copy's source key and fingerprint.
pub fn submission_intent(
    did: &str,
    operation_id: &str,
    logical_message_id: &str,
    fingerprint: &str,
    sender: &str,
    recipients: &[String],
    not_before: &str,
) -> Result<Batch, Invalid> {
    let request_digest = ids::submission_request_digest(
        did,
        operation_id,
        logical_message_id,
        fingerprint,
        sender,
        recipients,
        not_before,
        &[],
    );
    let intent = SubmissionIntent {
        kind: collection::SUBMISSION_INTENT.into(),
        operation_id: operation_id.into(),
        request_digest,
        logical_message_id: logical_message_id.into(),
        fingerprint: fingerprint.into(),
        sender: sender.into(),
        recipients: recipients.to_vec(),
        not_before: Some(not_before.into()),
        dsn_notify: None,
    };
    Batch::new(
        did,
        vec![(
            ids::submission_intent_rkey(did, operation_id),
            Record::SubmissionIntent(intent),
        )],
    )
}

/// The seven standard folders of a new mailbox, as comail creates them.
/// For tests and synthetic mailboxes: comail initialises real ones.
pub fn standard_folders(did: &str, created_at: &str) -> Result<Batch, Invalid> {
    let mut writes = Vec::new();
    for role in Role::ALL {
        let folder_id = ids::standard_folder_id(did, role);
        let revision = FolderRevision {
            kind: collection::FOLDER_REVISION.into(),
            folder_id: folder_id.clone(),
            operation_id: "initial".into(),
            parents: vec![],
            revision: 1,
            name: Some(role.name().into()),
            role: Some(role.as_str().into()),
            tombstone: false,
            merge: false,
            created_at: created_at.into(),
        };
        let revision_rkey = ids::folder_revision_rkey(did, &revision);
        let claim = FolderOperation {
            kind: collection::FOLDER_OPERATION.into(),
            folder_id: folder_id.clone(),
            operation_id: "initial".into(),
            revision_rkey: revision_rkey.clone(),
        };
        writes.push((revision_rkey, Record::FolderRevision(revision)));
        writes.push((
            ids::folder_operation_rkey(did, &folder_id, "initial"),
            Record::FolderOperation(claim),
        ));
    }
    Batch::new(did, writes)
}

/// Keyword assignments sorted by name, last one per name winning; `None`
/// when there are none (the field is then left out).
fn assignments<'a>(
    keywords: impl Iterator<Item = (&'a str, bool)>,
) -> Option<Vec<KeywordAssignment>> {
    let mut by_name = std::collections::BTreeMap::new();
    for (name, present) in keywords {
        by_name.insert(name.to_owned(), present);
    }
    (!by_name.is_empty()).then(|| {
        by_name
            .into_iter()
            .map(|(name, present)| KeywordAssignment { name, present })
            .collect()
    })
}
