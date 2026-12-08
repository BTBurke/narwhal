//! The records in a comail mailbox space, decoded strictly: comail rejects a
//! record with an unknown, missing or null field, so we refuse to read or
//! write one too.
//!
//! Absent and empty are not always the same on the wire: an absent
//! `mailboxIds` means "not assigned", and comail rejects `"mailboxIds": []`.
//! Optional fields are therefore `Option`s, written only when `Some`.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::Invalid;

pub mod collection {
    pub const MESSAGE: &str = "email.atmos.message";
    pub const MESSAGE_REVISION: &str = "email.atmos.messageStateRevision";
    pub const MESSAGE_OPERATION: &str = "email.atmos.messageStateOperation";
    pub const FOLDER_REVISION: &str = "email.atmos.folderRevision";
    pub const FOLDER_OPERATION: &str = "email.atmos.folderOperation";
    pub const SUBMISSION_INTENT: &str = "email.atmos.submissionIntent";
    pub const SUBMISSION_ATTEMPT: &str = "email.atmos.submissionAttempt";
    pub const SUBMISSION_RESULT: &str = "email.atmos.submissionResult";
}

/// A blob reference as the PDS returns it from `uploadBlob`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    #[serde(rename = "$type")]
    pub kind: String,
    #[serde(rename = "ref")]
    pub link: Link,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    #[serde(rename = "$link")]
    pub cid: String,
}

impl BlobRef {
    /// The reference for an RFC 5322 message's bytes, as the PDS will report
    /// it once they're uploaded.
    pub fn for_message(raw: &[u8]) -> Self {
        Self {
            kind: "blob".into(),
            link: Link {
                cid: crate::blob_cid(raw),
            },
            mime_type: MESSAGE_MIME.into(),
            size: raw.len() as u64,
        }
    }
}

pub const MESSAGE_MIME: &str = "message/rfc822";

/// An immutable message version. Its key is its delivery fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    #[serde(rename = "$type")]
    pub kind: String,
    pub raw: BlobRef,
    pub size: u64,
    /// Lowercase hex SHA-256 of the raw bytes (no prefix).
    pub sha256: String,
    pub delivery_fingerprint: String,
    pub logical_message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    pub initial_mailbox: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub references: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeywordAssignment {
    pub name: String,
    pub present: bool,
}

/// One node in a message's state graph. Each field that is present assigns
/// that field; an absent one leaves it as the parents had it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageRevision {
    #[serde(rename = "$type")]
    pub kind: String,
    pub logical_message_id: String,
    pub operation_id: String,
    pub parents: Vec<String>,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mailbox_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<KeywordAssignment>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_pending: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tombstone: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub merge: bool,
    pub created_at: String,
}

impl MessageRevision {
    /// Whether it assigns anything besides a tombstone.
    pub fn has_live_assignments(&self) -> bool {
        self.version.is_some()
            || self.mailbox_ids.is_some()
            || self.keywords.as_ref().is_some_and(|k| !k.is_empty())
            || self.delete_pending.is_some()
    }
}

/// Created with each message revision; ties an operation id to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageOperation {
    #[serde(rename = "$type")]
    pub kind: String,
    pub logical_message_id: String,
    pub operation_id: String,
    pub request_digest: String,
    pub revision_rkey: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderRevision {
    #[serde(rename = "$type")]
    pub kind: String,
    pub folder_id: String,
    pub operation_id: String,
    pub parents: Vec<String>,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tombstone: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub merge: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderOperation {
    #[serde(rename = "$type")]
    pub kind: String,
    pub folder_id: String,
    pub operation_id: String,
    pub revision_rkey: String,
}

/// Outgoing mail queued for comail's relay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionIntent {
    #[serde(rename = "$type")]
    pub kind: String,
    pub operation_id: String,
    pub request_digest: String,
    pub logical_message_id: String,
    /// The Sent copy's delivery fingerprint.
    pub fingerprint: String,
    pub sender: String,
    pub recipients: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dsn_notify: Option<Vec<String>>,
}

/// Written by the relay when it claims (or cancels) an intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionAttempt {
    #[serde(rename = "$type")]
    pub kind: String,
    pub operation_id: String,
    pub request_digest: String,
    pub attempt: u32,
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_token_sha256: Option<String>,
    pub recipients: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
}

/// Written by the relay with the SMTP outcome per recipient.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionResult {
    #[serde(rename = "$type")]
    pub kind: String,
    pub operation_id: String,
    pub request_digest: String,
    pub attempt: u32,
    pub claim_token_sha256: String,
    pub outcomes: Vec<Outcome>,
    pub completed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub recipient: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smtp_code: Option<u16>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    Message(Message),
    MessageRevision(MessageRevision),
    MessageOperation(MessageOperation),
    FolderRevision(FolderRevision),
    FolderOperation(FolderOperation),
    SubmissionIntent(SubmissionIntent),
    SubmissionAttempt(SubmissionAttempt),
    SubmissionResult(SubmissionResult),
    /// A collection this crate doesn't model (e.g. comail's IMAP identities).
    /// Kept so reading a whole space never fails on it; never written.
    Other {
        collection: String,
        value: Value,
    },
}

/// One record as `listRecords` returns it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub rkey: String,
    pub record: Record,
}

impl Entry {
    /// From a `com.atproto.space.listRecords` item (`collection`, `rkey`,
    /// `value`, and a `cid` we don't need).
    pub fn from_list_item(item: &Value) -> Result<Self, Invalid> {
        let field = |name: &str| {
            item.get(name)
                .and_then(Value::as_str)
                .ok_or_else(|| Invalid::new(format!("list item without `{name}`")))
        };
        let value = item
            .get("value")
            .ok_or_else(|| Invalid::new("list item without `value`"))?;
        Ok(Self {
            rkey: field("rkey")?.to_owned(),
            record: Record::decode(field("collection")?, value)?,
        })
    }
}

impl Record {
    /// Decode a record value, refusing anything comail would refuse: unknown,
    /// missing or null fields, a wrong `$type`.
    pub fn decode(collection: &str, value: &Value) -> Result<Self, Invalid> {
        use crate::records::collection as c;
        let shape = |required: &[&str], allowed: &[&str]| fields(value, required, allowed);
        let record = match collection {
            c::MESSAGE => {
                shape(
                    &[
                        "$type",
                        "raw",
                        "sha256",
                        "size",
                        "deliveryFingerprint",
                        "logicalMessageId",
                        "initialMailbox",
                    ],
                    &[
                        "sourceKey",
                        "deliveredAt",
                        "sourceMessageId",
                        "messageDate",
                        "inReplyTo",
                        "references",
                    ],
                )?;
                let raw = value.get("raw").unwrap_or(&Value::Null);
                fields(raw, &["$type", "ref", "mimeType", "size"], &[])?;
                fields(raw.get("ref").unwrap_or(&Value::Null), &["$link"], &[])?;
                Record::Message(strict(value)?)
            }
            c::MESSAGE_REVISION => {
                shape(
                    &[
                        "$type",
                        "logicalMessageId",
                        "operationId",
                        "parents",
                        "revision",
                        "createdAt",
                    ],
                    &[
                        "version",
                        "mailboxIds",
                        "keywords",
                        "deletePending",
                        "tombstone",
                        "merge",
                    ],
                )?;
                if let Some(keywords) = value.get("keywords") {
                    let items = keywords
                        .as_array()
                        .ok_or_else(|| Invalid::new("keywords is not an array"))?;
                    for item in items {
                        fields(item, &["name", "present"], &[])?;
                    }
                }
                Record::MessageRevision(strict(value)?)
            }
            c::MESSAGE_OPERATION => {
                shape(
                    &[
                        "$type",
                        "logicalMessageId",
                        "operationId",
                        "requestDigest",
                        "revisionRkey",
                    ],
                    &[],
                )?;
                Record::MessageOperation(strict(value)?)
            }
            c::FOLDER_REVISION => {
                shape(
                    &[
                        "$type",
                        "folderId",
                        "operationId",
                        "parents",
                        "revision",
                        "createdAt",
                    ],
                    &["name", "role", "tombstone", "merge"],
                )?;
                Record::FolderRevision(strict(value)?)
            }
            c::FOLDER_OPERATION => {
                shape(&["$type", "folderId", "operationId", "revisionRkey"], &[])?;
                Record::FolderOperation(strict(value)?)
            }
            c::SUBMISSION_INTENT => {
                shape(
                    &[
                        "$type",
                        "operationId",
                        "requestDigest",
                        "logicalMessageId",
                        "fingerprint",
                        "sender",
                        "recipients",
                    ],
                    &["notBefore", "dsnNotify"],
                )?;
                Record::SubmissionIntent(strict(value)?)
            }
            c::SUBMISSION_ATTEMPT => {
                shape(
                    &[
                        "$type",
                        "operationId",
                        "requestDigest",
                        "attempt",
                        "decision",
                        "recipients",
                    ],
                    &["claimTokenSha256", "claimedAt"],
                )?;
                Record::SubmissionAttempt(strict(value)?)
            }
            c::SUBMISSION_RESULT => {
                shape(
                    &[
                        "$type",
                        "operationId",
                        "requestDigest",
                        "attempt",
                        "claimTokenSha256",
                        "outcomes",
                        "completedAt",
                    ],
                    &[],
                )?;
                for outcome in value
                    .get("outcomes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    fields(outcome, &["recipient", "status"], &["smtpCode"])?;
                }
                Record::SubmissionResult(strict(value)?)
            }
            other => {
                return Ok(Record::Other {
                    collection: other.to_owned(),
                    value: value.clone(),
                });
            }
        };
        if record.kind() != Some(collection) {
            return Err(Invalid::new(format!("`$type` is not {collection}")));
        }
        Ok(record)
    }

    pub fn collection(&self) -> &str {
        use crate::records::collection as c;
        match self {
            Record::Message(_) => c::MESSAGE,
            Record::MessageRevision(_) => c::MESSAGE_REVISION,
            Record::MessageOperation(_) => c::MESSAGE_OPERATION,
            Record::FolderRevision(_) => c::FOLDER_REVISION,
            Record::FolderOperation(_) => c::FOLDER_OPERATION,
            Record::SubmissionIntent(_) => c::SUBMISSION_INTENT,
            Record::SubmissionAttempt(_) => c::SUBMISSION_ATTEMPT,
            Record::SubmissionResult(_) => c::SUBMISSION_RESULT,
            Record::Other { collection, .. } => collection,
        }
    }

    fn kind(&self) -> Option<&str> {
        Some(match self {
            Record::Message(r) => &r.kind,
            Record::MessageRevision(r) => &r.kind,
            Record::MessageOperation(r) => &r.kind,
            Record::FolderRevision(r) => &r.kind,
            Record::FolderOperation(r) => &r.kind,
            Record::SubmissionIntent(r) => &r.kind,
            Record::SubmissionAttempt(r) => &r.kind,
            Record::SubmissionResult(r) => &r.kind,
            Record::Other { .. } => return None,
        })
    }

    /// The record value as it is written to the PDS.
    pub fn to_value(&self) -> Value {
        let value = match self {
            Record::Message(r) => serde_json::to_value(r),
            Record::MessageRevision(r) => serde_json::to_value(r),
            Record::MessageOperation(r) => serde_json::to_value(r),
            Record::FolderRevision(r) => serde_json::to_value(r),
            Record::FolderOperation(r) => serde_json::to_value(r),
            Record::SubmissionIntent(r) => serde_json::to_value(r),
            Record::SubmissionAttempt(r) => serde_json::to_value(r),
            Record::SubmissionResult(r) => serde_json::to_value(r),
            Record::Other { value, .. } => Ok(value.clone()),
        };
        value.expect("records serialize")
    }
}

/// `value` is an object with every `required` field, nothing outside
/// `required` and `allowed`, and no nulls anywhere inside.
fn fields(value: &Value, required: &[&str], allowed: &[&str]) -> Result<(), Invalid> {
    let object = value
        .as_object()
        .ok_or_else(|| Invalid::new("not an object"))?;
    for name in object.keys() {
        if !required.contains(&name.as_str()) && !allowed.contains(&name.as_str()) {
            return Err(Invalid::new(format!("unknown field `{name}`")));
        }
    }
    for name in required {
        if !object.contains_key(*name) {
            return Err(Invalid::new(format!("missing field `{name}`")));
        }
    }
    if has_null(value) {
        return Err(Invalid::new("null value"));
    }
    Ok(())
}

fn has_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.iter().any(has_null),
        Value::Object(map) => map.values().any(has_null),
        _ => false,
    }
}

fn strict<T: DeserializeOwned>(value: &Value) -> Result<T, Invalid> {
    T::deserialize(value).map_err(|e| Invalid::new(format!("decode: {e}")))
}
