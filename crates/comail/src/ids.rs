//! Record keys, ids and request digests: each a SHA-256 over a domain string
//! and fields in one of the encodings in [`crate::encode`].

use crate::encode::{BigEndian, Canonical, joined, sha256, sha256_id};
use crate::records::{FolderRevision, MessageRevision};

/// The user's mailbox space.
pub fn mailbox_space(did: &str) -> String {
    format!("at:space/{did}/email.atmos.mailbox/primary")
}

/// The seven folders every mailbox has. Their ids follow from the user's DID
/// and they can't be renamed or deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    Inbox,
    Archive,
    Drafts,
    Sent,
    Junk,
    Trash,
    Important,
}

impl Role {
    pub const ALL: [Role; 7] = [
        Role::Inbox,
        Role::Archive,
        Role::Drafts,
        Role::Sent,
        Role::Junk,
        Role::Trash,
        Role::Important,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Inbox => "inbox",
            Role::Archive => "archive",
            Role::Drafts => "drafts",
            Role::Sent => "sent",
            Role::Junk => "junk",
            Role::Trash => "trash",
            Role::Important => "important",
        }
    }

    /// The display name comail requires for the role's folder.
    pub fn name(self) -> &'static str {
        match self {
            Role::Inbox => "Inbox",
            Role::Archive => "Archive",
            Role::Drafts => "Drafts",
            Role::Sent => "Sent",
            Role::Junk => "Junk",
            Role::Trash => "Trash",
            Role::Important => "Important",
        }
    }

    pub fn parse(role: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.as_str() == role)
    }
}

pub fn standard_folder_id(did: &str, role: Role) -> String {
    let digest = Canonical::new("comail-standard-folder-v1")
        .str(did)
        .str(role.as_str())
        .hash();
    format!("folder-{}", hex::encode(digest))
}

/// The role whose standard id this is, for this DID.
pub fn standard_role(did: &str, folder_id: &str) -> Option<Role> {
    Role::ALL
        .into_iter()
        .find(|&role| standard_folder_id(did, role) == folder_id)
}

/// A message version's identity and record key: who it's for, where it came
/// from (`""` for inbound delivery) and its exact bytes.
pub fn delivery_fingerprint(did: &str, source_key: &str, raw: &[u8]) -> String {
    sha256_id(joined(
        "comail-habitat-delivery-v2",
        &[did.as_bytes(), source_key.as_bytes(), raw],
    ))
}

/// Shared by every version of one message. Inbound mail has no source key and
/// uses its fingerprint; drafts and sent mail derive it from the source key,
/// so an edited draft keeps its identity.
pub fn logical_message_id(did: &str, source_key: &str, fingerprint: &str) -> String {
    if source_key.is_empty() {
        return fingerprint.to_owned();
    }
    sha256_id(joined(
        "comail-logical-message-v1",
        &[did.as_bytes(), source_key.as_bytes()],
    ))
}

/// The bytes a message revision's key commits to.
pub fn message_revision_canonical(revision: &MessageRevision) -> Vec<u8> {
    let mut c = Canonical::new("comail-message-state-revision-canonical-v1");
    c.str(&revision.kind)
        .str(&revision.logical_message_id)
        .str(&revision.operation_id)
        .strs(&revision.parents)
        .uint(revision.revision)
        .str(revision.version.as_deref().unwrap_or(""));
    match &revision.mailbox_ids {
        None => c.byte(0),
        Some(ids) => c.byte(1).strs(ids),
    };
    let keywords = revision.keywords.as_deref().unwrap_or(&[]);
    c.uint(keywords.len() as u64);
    for keyword in keywords {
        c.str(&keyword.name).bool(keyword.present);
    }
    c.byte(match revision.delete_pending {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    });
    c.bool(revision.tombstone)
        .bool(revision.merge)
        .str(&revision.created_at);
    c.into_bytes()
}

pub fn message_revision_rkey(did: &str, revision: &MessageRevision) -> String {
    let canonical = message_revision_canonical(revision);
    let digest = joined(
        "comail-message-state-revision-rkey-v1",
        &[did.as_bytes(), &canonical],
    );
    format!("state-{}", hex::encode(digest))
}

pub fn message_operation_rkey(did: &str, logical_message_id: &str, operation_id: &str) -> String {
    let digest = joined(
        "comail-message-state-operation-v1",
        &[
            did.as_bytes(),
            logical_message_id.as_bytes(),
            operation_id.as_bytes(),
        ],
    );
    format!("operation-{}", hex::encode(digest))
}

pub fn folder_revision_canonical(revision: &FolderRevision) -> Vec<u8> {
    let mut c = Canonical::new("comail-folder-state-revision-canonical-v1");
    c.str(&revision.kind)
        .str(&revision.folder_id)
        .str(&revision.operation_id)
        .strs(&revision.parents)
        .uint(revision.revision)
        .str(revision.name.as_deref().unwrap_or(""))
        .str(revision.role.as_deref().unwrap_or(""))
        .bool(revision.tombstone)
        .bool(revision.merge)
        .str(&revision.created_at);
    c.into_bytes()
}

pub fn folder_revision_rkey(did: &str, revision: &FolderRevision) -> String {
    let canonical = folder_revision_canonical(revision);
    let digest = joined(
        "comail-folder-state-revision-rkey-v1",
        &[did.as_bytes(), &canonical],
    );
    format!("folder-state-{}", hex::encode(digest))
}

/// The claim key for a folder operation. A custom folder's first creation
/// uses a name-derived operation id (see [`custom_folder_operation_id`]) and
/// its own key derivation, so two writers creating the same name collide.
pub fn folder_operation_rkey(did: &str, folder_id: &str, operation_id: &str) -> String {
    let mut c;
    if let Some((name_digest, generation)) = parse_name_operation_id(operation_id) {
        if generation == 1 {
            c = Canonical::new("comail-folder-initial-name-operation-v1");
            c.str(did).str(operation_id);
        } else {
            c = Canonical::new("comail-folder-initial-name-operation-v2");
            c.str(did).str(name_digest).uint(generation);
        }
    } else {
        c = Canonical::new("comail-folder-state-operation-v1");
        c.str(did).str(folder_id).str(operation_id);
    }
    format!("folder-operation-{}", hex::encode(c.hash()))
}

/// A folder name compared without case: each character becomes the smallest
/// code point that is the same letter in another case.
///
/// comail uses Unicode simple case folding orbits here. We approximate an
/// orbit with the character's single-character upper and lower forms, which
/// agrees for the cases seen in practice (ASCII, Latin, Greek, the Kelvin
/// sign, long s). Only custom-folder creation depends on it.
pub fn fold_folder_name(name: &str) -> String {
    fn single(mut chars: impl Iterator<Item = char>) -> Option<char> {
        let first = chars.next()?;
        chars.next().is_none().then_some(first)
    }
    name.chars()
        .map(|c| {
            let lower = single(c.to_lowercase());
            let upper = single(c.to_uppercase());
            [
                Some(c),
                lower,
                upper,
                lower.and_then(|l| single(l.to_uppercase())),
                upper.and_then(|u| single(u.to_lowercase())),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(c)
        })
        .collect()
}

/// The operation id that reserves a custom folder name for its first
/// creation (generation 1) or a later one. `None` for a standard name.
pub fn custom_folder_operation_id(name: &str, generation: u64) -> Option<String> {
    let folded = fold_folder_name(name);
    if generation == 0
        || Role::ALL
            .iter()
            .any(|r| fold_folder_name(r.name()) == folded)
    {
        return None;
    }
    let initial = format!("initial-name-{}", hex::encode(sha256(folded.as_bytes())));
    Some(if generation == 1 {
        initial
    } else {
        format!("{initial}-g{generation}")
    })
}

fn parse_name_operation_id(operation_id: &str) -> Option<(&str, u64)> {
    let suffix = operation_id.strip_prefix("initial-name-")?;
    let is_digest = |s: &str| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if is_digest(suffix) {
        return Some((suffix, 1));
    }
    let (digest, generation) = suffix.split_once("-g")?;
    if !is_digest(digest) || generation.starts_with('0') {
        return None;
    }
    let number: u64 = generation.parse().ok()?;
    (number >= 2 && number.to_string() == generation).then_some((digest, number))
}

pub fn message_heads_digest<S: AsRef<str>>(heads: &[S]) -> String {
    Canonical::new("comail-message-state-heads-v1")
        .strs(heads)
        .id()
}

pub fn folder_heads_digest<S: AsRef<str>>(heads: &[S]) -> String {
    Canonical::new("comail-folder-state-heads-v1")
        .strs(heads)
        .id()
}

/// A folder named in a store request (comail's original placement form).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSelection {
    pub source_key: String,
    pub name: String,
    pub role: String,
}

impl FolderSelection {
    /// How comail's relay names a standard folder (`role:inbox`, `Inbox`, `inbox`).
    pub fn standard(role: Role) -> Self {
        Self {
            source_key: format!("role:{}", role.as_str()),
            name: role.name().into(),
            role: role.as_str().into(),
        }
    }
}

/// `requestDigest` for storing a message placed by folder selection. Inbound
/// delivery uses this with no source key and [`FolderSelection::standard`]`(Inbox)`.
pub fn store_request_digest(
    did: &str,
    source_key: &str,
    folders: &[FolderSelection],
    keywords: &[String],
    raw: &[u8],
) -> String {
    let mut c = Canonical::new("comail-authority-v3-store-request-v1");
    c.str(did).str(source_key).uint(folders.len() as u64);
    for folder in folders {
        c.str(&folder.source_key)
            .str(&folder.name)
            .str(&folder.role);
    }
    c.strs(keywords).bytes(raw).id()
}

/// `requestDigest` for storing a message placed by folder id (comail's
/// "native create"); its Sent copies use this.
pub fn create_request_digest(
    did: &str,
    source_key: &str,
    mailbox_ids: &[String],
    keywords: &[String],
    raw: &[u8],
) -> String {
    Canonical::new("comail-authority-v3-create-request-v1")
        .str(did)
        .str(source_key)
        .strs(mailbox_ids)
        .strs(keywords)
        .bytes(raw)
        .id()
}

/// A store digest with an explicit delivery date (`at` in UTC RFC 3339,
/// fractional seconds only when needed).
pub fn dated_request_digest(inner: &str, at: &str) -> String {
    Canonical::new("comail-authority-v3-dated-store-request-v1")
        .str(inner)
        .str(at)
        .id()
}

/// A store digest for a message stored with `deletePending: true`; `inner`
/// is the digest of the same request with it false.
pub fn deleted_request_digest(inner: &str) -> String {
    Canonical::new("comail-authority-v3-deleted-store-request-v1")
        .str(inner)
        .id()
}

/// The fields of a state change as comail's authority API commits to them.
#[derive(Debug, Clone, Default)]
pub struct StateMutation {
    pub snapshot_id: String,
    pub logical_message_id: String,
    pub operation_id: String,
    pub expected_heads: Vec<String>,
    pub expected_heads_digest: String,
    pub expected_state_digest: String,
    pub expected_height: u64,
    pub expected_revision_count: u64,
    pub version: String,
    pub mailbox_ids: Vec<String>,
    pub keywords: Vec<String>,
    pub delete_pending: bool,
    pub tombstone: bool,
}

pub fn state_mutation_digest(m: &StateMutation) -> String {
    Canonical::new("comail-authority-v3-state-mutation-v1")
        .str(&m.snapshot_id)
        .str(&m.logical_message_id)
        .str(&m.operation_id)
        .strs(&m.expected_heads)
        .str(&m.expected_heads_digest)
        .str(&m.expected_state_digest)
        .uint(m.expected_height)
        .uint(m.expected_revision_count)
        .str(&m.version)
        .strs(&m.mailbox_ids)
        .strs(&m.keywords)
        .bool(m.delete_pending)
        .bool(m.tombstone)
        .id()
}

/// `requestDigest` for replacing a draft's content.
pub fn draft_replace_digest(
    did: &str,
    source_key: &str,
    raw: &[u8],
    mutation_digest: &str,
) -> String {
    Canonical::new("comail-authority-v3-draft-replace-v1")
        .str(did)
        .str(source_key)
        .bytes(raw)
        .str(mutation_digest)
        .id()
}

pub fn submission_intent_rkey(did: &str, operation_id: &str) -> String {
    let mut h = BigEndian::new("comail-pds-submission-intent-v1");
    h.field(did).field(operation_id);
    format!("submission-{}", hex::encode(h.finish()))
}

/// Key of the relay's attempt and result records for one attempt.
pub fn submission_decision_rkey(did: &str, operation_id: &str, attempt: u32) -> String {
    let mut h = BigEndian::new("comail-pds-submission-decision-v1");
    h.field(did).field(operation_id).u32(attempt);
    format!("decision-{}", hex::encode(h.finish()))
}

#[allow(clippy::too_many_arguments)]
pub fn submission_request_digest(
    did: &str,
    operation_id: &str,
    logical_message_id: &str,
    fingerprint: &str,
    sender: &str,
    recipients: &[String],
    not_before: &str,
    dsn_notify: &[String],
) -> String {
    let mut h = BigEndian::new("comail-pds-submission-request-v1");
    h.field(did)
        .field(operation_id)
        .field(logical_message_id)
        .field(fingerprint)
        .field(sender)
        .list(recipients)
        .field(not_before)
        .list(dsn_notify);
    sha256_id(h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_dated_digest() {
        // docs/authority-v3-request-digests.md in comail's space-host.
        assert_eq!(
            dated_request_digest(
                "sha256-1eba972747cc834b07ac9b435e90441f0cb497c18919a065a70c7f9be0c57920",
                "2020-02-03T04:05:06Z"
            ),
            "sha256-0d13c7e792acb637e7c414506d8669f324f4807cb74d5582faed3b9a3dd1ff00"
        );
    }

    #[test]
    fn documented_draft_replace_digest() {
        let mutation = state_mutation_digest(&StateMutation {
            snapshot_id: "sha256-snapshot".into(),
            logical_message_id: "sha256-logical".into(),
            operation_id: "save".into(),
            expected_heads: vec!["state-one".into()],
            expected_heads_digest: "sha256-heads".into(),
            expected_state_digest: "sha256-state".into(),
            expected_height: 1,
            expected_revision_count: 1,
            version: "sha256-version".into(),
            mailbox_ids: vec!["folder-one".into()],
            keywords: vec!["$draft".into()],
            delete_pending: false,
            tombstone: false,
        });
        assert_eq!(
            draft_replace_digest(
                "did:plc:recipient",
                "native:draft",
                b"Subject: synthetic\r\n\r\nbody",
                &mutation
            ),
            "sha256-e7411cfb9d6b2536d4c50d19bb6436f120bce003bf5d1b1c8f2422ff13dd6800"
        );
    }

    #[test]
    fn name_operation_ids() {
        assert_eq!(custom_folder_operation_id("inbox", 1), None);
        let first = custom_folder_operation_id("Receipts", 1).unwrap();
        assert_eq!(
            Some(first.clone()),
            custom_folder_operation_id("RECEIPTS", 1)
        );
        assert_eq!(parse_name_operation_id(&first).map(|(_, g)| g), Some(1));
        let third = custom_folder_operation_id("Receipts", 3).unwrap();
        assert_eq!(parse_name_operation_id(&third).map(|(_, g)| g), Some(3));
        assert_eq!(parse_name_operation_id(&format!("{first}-g1")), None);
    }

    #[test]
    fn folding() {
        // ß has no single-character upper case, so it stays.
        assert_eq!(fold_folder_name("Straße"), "STRAßE");
        assert_eq!(
            fold_folder_name("\u{212A}elvin"),
            fold_folder_name("kelvin")
        );
        assert_eq!(fold_folder_name("ſ"), fold_folder_name("s"));
    }
}
