//! comail's checks on a single record. Every record we write passes these
//! first: comail validates the whole mailbox when it reads it, and one bad
//! record fails that read.
//!
//! Checks that need other records (parents exist, heights, versions and
//! folders referenced) are in [`crate::reduce`].

use crate::Invalid;
use crate::encode::is_raw_sha256_cid;
use crate::ids::{self, Role};
use crate::records::{
    FolderOperation, FolderRevision, MESSAGE_MIME, Message, MessageOperation, MessageRevision,
    Record, SubmissionIntent,
};

pub(crate) const MAX_PARENTS: usize = 64;
pub(crate) const MAX_KEYWORDS: usize = 128;
pub(crate) const MAX_MAILBOXES: usize = 32;
pub(crate) const MAX_OPERATION_ID: usize = 128;
pub(crate) const MAX_REVISION: u64 = 9_007_199_254_740_991;
pub const MAX_MESSAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_RECIPIENTS: usize = 100;

/// Check one record against the key it is (or will be) stored under.
pub fn validate(did: &str, rkey: &str, record: &Record) -> Result<(), Invalid> {
    if !valid_did(did) {
        return Err(Invalid::new("not a DID"));
    }
    match record {
        Record::Message(r) => message(did, rkey, r),
        Record::MessageRevision(r) => message_revision(did, rkey, r),
        Record::MessageOperation(r) => message_operation(did, rkey, r),
        Record::FolderRevision(r) => folder_revision(did, rkey, r),
        Record::FolderOperation(r) => folder_operation(did, rkey, r),
        Record::SubmissionIntent(r) => submission_intent(did, rkey, r),
        Record::SubmissionAttempt(r) => check(
            rkey == ids::submission_decision_rkey(did, &r.operation_id, r.attempt),
            "attempt key",
        ),
        Record::SubmissionResult(r) => check(
            rkey == ids::submission_decision_rkey(did, &r.operation_id, r.attempt),
            "result key",
        ),
        Record::Other { collection, .. } => {
            Err(Invalid::new(format!("unsupported collection {collection}")))
        }
    }
}

/// The checks that need the message's bytes: hash, CID, size, fingerprint.
pub fn message_bytes(did: &str, record: &Message, raw: &[u8]) -> Result<(), Invalid> {
    check(
        record.size == raw.len() as u64,
        "size differs from the bytes",
    )?;
    check(
        record.sha256 == hex::encode(crate::encode::sha256(raw)),
        "sha256 differs from the bytes",
    )?;
    check(
        record.raw.link.cid == crate::blob_cid(raw),
        "blob CID differs from the bytes",
    )?;
    let fingerprint =
        ids::delivery_fingerprint(did, record.source_key.as_deref().unwrap_or(""), raw);
    check(
        record.delivery_fingerprint == fingerprint,
        "fingerprint differs from the bytes",
    )
}

fn message(did: &str, rkey: &str, r: &Message) -> Result<(), Invalid> {
    check(
        valid_sha256_id(rkey) && r.delivery_fingerprint == rkey,
        "message key is not its fingerprint",
    )?;
    let source_key = r.source_key.as_deref().unwrap_or("");
    check(
        r.logical_message_id == ids::logical_message_id(did, source_key, rkey),
        "logical id doesn't follow from the source key",
    )?;
    check(
        r.raw.kind == "blob" && r.raw.mime_type == MESSAGE_MIME,
        "raw is not a message/rfc822 blob",
    )?;
    check(
        r.raw.size == r.size && (1..=MAX_MESSAGE_BYTES).contains(&r.size),
        "size",
    )?;
    check(is_raw_sha256_cid(&r.raw.link.cid), "blob CID shape")?;
    check(
        r.sha256.len() == 64 && is_lower_hex(&r.sha256),
        "sha256 shape",
    )?;
    check(valid_text(&r.initial_mailbox, 255), "initialMailbox")?;
    check(source_key.len() <= 512, "sourceKey too long")?;
    for text in [&r.source_message_id, &r.in_reply_to].into_iter().flatten() {
        check(valid_text(text, 998), "header text")?;
    }
    let references = r.references.as_deref().unwrap_or(&[]);
    check(
        references.len() <= 100 && references.iter().all(|x| valid_text(x, 998)),
        "references",
    )?;
    for time in [&r.delivered_at, &r.message_date].into_iter().flatten() {
        check(valid_time(time), "timestamp")?;
    }
    Ok(())
}

fn message_revision(did: &str, rkey: &str, r: &MessageRevision) -> Result<(), Invalid> {
    check(
        rkey == ids::message_revision_rkey(did, r),
        "revision key doesn't match its content",
    )?;
    check(valid_sha256_id(&r.logical_message_id), "logicalMessageId")?;
    check(
        valid_identifier(&r.operation_id, MAX_OPERATION_ID),
        "operationId",
    )?;
    check(
        (1..=MAX_REVISION).contains(&r.revision),
        "revision out of range",
    )?;
    check(
        r.parents.len() <= MAX_PARENTS && strictly_sorted(&r.parents),
        "parents not sorted and unique",
    )?;
    check(
        r.parents
            .iter()
            .all(|p| valid_prefixed(p, "state-") && p != rkey),
        "parent key",
    )?;
    check(valid_time(&r.created_at), "createdAt")?;
    if let Some(version) = &r.version {
        check(valid_sha256_id(version), "version")?;
    }
    if let Some(ids) = &r.mailbox_ids {
        check(
            (1..=MAX_MAILBOXES).contains(&ids.len()) && strictly_sorted(ids),
            "mailboxIds not sorted and unique",
        )?;
        check(
            ids.iter().all(|id| valid_prefixed(id, "folder-")),
            "mailbox id",
        )?;
    }
    let keywords = r.keywords.as_deref().unwrap_or(&[]);
    check(keywords.len() <= MAX_KEYWORDS, "too many keywords")?;
    check(
        keywords.iter().all(|k| valid_text(&k.name, 255)),
        "keyword name",
    )?;
    check(
        keywords.windows(2).all(|w| w[0].name < w[1].name),
        "keywords not sorted and unique",
    )?;
    check(
        !(r.tombstone && r.has_live_assignments()),
        "tombstone with assignments",
    )?;
    let mutates = r.has_live_assignments() || r.tombstone;
    check(
        r.merge != mutates,
        "a revision must change something or be a merge",
    )?;
    check(
        !r.merge || r.parents.len() >= 2,
        "a merge needs two parents",
    )?;
    if r.parents.is_empty() {
        check(
            r.revision == 1 && r.version.is_some() && r.mailbox_ids.is_some(),
            "a first revision needs revision 1, a version and folders",
        )?;
    } else {
        check(r.revision >= 2, "a revision with parents is at least 2")?;
    }
    Ok(())
}

fn message_operation(did: &str, rkey: &str, r: &MessageOperation) -> Result<(), Invalid> {
    check(valid_sha256_id(&r.request_digest), "requestDigest")?;
    check(valid_prefixed(&r.revision_rkey, "state-"), "revisionRkey")?;
    check(
        valid_identifier(&r.operation_id, MAX_OPERATION_ID),
        "operationId",
    )?;
    check(
        rkey == ids::message_operation_rkey(did, &r.logical_message_id, &r.operation_id),
        "operation key",
    )
}

fn folder_revision(did: &str, rkey: &str, r: &FolderRevision) -> Result<(), Invalid> {
    check(
        rkey == ids::folder_revision_rkey(did, r),
        "folder revision key doesn't match its content",
    )?;
    check(valid_prefixed(&r.folder_id, "folder-"), "folderId")?;
    check(
        valid_identifier(&r.operation_id, MAX_OPERATION_ID),
        "operationId",
    )?;
    check(
        (1..=MAX_REVISION).contains(&r.revision),
        "revision out of range",
    )?;
    check(
        r.parents.len() <= MAX_PARENTS && strictly_sorted(&r.parents),
        "parents not sorted and unique",
    )?;
    check(
        r.parents.iter().all(|p| valid_prefixed(p, "folder-state-")),
        "parent key",
    )?;
    check(valid_time(&r.created_at), "createdAt")?;
    if let Some(name) = &r.name {
        check(valid_text(name, 255), "name")?;
    }
    if r.operation_id.starts_with("initial-name-") {
        let name = r.name.as_deref().unwrap_or("");
        let generation = (1..=4096).find(|&g| {
            ids::custom_folder_operation_id(name, g).as_deref() == Some(&r.operation_id)
        });
        check(
            generation.is_some()
                && r.parents.is_empty()
                && r.revision == 1
                && r.role.is_none()
                && !r.merge
                && !r.tombstone,
            "name reservation",
        )?;
    }
    match ids::standard_role(did, &r.folder_id) {
        Some(role) => {
            check(!r.tombstone, "standard folders can't be deleted")?;
            check(
                r.role.as_deref().is_none_or(|x| x == role.as_str()),
                "standard folder role",
            )?;
            check(
                r.parents.is_empty() || (r.name.is_none() && r.role.is_none()),
                "standard folders can't be renamed",
            )?;
        }
        None => check(r.role.is_none(), "only standard folders have a role")?,
    }
    let mutates = r.name.is_some() || r.role.is_some() || r.tombstone;
    check(
        r.merge != mutates,
        "a revision must change something or be a merge",
    )?;
    check(
        !r.merge || r.parents.len() >= 2,
        "a merge needs two parents",
    )?;
    check(
        !(r.tombstone && (r.name.is_some() || r.role.is_some())),
        "tombstone with assignments",
    )
}

fn folder_operation(did: &str, rkey: &str, r: &FolderOperation) -> Result<(), Invalid> {
    check(
        valid_prefixed(&r.revision_rkey, "folder-state-"),
        "revisionRkey",
    )?;
    check(
        rkey == ids::folder_operation_rkey(did, &r.folder_id, &r.operation_id),
        "folder operation key",
    )
}

fn submission_intent(did: &str, rkey: &str, r: &SubmissionIntent) -> Result<(), Invalid> {
    check(
        rkey == ids::submission_intent_rkey(did, &r.operation_id),
        "intent key",
    )?;
    check(
        valid_identifier(&r.operation_id, MAX_OPERATION_ID),
        "operationId",
    )?;
    check(
        valid_sha256_id(&r.logical_message_id) && valid_sha256_id(&r.fingerprint),
        "message ids",
    )?;
    check(valid_address(&r.sender), "sender")?;
    check(
        (1..=MAX_RECIPIENTS).contains(&r.recipients.len()),
        "recipients",
    )?;
    check(
        r.recipients.iter().all(|a| valid_address(a)),
        "recipient address",
    )?;
    let mut sorted = r.recipients.clone();
    sorted.sort();
    sorted.dedup();
    check(sorted.len() == r.recipients.len(), "duplicate recipient")?;
    if let Some(at) = &r.not_before {
        check(valid_time(at), "notBefore")?;
    }
    let digest = ids::submission_request_digest(
        did,
        &r.operation_id,
        &r.logical_message_id,
        &r.fingerprint,
        &r.sender,
        &r.recipients,
        r.not_before.as_deref().unwrap_or(""),
        r.dsn_notify.as_deref().unwrap_or(&[]),
    );
    check(
        r.request_digest == digest,
        "intent requestDigest doesn't match its content",
    )
}

fn check(ok: bool, what: &str) -> Result<(), Invalid> {
    if ok { Ok(()) } else { Err(Invalid::new(what)) }
}

pub(crate) fn valid_did(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("did:") else {
        return false;
    };
    let Some((method, id)) = rest.split_once(':') else {
        return false;
    };
    !method.is_empty()
        && method.bytes().all(|b| b.is_ascii_lowercase())
        && !id.is_empty()
        && !id.ends_with(':')
        && value.len() <= 2048
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:%".contains(&b))
}

pub(crate) fn valid_sha256_id(value: &str) -> bool {
    valid_prefixed(value, "sha256-")
}

/// `prefix` and 64 lowercase hex digits.
pub(crate) fn valid_prefixed(value: &str, prefix: &str) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|hex| hex.len() == 64 && is_lower_hex(hex))
}

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn valid_identifier(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && !value.contains([' ', '\t', '\r', '\n', '\0'])
}

fn valid_text(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && !value.contains(['\r', '\n', '\0'])
}

/// Strictly increasing by UTF-8 bytes (Rust's `str` order).
pub(crate) fn strictly_sorted(values: &[String]) -> bool {
    values.windows(2).all(|w| w[0] < w[1])
}

pub(crate) fn valid_time(value: &str) -> bool {
    value.parse::<jiff::Timestamp>().is_ok() && value.contains('T')
}

fn valid_address(value: &str) -> bool {
    let Some((local, domain)) = value.rsplit_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && value.len() <= 254
        && !value.contains(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == ',')
}

/// Standard folder role check used by the reducer.
pub(crate) fn standard_root_ok(did: &str, folder_id: &str, r: &FolderRevision) -> bool {
    match ids::standard_role(did, folder_id) {
        Some(role) => {
            r.role.as_deref() == Some(role.as_str()) && r.name.as_deref() == Some(role.name())
        }
        None => r.role.is_none(),
    }
}

pub(crate) fn role_of(value: Option<&str>) -> Option<Role> {
    value.and_then(Role::parse)
}
