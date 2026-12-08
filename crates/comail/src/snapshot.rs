//! A whole mailbox repo at once: the STAR archive `com.atproto.space.getRepo`
//! returns, verified against its commit.
//!
//! This is how a device bootstraps: one download of every record (no blobs),
//! rather than paging `listRecords`. Reading and verifying the archive is
//! `atproto-space`'s consumer (a transcription of the reference one): record
//! paths in strict order, each record a DRISL map, each record's CID folded
//! into an LtHash whose digest must equal the commit's `data`. Only a match
//! means the whole repo arrived.
//!
//! Reading one's own repo with one's own session carries no MAC, so the
//! commit is trusted as far as the TLS connection to the user's PDS is; we
//! check it names this user's mailbox. A read through a space credential
//! should verify the MAC first (`atproto_space::sync::verify_repo_star`).

use atproto_space::commit::Commit;
use atproto_space::set_hash::LtHash;
use atproto_space::sync::read_repo_star_full;

use crate::Invalid;
use crate::ids;
use crate::records::{Entry, Record};

/// Every record of a mailbox repo, verified.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The commit the records add up to: `rev` is where incremental sync
    /// (`listRepoOps` with `since`) continues from.
    pub commit: Commit,
    /// The records' set hash, ready for incremental sync to apply ops to.
    pub set_hash: LtHash,
    /// Every record, in path order, with its CID.
    pub entries: Vec<(Entry, String)>,
}

/// Read and verify a `getRepo` archive of `did`'s mailbox repo, held in
/// memory (records only: tens of MB even for a large mailbox).
pub fn read(did: &str, star: &[u8]) -> Result<Snapshot, Invalid> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|e| Invalid::new(format!("runtime: {e}")))?;
    let repo = runtime
        .block_on(read_repo_star_full(star))
        .map_err(|e| Invalid::new(format!("archive: {e}")))?;
    if repo.commit.repo != did || repo.commit.space != ids::mailbox_space(did) {
        return Err(Invalid::new("the archive is another repo's"));
    }
    let mut entries = Vec::with_capacity(repo.records.len());
    for record in &repo.records {
        let value = record
            .decode_value()
            .map_err(|e| Invalid::new(e.to_string()))?;
        let json = atproto_dasl::json_from_ipld(&value);
        let decoded = Record::decode(&record.collection, &json)
            .map_err(|e| Invalid::new(format!("{}: {e}", record.path())))?;
        entries.push((
            Entry {
                rkey: record.rkey.clone(),
                record: decoded,
            },
            record.cid.to_string(),
        ));
    }
    Ok(Snapshot {
        commit: repo.commit,
        set_hash: repo.set_hash,
        entries,
    })
}
