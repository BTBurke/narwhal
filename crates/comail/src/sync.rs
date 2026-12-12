//! Incremental sync of one mailbox repo: carrying a verified snapshot forward
//! through `com.atproto.space.listRepoOps`.
//!
//! [`Snapshot`](crate::Snapshot) is where a device starts: a whole repo,
//! verified against its commit, with the LtHash state the records fold to. From
//! there it asks `listRepoOps` for the changes after the snapshot's rev and
//! folds them into that state. Only the cursor survives between runs, not the
//! records: a rev and the 2,048-byte state ([`Cursor::to_bytes`]).
//!
//! # The first page re-delivers the export's own batch
//!
//! `listRepoOps` takes the snapshot's rev as `since`, and a bare rev decodes to
//! the cursor `(rev, 0)`: the op at index 0 of that batch is excluded and the
//! rest is delivered again. The state is not a set, so folding a re-delivered
//! op moves the digest somewhere no host agrees with. [`Cursor::apply_page`]
//! therefore drops every op that is not after the `since` the listing started
//! from, and [`RepoOp::is_after`](atproto_space::sync::RepoOp::is_after) is
//! what does it.
//!
//! The filter is against `since`, not the cursor's current rev, because a
//! listing may split one rev's batch across pages: the cursor advances as ops
//! are folded, but the rest of that batch on the next page is still after
//! `since` and must be folded. Only the rev the listing started from is
//! re-delivered.
//!
//! # Verifying the end
//!
//! After the last page the fold must equal the head commit's `data`, and its
//! rev must have caught up with the head's ([`Cursor::verify`]). A mismatch is
//! the signal to start over from a fresh [`Snapshot`](crate::Snapshot): the op
//! log may have been truncated, or the repo reset.

use atproto_space::commit::Commit;
use atproto_space::set_hash::{LtHash, SetHash};
use atproto_space::sync::RepoOp;

use crate::Invalid;

/// Where incremental sync of one mailbox repo stands.
#[derive(Debug, Clone)]
pub struct Cursor {
    /// The rev everything up to (and including) has been folded.
    pub rev: String,
    pub set_hash: LtHash,
}

impl Cursor {
    /// The cursor a verified snapshot leaves off at.
    pub fn from_snapshot(snapshot: &crate::Snapshot) -> Cursor {
        Cursor {
            rev: snapshot.commit.rev.clone(),
            set_hash: snapshot.set_hash.clone(),
        }
    }

    /// Fold one page of ops (in the order `listRepoOps` returns them). `since`
    /// is the rev this listing was started from (what was sent to
    /// `listRepoOps` as `since`, the same for every page of one listing). Ops
    /// not after `since` are skipped. Returns how many were applied. An op that
    /// can't be folded is an error and leaves the cursor unchanged (validate
    /// the whole page first).
    pub fn apply_page<'a>(
        &mut self,
        since: &str,
        ops: impl IntoIterator<Item = &'a RepoOp>,
    ) -> Result<usize, Invalid> {
        // Fold into a copy and only keep it when the whole page landed: one
        // unfoldable op must leave the cursor exactly as it was.
        let mut set_hash = self.set_hash.clone();
        let mut applied = 0;
        let mut rev = self.rev.clone();
        for op in ops.into_iter().filter(|op| op.is_after(since)) {
            op.apply(&mut set_hash)
                .map_err(|e| Invalid::new(format!("op {}/{}: {e}", op.collection, op.rkey)))?;
            if op.rev > rev {
                rev = op.rev.clone();
            }
            applied += 1;
        }
        self.set_hash = set_hash;
        self.rev = rev;
        Ok(applied)
    }

    /// After the last page: the fold must match the head commit (`data` ==
    /// digest, and `rev` == `head.rev` once all ops up to it are folded).
    /// Mismatch means start over from a snapshot.
    ///
    /// A head at or after the cursor's rev with a matching digest is accepted:
    /// the ops between them may have been no-ops for the fold, so there is
    /// nothing to fold and nothing to set.
    pub fn verify(&self, head: &Commit) -> Result<(), Invalid> {
        let digest = self.set_hash.digest();
        if digest != head.data {
            return Err(Invalid::new(format!(
                "the fold does not match the head commit: commit={}, fold={}",
                hex::encode(&head.data),
                hex::encode(&digest)
            )));
        }
        if head.rev < self.rev {
            return Err(Invalid::new(format!(
                "the head commit is behind the cursor: head={}, cursor={}",
                head.rev, self.rev
            )));
        }
        Ok(())
    }

    /// Compact form for local storage: the rev, length-prefixed, and the
    /// 2,048-byte state.
    pub fn to_bytes(&self) -> Vec<u8> {
        let rev = self.rev.as_bytes();
        let mut out = Vec::with_capacity(4 + rev.len() + 2048);
        out.extend_from_slice(&(rev.len() as u32).to_le_bytes());
        out.extend_from_slice(rev);
        out.extend_from_slice(&self.set_hash.state_bytes());
        out
    }

    /// Read a cursor written by [`Cursor::to_bytes`]. Truncated bytes, a rev
    /// that is not UTF-8 and a state of the wrong length are all refused.
    pub fn from_bytes(bytes: &[u8]) -> Result<Cursor, Invalid> {
        let Some(len_bytes) = bytes.get(..4) else {
            return Err(Invalid::new("a cursor is too short for its rev length"));
        };
        let len = u32::from_le_bytes(len_bytes.try_into().expect("four bytes")) as usize;
        let end = 4usize
            .checked_add(len)
            .ok_or_else(|| Invalid::new("a cursor's rev length overflows"))?;
        let rev = bytes
            .get(4..end)
            .ok_or_else(|| Invalid::new("a cursor is too short for its rev"))?;
        let rev = std::str::from_utf8(rev)
            .map_err(|e| Invalid::new(format!("a cursor's rev is not UTF-8: {e}")))?;
        let set_hash = LtHash::from_state_bytes(&bytes[end..])
            .map_err(|e| Invalid::new(format!("a cursor's state: {e}")))?;
        Ok(Cursor {
            rev: rev.to_owned(),
            set_hash,
        })
    }
}
