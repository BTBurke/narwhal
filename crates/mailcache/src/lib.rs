//! A mailbox's mail on the device: `state.sqlite` keeps every record and the
//! tables reduced from them; `blobs.sqlite` keeps the message bodies and the
//! download queue.
//!
//! This is the storage `docs/local-store.md` describes. It has no gpui and no
//! network: callers hand it verified snapshots, verified op pages and bodies,
//! and it hands back folders, message summaries, bodies and the sync cursor.
//!
//! ```no_run
//! # let snapshot: comail::Snapshot = unimplemented!();
//! let mut cache = mailcache::Cache::open("/tmp/accounts/did:plc:example", "did:plc:example")?;
//! cache.replace_all(&snapshot)?;
//! for folder in cache.folders()? {
//!     println!("{}", folder.name);
//! }
//! # Ok::<(), mailcache::Error>(())
//! ```

mod blobs;
mod derive;
mod error;
mod schema;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use atproto_space::commit::Commit;
use atproto_space::set_hash::{LtHash, SetHash as _};
use atproto_space::sync::RepoOp;
use comail::Snapshot;
use comail::sync::Cursor;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

pub use error::{Error, Result};

/// A folder as the reduced mailbox has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub folder_id: String,
    pub name: String,
    /// `inbox`, `archive`, ... for a standard folder, `None` for a custom one.
    pub role: Option<String>,
    pub live: bool,
}

/// One version of one message, with the header columns once its body is here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSummary {
    pub logical_id: String,
    /// The `message` record the current version names.
    pub version_rkey: String,
    pub blob_cid: String,
    pub size: i64,
    pub delivered_at: Option<String>,
    /// The set keywords, sorted.
    pub keywords: Vec<String>,
    pub live: bool,
    /// Current heads, for writes.
    pub heads: Vec<String>,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub subject: Option<String>,
    pub snippet: Option<String>,
    pub sent_at: Option<String>,
    pub has_attachments: Option<bool>,
}

impl From<derive::Row> for MessageSummary {
    fn from(row: derive::Row) -> Self {
        MessageSummary {
            logical_id: row.logical_id,
            version_rkey: row.version_rkey,
            blob_cid: row.blob_cid,
            size: row.size,
            delivered_at: row.delivered_at,
            keywords: row.keywords,
            live: row.live,
            heads: row.heads,
            from_name: row.from_name,
            from_addr: row.from_addr,
            subject: row.subject_line,
            snippet: row.snippet,
            sent_at: row.sent_at,
            has_attachments: row.has_attachments,
        }
    }
}

/// One queued body download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    pub cid: String,
    /// Lower runs first.
    pub priority: i64,
    pub attempts: i64,
}

/// How much the two files hold.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub records: u64,
    pub folders: u64,
    pub messages: u64,
    pub live_messages: u64,
    pub problems: u64,
    pub blobs: u64,
    pub queued: u64,
}

/// One `listRepoOps` entry: the op and the value the host inlined for it, if
/// any. Callers that have `spaces::Op` build this from `op` and `value`.
#[derive(Debug, Clone, Copy)]
pub struct Op<'a> {
    pub op: &'a RepoOp,
    pub value: Option<&'a serde_json::Value>,
}

impl<'a> Op<'a> {
    pub fn new(op: &'a RepoOp, value: Option<&'a serde_json::Value>) -> Self {
        Self { op, value }
    }
}

/// The per-account store.
pub struct Cache {
    dir: PathBuf,
    did: String,
    state: Connection,
    blobs: Connection,
}

impl Cache {
    /// Open (or create) an account's directory and its two databases.
    ///
    /// The directory is created `0700` on Unix. Both files run in WAL mode and
    /// carry a schema version in `user_version`.
    pub fn open(dir: impl AsRef<Path>, did: &str) -> Result<Cache> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let state = Connection::open(dir.join("state.sqlite"))?;
        schema::prepare(&state)?;
        schema::migrate_state(&state)?;
        let blobs = Connection::open(dir.join("blobs.sqlite"))?;
        schema::prepare(&blobs)?;
        schema::migrate_blobs(&blobs)?;
        Ok(Cache {
            dir,
            did: did.to_owned(),
            state,
            blobs,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn did(&self) -> &str {
        &self.did
    }

    /// Replace every record with a verified snapshot's, set the cursor and
    /// rebuild the derived tables, all in one transaction.
    pub fn replace_all(&mut self, snapshot: &Snapshot) -> Result<()> {
        let tx = self
            .state
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM records", [])?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO records (collection, rkey, cid, subject, value)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (entry, cid) in &snapshot.entries {
                let value = serde_json::to_string(&entry.record.to_value())?;
                let subject = derive::record_subject(&entry.record);
                insert.execute(params![
                    entry.record.collection(),
                    entry.rkey,
                    cid,
                    subject,
                    value
                ])?;
            }
        }
        tx.execute("DELETE FROM repo", [])?;
        tx.execute(
            "INSERT INTO repo (did, space, rev, set_hash, synced_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                self.did,
                snapshot.commit.space,
                snapshot.commit.rev,
                snapshot.set_hash.state_bytes(),
                blobs::now()
            ],
        )?;
        derive::rebuild_all(&tx, &self.blobs, &self.did)?;
        tx.commit()?;
        Ok(())
    }

    /// Begin one incremental run. The caller applies every page of one
    /// `listRepoOps` listing to the returned [`Sync`] and then calls
    /// [`Sync::finish`] with the listing's head commit.
    ///
    /// Dropping the value without finishing rolls everything back.
    pub fn begin_sync(&mut self) -> Result<Sync<'_>> {
        let tx = self
            .state
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let cursor = read_cursor(&tx)?.ok_or_else(|| {
            Error::Recovery("there is no sync cursor; start from a snapshot".to_owned())
        })?;
        let since = cursor.rev.clone();
        Ok(Sync {
            tx,
            blobs: &self.blobs,
            did: self.did.clone(),
            since,
            cursor,
            staged: std::collections::BTreeMap::new(),
            poisoned: false,
        })
    }

    /// Drop the derived tables and build them again from `records`, offline.
    pub fn rebuild(&mut self) -> Result<()> {
        let tx = self
            .state
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        derive::rebuild_all(&tx, &self.blobs, &self.did)?;
        tx.commit()?;
        Ok(())
    }

    /// Every folder, standard ones first in [`Role::ALL`](comail::Role::ALL)
    /// order, then custom ones by name.
    pub fn folders(&self) -> Result<Vec<Folder>> {
        let mut stmt = self
            .state
            .prepare("SELECT folder_id, name, role, live FROM folders")?;
        let rows = stmt.query_map([], |row| {
            Ok(Folder {
                folder_id: row.get(0)?,
                name: row.get(1)?,
                role: row.get(2)?,
                live: row.get::<_, i64>(3)? != 0,
            })
        })?;
        let mut folders = Vec::new();
        for row in rows {
            folders.push(row?);
        }
        folders.sort_by(|a, b| {
            folder_rank(a.role.as_deref())
                .cmp(&folder_rank(b.role.as_deref()))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.folder_id.cmp(&b.folder_id))
        });
        Ok(folders)
    }

    /// Live messages in `folder_id`, newest `delivered_at` first.
    pub fn messages_in(&self, folder_id: &str) -> Result<Vec<MessageSummary>> {
        let sql = format!(
            "SELECT {} FROM messages
              WHERE live = 1
                AND logical_id IN (SELECT logical_id FROM message_folders WHERE folder_id = ?1)
              ORDER BY delivered_at DESC, logical_id ASC",
            derive::MESSAGE_COLUMNS
        );
        let mut stmt = self.state.prepare(&sql)?;
        let rows = stmt.query_map([folder_id], derive::row_from)?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(MessageSummary::from(row?));
        }
        Ok(messages)
    }

    /// One message by logical id, live or not.
    pub fn message(&self, logical_id: &str) -> Result<Option<MessageSummary>> {
        let sql = format!(
            "SELECT {} FROM messages WHERE logical_id = ?1",
            derive::MESSAGE_COLUMNS
        );
        let row = self
            .state
            .query_row(&sql, [logical_id], derive::row_from)
            .optional()?;
        Ok(row.map(MessageSummary::from))
    }

    /// The stored cursor, or `None` before a snapshot has landed.
    pub fn cursor(&self) -> Result<Option<Cursor>> {
        read_cursor(&self.state)
    }

    pub fn counts(&self) -> Result<Counts> {
        Ok(Counts {
            records: count(&self.state, "SELECT COUNT(*) FROM records")?,
            folders: count(&self.state, "SELECT COUNT(*) FROM folders")?,
            messages: count(&self.state, "SELECT COUNT(*) FROM messages")?,
            live_messages: count(&self.state, "SELECT COUNT(*) FROM messages WHERE live = 1")?,
            problems: count(&self.state, "SELECT COUNT(*) FROM problems")?,
            blobs: count(&self.blobs, "SELECT COUNT(*) FROM blobs")?,
            queued: count(&self.blobs, "SELECT COUNT(*) FROM queue")?,
        })
    }

    /// Queue every live message's body that isn't here yet, in the doc's
    /// download order. Returns how many rows were added.
    pub fn enqueue_bodies(&mut self) -> Result<usize> {
        blobs::enqueue(&self.state, &self.blobs)
    }

    /// The next `limit` bodies to fetch, available now, in priority order.
    pub fn next_batch(&self, limit: usize) -> Result<Vec<Queued>> {
        blobs::next_batch(&self.blobs, limit)
    }

    /// Record a failed download and back off. `reason` must be a status or a
    /// short description, never body content.
    pub fn failed(&mut self, cid: &str, reason: &str) -> Result<()> {
        blobs::failed(&self.blobs, cid, reason)
    }

    /// Validate a body against its `message` record, store it, fill the
    /// message's header columns and take it off the queue.
    pub fn store_body(&mut self, cid: &str, bytes: &[u8]) -> Result<()> {
        blobs::store(&self.state, &self.blobs, &self.did, cid, bytes)
    }

    /// A stored body, through incremental blob I/O.
    pub fn read_body(&self, cid: &str) -> Result<Option<Vec<u8>>> {
        blobs::read_body(&self.blobs, cid)
    }
}

/// One incremental sync run: a transaction over `state.sqlite` that commits
/// only after the fold is checked against the head commit.
pub struct Sync<'a> {
    tx: Transaction<'a>,
    blobs: &'a Connection,
    did: String,
    /// The rev the listing started from; every page filters against it.
    since: String,
    cursor: Cursor,
    staged: std::collections::BTreeMap<(String, String), Stage>,
    poisoned: bool,
}

#[derive(Default)]
struct Stage {
    /// The record's CID after this op; `None` is a delete.
    cid: Option<String>,
    /// The value this op inlined, if any.
    value: Option<serde_json::Value>,
}

/// One record write collected while finishing a run.
struct Write {
    collection: String,
    rkey: String,
    cid: Option<String>,
    subject: Option<String>,
    value: String,
}

impl Sync<'_> {
    /// Apply one page of a listing. Ops not after the listing's `since` are
    /// skipped, as [`Cursor::apply_page`] does.
    ///
    /// A `prev` that is not what the local copy holds, a value that does not
    /// match its op's CID, or a page that cannot be folded fails with
    /// [`Error::needs_full_recovery`] and poisons the run.
    pub fn apply_page(&mut self, ops: &[Op<'_>]) -> Result<usize> {
        let result = self.apply_page_inner(ops);
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }

    fn apply_page_inner(&mut self, ops: &[Op<'_>]) -> Result<usize> {
        let applied = self
            .cursor
            .apply_page(&self.since, ops.iter().map(|entry| entry.op))
            .map_err(|error| Error::Recovery(format!("the op log cannot be folded: {error}")))?;
        for entry in ops {
            let op = entry.op;
            if !op.is_after(&self.since) {
                continue;
            }
            let key = (op.collection.clone(), op.rkey.clone());
            let current = match self.staged.get(&key) {
                Some(stage) => stage.cid.clone(),
                None => stored_cid(&self.tx, &op.collection, &op.rkey)?,
            };
            if current.as_deref() != op.prev.as_deref() {
                return Err(Error::Recovery(format!(
                    "{}/{}: the local copy holds a different record",
                    op.collection, op.rkey
                )));
            }
            if let Some(value) = entry.value {
                let cid = op.cid.as_deref().ok_or_else(|| {
                    Error::Recovery(format!(
                        "{}/{}: a value inlined on a delete",
                        op.collection, op.rkey
                    ))
                })?;
                let computed = atproto_dasl::atproto_json::compute_cid(value)
                    .map_err(|_| {
                        Error::Recovery(format!(
                            "{}/{}: the inlined value cannot be encoded",
                            op.collection, op.rkey
                        ))
                    })?
                    .to_string();
                if computed != cid {
                    return Err(Error::Recovery(format!(
                        "{}/{}: the inlined value does not match its op's CID",
                        op.collection, op.rkey
                    )));
                }
            }
            let stage = self.staged.entry(key).or_default();
            stage.cid = op.cid.clone();
            stage.value = entry.value.cloned();
        }
        Ok(applied)
    }

    /// Check the folded set hash and rev against the listing's head commit,
    /// write the records, re-reduce the touched subjects and commit. On any
    /// error the transaction rolls back.
    pub fn finish(self, head: &Commit) -> Result<()> {
        if self.poisoned {
            return Err(Error::Recovery(
                "the incremental run already failed; discard it".to_owned(),
            ));
        }
        self.cursor.verify(head).map_err(|error| {
            Error::Recovery(format!(
                "the op log does not end at the head commit: {error}"
            ))
        })?;

        let did = self.did.clone();
        let mut subjects = BTreeSet::new();
        let mut rkeys = BTreeSet::new();
        let mut folders = BTreeSet::new();
        let mut writes: Vec<Write> = Vec::new();

        for ((collection, rkey), stage) in &self.staged {
            let old = stored_subject(&self.tx, collection, rkey)?;
            if let Some(subject) = &old {
                subjects.insert(subject.clone());
                if derive::is_folder_collection(collection) {
                    folders.insert(subject.clone());
                }
            }
            rkeys.insert(rkey.clone());
            if let Some(cid) = &stage.cid {
                let value = stage.value.as_ref().ok_or_else(|| {
                    Error::Recovery(format!(
                        "{collection}/{rkey}: the listing did not inline the current value"
                    ))
                })?;
                let record = comail::Record::decode(collection, value).map_err(|_| {
                    Error::Recovery(format!(
                        "{collection}/{rkey}: the inlined value is not a record"
                    ))
                })?;
                let subject = derive::record_subject(&record);
                if let Some(subject) = &subject {
                    subjects.insert(subject.clone());
                    if derive::is_folder_collection(collection) {
                        folders.insert(subject.clone());
                    }
                }
                writes.push(Write {
                    collection: collection.clone(),
                    rkey: rkey.clone(),
                    cid: Some(cid.clone()),
                    subject,
                    value: serde_json::to_string(value)?,
                });
            } else {
                writes.push(Write {
                    collection: collection.clone(),
                    rkey: rkey.clone(),
                    cid: None,
                    subject: None,
                    value: String::new(),
                });
            }
        }

        for write in &writes {
            match &write.cid {
                Some(cid) => {
                    self.tx.execute(
                        "INSERT OR REPLACE INTO records (collection, rkey, cid, subject, value)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            write.collection,
                            write.rkey,
                            cid,
                            write.subject,
                            write.value
                        ],
                    )?;
                }
                None => {
                    self.tx.execute(
                        "DELETE FROM records WHERE collection = ?1 AND rkey = ?2",
                        params![write.collection, write.rkey],
                    )?;
                }
            }
        }

        // A folder change can make messages in it live or not; re-reduce them
        // even though their own records didn't move.
        if !folders.is_empty() {
            let placeholders = derive::placeholders(folders.len());
            let sql = format!(
                "SELECT DISTINCT logical_id FROM message_folders WHERE folder_id IN ({placeholders})"
            );
            let mut stmt = self.tx.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(folders.iter()), |row| {
                row.get::<_, String>(0)
            })?;
            for row in rows {
                subjects.insert(row?);
            }
        }

        // `verify` accepts a head a rev ahead with the same fold; move the
        // cursor to it so the next listing starts after what we have seen.
        let rev = if head.rev > self.cursor.rev {
            head.rev.clone()
        } else {
            self.cursor.rev.clone()
        };
        let set_hash = self.cursor.set_hash.state_bytes();
        let updated = self.tx.execute(
            "UPDATE repo SET space = ?1, rev = ?2, set_hash = ?3, synced_at = ?4",
            params![&head.space, &rev, &set_hash, blobs::now()],
        )?;
        if updated == 0 {
            self.tx.execute(
                "INSERT INTO repo (did, space, rev, set_hash, synced_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![&did, &head.space, &rev, &set_hash, blobs::now()],
            )?;
        }
        derive::rebuild_subset(&self.tx, self.blobs, &did, &subjects, &rkeys)?;
        self.tx.commit()?;
        Ok(())
    }

    /// Abandon the run explicitly. Dropping does the same.
    pub fn rollback(self) -> Result<()> {
        self.tx.rollback()?;
        Ok(())
    }
}

fn read_cursor(conn: &Connection) -> Result<Option<Cursor>> {
    let row: Option<(String, Vec<u8>)> = conn
        .query_row("SELECT rev, set_hash FROM repo LIMIT 1", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    let Some((rev, bytes)) = row else {
        return Ok(None);
    };
    let set_hash = LtHash::from_state_bytes(&bytes)
        .map_err(|error| Error::Recovery(format!("the stored set hash: {error}")))?;
    Ok(Some(Cursor { rev, set_hash }))
}

fn stored_cid(conn: &Connection, collection: &str, rkey: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT cid FROM records WHERE collection = ?1 AND rkey = ?2",
            params![collection, rkey],
            |row| row.get(0),
        )
        .optional()?)
}

fn stored_subject(conn: &Connection, collection: &str, rkey: &str) -> Result<Option<String>> {
    let subject: Option<Option<String>> = conn
        .query_row(
            "SELECT subject FROM records WHERE collection = ?1 AND rkey = ?2",
            params![collection, rkey],
            |row| row.get(0),
        )
        .optional()?;
    Ok(subject.flatten())
}

fn count(conn: &Connection, sql: &str) -> Result<u64> {
    let value: i64 = conn.query_row(sql, [], |row| row.get(0))?;
    Ok(value.max(0) as u64)
}

fn folder_rank(role: Option<&str>) -> usize {
    role.and_then(comail::Role::parse)
        .map_or(comail::Role::ALL.len(), |role| role as usize)
}
