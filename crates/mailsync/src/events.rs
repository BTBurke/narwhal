//! What the worker tells its caller. Everything here is safe to print: it
//! carries counts, revs, CIDs and short reasons, never a token, a key, a
//! record value or a body (`docs/local-store.md`, "Privacy").

use mailcache::Counts;

/// One event from a running [`Worker`](crate::Worker).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// A sync committed: the store is now at `rev`.
    Synced {
        /// The revision the store is at.
        rev: String,
        /// What the store holds after the sync.
        counts: Counts,
        /// Whether this was full-state recovery rather than an incremental run.
        full: bool,
    },
    /// Body downloads advanced. `stored` is how many bodies the store holds,
    /// `queued` how many are still waiting (including those backing off).
    BodiesProgress {
        /// Bodies stored.
        stored: u64,
        /// Bodies still queued.
        queued: u64,
    },
    /// One body arrived and is now in the store.
    BodyArrived {
        /// The body's CID.
        cid: String,
    },
    /// The session ended: the caller has to sign in again. No retry helps.
    SignInNeeded,
    /// A failure the caller may want to show. It is a short, safe reason.
    Error(String),
}
