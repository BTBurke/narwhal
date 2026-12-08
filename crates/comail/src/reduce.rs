//! From all of a mailbox's records to its current state: folders, and each
//! message's selected version, folders and keywords.
//!
//! Each message (and folder) has its own graph of revisions. Revisions are
//! applied in order of (revision height, operation id by UTF-8 bytes); each
//! field a revision carries overwrites it, each keyword assignment sets that
//! keyword, and a tombstone sticks. A message whose graph breaks comail's
//! rules is reported in [`Mailbox::problems`] and left out, so one bad graph
//! doesn't hide the rest of the mailbox.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::Invalid;
use crate::encode::Canonical;
use crate::ids::{self, Role};
use crate::records::{Entry, FolderRevision, Message, MessageRevision, Record};
use crate::validate::{self, standard_root_ok};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderState {
    pub folder_id: String,
    pub name: String,
    pub role: Option<Role>,
    pub tombstone: bool,
    pub heads: Vec<String>,
    pub height: u64,
    pub revision_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageState {
    pub logical_message_id: String,
    /// The selected version: the key of the `message` record whose bytes are
    /// current.
    pub version: String,
    pub mailbox_ids: Vec<String>,
    /// Keywords that are set, sorted.
    pub keywords: Vec<String>,
    pub delete_pending: bool,
    pub tombstone: bool,
    /// Revisions nothing points at yet, sorted. A change lists them all as parents.
    pub heads: Vec<String>,
    pub height: u64,
    pub revision_count: usize,
}

impl MessageState {
    pub fn has_keyword(&self, keyword: &str) -> bool {
        self.keywords.iter().any(|k| k == keyword)
    }

    pub fn heads_digest(&self) -> String {
        ids::message_heads_digest(&self.heads)
    }

    /// comail's digest of this state, which its state-change requests commit to.
    pub fn state_digest(&self) -> String {
        Canonical::new("comail-message-state-reduced-v1")
            .str(&self.logical_message_id)
            .str(&self.version)
            .strs(&self.mailbox_ids)
            .strs(&self.keywords)
            .bool(self.delete_pending)
            .bool(self.tombstone)
            .strs(&self.heads)
            .str(&self.heads_digest())
            .uint(self.height)
            .uint(self.revision_count as u64)
            .id()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    /// The logical message id, folder id or record key it concerns.
    pub subject: String,
    pub error: Invalid,
}

#[derive(Debug, Clone, Default)]
pub struct Mailbox {
    pub did: String,
    pub folders: BTreeMap<String, FolderState>,
    /// By logical message id, tombstoned ones included.
    pub messages: BTreeMap<String, MessageState>,
    /// Every message version, by its key (delivery fingerprint).
    pub versions: BTreeMap<String, Message>,
    pub problems: Vec<Problem>,
}

impl Mailbox {
    /// Reduce every record of the user's repo in the mailbox space.
    pub fn reduce(did: &str, entries: impl IntoIterator<Item = Entry>) -> Mailbox {
        let mut mailbox = Mailbox {
            did: did.to_owned(),
            ..Default::default()
        };
        let mut message_revisions: HashMap<String, Vec<(String, MessageRevision)>> = HashMap::new();
        let mut folder_revisions: HashMap<String, Vec<(String, FolderRevision)>> = HashMap::new();
        // Claim key -> the revision key it names, and per message the claims seen.
        let mut claims: HashMap<String, String> = HashMap::new();
        let mut claims_per_message: HashMap<String, usize> = HashMap::new();

        for entry in entries {
            if matches!(entry.record, Record::Other { .. }) {
                continue;
            }
            if let Err(error) = validate::validate(did, &entry.rkey, &entry.record) {
                mailbox.problems.push(Problem {
                    subject: entry.rkey,
                    error,
                });
                continue;
            }
            match entry.record {
                Record::Message(m) => {
                    mailbox.versions.insert(entry.rkey, m);
                }
                Record::MessageRevision(r) => {
                    message_revisions
                        .entry(r.logical_message_id.clone())
                        .or_default()
                        .push((entry.rkey, r));
                }
                Record::MessageOperation(op) => {
                    *claims_per_message.entry(op.logical_message_id).or_default() += 1;
                    claims.insert(entry.rkey, op.revision_rkey);
                }
                Record::FolderRevision(r) => {
                    folder_revisions
                        .entry(r.folder_id.clone())
                        .or_default()
                        .push((entry.rkey, r));
                }
                Record::FolderOperation(op) => {
                    claims.insert(entry.rkey, op.revision_rkey);
                }
                _ => {}
            }
        }

        for (folder_id, revisions) in folder_revisions {
            match reduce_folder(did, &folder_id, revisions, &claims) {
                Ok(state) => {
                    mailbox.folders.insert(folder_id, state);
                }
                Err(error) => mailbox.problems.push(Problem {
                    subject: folder_id,
                    error,
                }),
            }
        }
        mailbox.check_folder_set();

        for (logical, revisions) in message_revisions {
            let claimed = claims_per_message.get(&logical).copied().unwrap_or(0);
            match mailbox.reduce_message(&logical, revisions, &claims, claimed) {
                Ok(state) => {
                    mailbox.messages.insert(logical, state);
                }
                Err(error) => mailbox.problems.push(Problem {
                    subject: logical,
                    error,
                }),
            }
        }
        mailbox
    }

    pub fn folder(&self, role: Role) -> Option<&FolderState> {
        self.folders.get(&ids::standard_folder_id(&self.did, role))
    }

    /// Live folders: standard ones first in [`Role::ALL`] order, then custom by name.
    pub fn live_folders(&self) -> Vec<&FolderState> {
        let mut folders: Vec<&FolderState> =
            self.folders.values().filter(|f| !f.tombstone).collect();
        folders.sort_by(|a, b| {
            let rank = |f: &FolderState| f.role.map_or(Role::ALL.len(), |r| r as usize);
            rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
        });
        folders
    }

    /// Messages not deleted, with their selected version.
    pub fn live_messages(&self) -> impl Iterator<Item = (&MessageState, &Message)> {
        self.messages
            .values()
            .filter(|m| !m.tombstone)
            .filter_map(|m| self.versions.get(&m.version).map(|v| (m, v)))
    }

    pub fn messages_in(&self, folder_id: &str) -> Vec<(&MessageState, &Message)> {
        self.live_messages()
            .filter(|(m, _)| m.mailbox_ids.iter().any(|id| id == folder_id))
            .collect()
    }

    fn check_folder_set(&mut self) {
        for role in Role::ALL {
            let id = ids::standard_folder_id(&self.did, role);
            if !self.folders.contains_key(&id) {
                self.problems.push(Problem {
                    subject: id,
                    error: Invalid::new(format!("{} folder missing", role.name())),
                });
            }
        }
        let mut seen = BTreeSet::new();
        for folder in self.folders.values().filter(|f| !f.tombstone) {
            if !seen.insert(ids::fold_folder_name(&folder.name)) {
                self.problems.push(Problem {
                    subject: folder.folder_id.clone(),
                    error: Invalid::new("two live folders with the same name"),
                });
            }
        }
    }

    fn reduce_message(
        &self,
        logical: &str,
        revisions: Vec<(String, MessageRevision)>,
        claims: &HashMap<String, String>,
        claimed: usize,
    ) -> Result<MessageState, Invalid> {
        let mut operations = BTreeSet::new();
        for (rkey, r) in &revisions {
            if !operations.insert(r.operation_id.as_str()) {
                return Err(Invalid::new("two revisions with one operation id"));
            }
            let claim = ids::message_operation_rkey(&self.did, logical, &r.operation_id);
            if claims.get(&claim) != Some(rkey) {
                return Err(Invalid::new("revision without its operation claim"));
            }
            if let Some(version) = &r.version
                && self
                    .versions
                    .get(version)
                    .is_none_or(|m| m.logical_message_id != logical)
            {
                return Err(Invalid::new("version is not one of this message's"));
            }
            if r.mailbox_ids
                .iter()
                .flatten()
                .any(|id| !self.folders.contains_key(id))
            {
                return Err(Invalid::new("folder doesn't exist"));
            }
        }
        if claimed != revisions.len() {
            return Err(Invalid::new("operation claims and revisions don't match"));
        }
        let graph = Graph::check(
            revisions
                .iter()
                .map(|(k, r)| (k.as_str(), r.revision, r.parents.as_slice())),
        )?;
        let roots: Vec<_> = revisions
            .iter()
            .filter(|(_, r)| r.parents.is_empty())
            .collect();
        if roots.len() != 1 {
            return Err(Invalid::new("expected one first revision"));
        }

        let mut events: Vec<&(String, MessageRevision)> = revisions.iter().collect();
        events.sort_by(|(_, a), (_, b)| {
            a.revision
                .cmp(&b.revision)
                .then_with(|| a.operation_id.cmp(&b.operation_id))
        });

        let mut causal_tombstone: HashMap<&str, bool> = HashMap::new();
        let mut state = MessageState {
            logical_message_id: logical.to_owned(),
            version: String::new(),
            mailbox_ids: Vec::new(),
            keywords: Vec::new(),
            delete_pending: false,
            tombstone: false,
            heads: graph.heads,
            height: 0,
            revision_count: revisions.len(),
        };
        let mut keywords: BTreeMap<&str, bool> = BTreeMap::new();
        for (rkey, r) in events {
            let after_tombstone = r
                .parents
                .iter()
                .any(|p| causal_tombstone.get(p.as_str()).copied().unwrap_or(false));
            if after_tombstone && r.has_live_assignments() {
                return Err(Invalid::new("change after a deletion"));
            }
            causal_tombstone.insert(rkey, after_tombstone || r.tombstone);
            state.height = state.height.max(r.revision);
            if let Some(version) = &r.version {
                state.version.clone_from(version);
            }
            if let Some(ids) = &r.mailbox_ids {
                state.mailbox_ids.clone_from(ids);
            }
            for keyword in r.keywords.iter().flatten() {
                keywords.insert(&keyword.name, keyword.present);
            }
            if let Some(pending) = r.delete_pending {
                state.delete_pending = pending;
            }
            state.tombstone |= r.tombstone;
        }
        if state.tombstone {
            state.delete_pending = false;
        } else if state
            .mailbox_ids
            .iter()
            .any(|id| self.folders.get(id).is_none_or(|f| f.tombstone))
        {
            return Err(Invalid::new("live message in a deleted folder"));
        }
        state.keywords = keywords
            .into_iter()
            .filter(|(_, present)| *present)
            .map(|(k, _)| k.to_owned())
            .collect();
        Ok(state)
    }
}

fn reduce_folder(
    did: &str,
    folder_id: &str,
    revisions: Vec<(String, FolderRevision)>,
    claims: &HashMap<String, String>,
) -> Result<FolderState, Invalid> {
    let mut operations = BTreeSet::new();
    for (rkey, r) in &revisions {
        if !operations.insert(r.operation_id.as_str()) {
            return Err(Invalid::new("two revisions with one operation id"));
        }
        if claims.get(&ids::folder_operation_rkey(did, folder_id, &r.operation_id)) != Some(rkey) {
            return Err(Invalid::new("revision without its operation claim"));
        }
        if r.parents.is_empty()
            && (r.revision != 1
                || r.name.is_none()
                || r.tombstone
                || r.merge
                || !standard_root_ok(did, folder_id, r))
        {
            return Err(Invalid::new("invalid first folder revision"));
        }
    }
    let graph = Graph::check(
        revisions
            .iter()
            .map(|(k, r)| (k.as_str(), r.revision, r.parents.as_slice())),
    )?;

    let mut events: Vec<&(String, FolderRevision)> = revisions.iter().collect();
    events.sort_by(|(_, a), (_, b)| {
        a.revision
            .cmp(&b.revision)
            .then_with(|| a.operation_id.cmp(&b.operation_id))
    });
    let mut causal_tombstone: HashMap<&str, bool> = HashMap::new();
    let mut state = FolderState {
        folder_id: folder_id.to_owned(),
        name: String::new(),
        role: None,
        tombstone: false,
        heads: graph.heads,
        height: 0,
        revision_count: revisions.len(),
    };
    for (rkey, r) in events {
        let after_tombstone = r
            .parents
            .iter()
            .any(|p| causal_tombstone.get(p.as_str()).copied().unwrap_or(false));
        if after_tombstone && (r.name.is_some() || r.role.is_some()) {
            return Err(Invalid::new("change after a deletion"));
        }
        causal_tombstone.insert(rkey, after_tombstone || r.tombstone);
        state.height = state.height.max(r.revision);
        if let Some(name) = &r.name {
            state.name.clone_from(name);
        }
        if r.role.is_some() {
            state.role = validate::role_of(r.role.as_deref());
        }
        state.tombstone |= r.tombstone;
    }
    Ok(state)
}

struct Graph {
    heads: Vec<String>,
}

impl Graph {
    /// Parents exist, sit lower, and each revision is exactly one above its
    /// highest parent. Returns the heads, sorted.
    fn check<'a>(
        nodes: impl Iterator<Item = (&'a str, u64, &'a [String])> + Clone,
    ) -> Result<Graph, Invalid> {
        let heights: HashMap<&str, u64> = nodes.clone().map(|(k, h, _)| (k, h)).collect();
        if heights.len() != nodes.clone().count() {
            return Err(Invalid::new("duplicate revision key"));
        }
        let mut parented = BTreeSet::new();
        for (_, height, parents) in nodes.clone() {
            if parents.is_empty() {
                continue;
            }
            let mut highest = 0;
            for parent in parents {
                let parent_height = *heights
                    .get(parent.as_str())
                    .ok_or_else(|| Invalid::new("missing parent revision"))?;
                if parent_height >= height {
                    return Err(Invalid::new("parent is not lower"));
                }
                highest = highest.max(parent_height);
                parented.insert(parent.as_str());
            }
            if height != highest + 1 {
                return Err(Invalid::new("revision height mismatch"));
            }
        }
        let mut heads: Vec<String> = nodes
            .map(|(k, _, _)| k)
            .filter(|k| !parented.contains(k))
            .map(str::to_owned)
            .collect();
        heads.sort();
        Ok(Graph { heads })
    }
}
