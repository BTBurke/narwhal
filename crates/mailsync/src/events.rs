//! What the worker tells its caller. Everything here is safe to print: it
//! carries counts, revs, CIDs and short reasons, never a token, a key, a
//! record value or a body (`docs/local-store.md`, "Privacy").

use std::time::Duration;

use mailcache::Counts;

use crate::Fault;

/// One event from a running [`Worker`](crate::Worker).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The live-update websocket (re)connected; the connection is live.
    Connected,
    /// The live-update websocket closed; the worker keeps polling until it
    /// reconnects.
    Disconnected,
    /// A sync started. It finishes with [`Event::Synced`], or with
    /// [`Event::TransportFailed`] (or an error event) when it did not commit.
    SyncStarted,
    /// A sync hit a transport failure and will retry after `retry_in`.
    /// `reason` is short and safe: a status or our own message, never a token,
    /// record value or body.
    TransportFailed {
        /// A short, safe reason.
        reason: String,
        /// How long until the worker tries again.
        retry_in: Duration,
    },
    /// The number of pending local writes changed.
    PendingChanged {
        /// Pending intents not yet confirmed by the PDS.
        pending: u64,
    },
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
    /// The view changed: an intent was submitted, confirmed, corrected or
    /// rejected, so the derived tables may show something else now.
    Changed,
    /// A pending write's claim came back through `listRepoOps`: the PDS has
    /// it.
    WriteConfirmed {
        /// The operation id the write carried.
        operation_id: String,
    },
    /// A write was refused (a 4xx from the PDS, or a batch comail would not
    /// build) and its intent dropped; the view fell back to confirmed state.
    WriteRejected {
        /// The operation id the write carried.
        operation_id: String,
        /// A short, safe reason: a status, never a record value.
        reason: String,
    },
    /// A write was confirmed but no longer holds in the confirmed state
    /// (another writer overwrote its field). One corrective intent was queued
    /// with the same change.
    WriteCorrected {
        /// The operation id of the write that was overwritten.
        operation_id: String,
    },
    /// The PDS has an outgoing message and its submission: comail delivers it
    /// from here.
    MessageSubmitted {
        /// The operation id the message was queued under.
        operation_id: String,
    },
    /// comail delivered an outgoing message to every recipient's server.
    MessageDelivered {
        /// The operation id the message was queued under.
        operation_id: String,
    },
    /// An outgoing message won't go out, or not to everyone. The store keeps
    /// it, with the reasons ([`mailcache::OutgoingState::Failed`]).
    MessageFailed {
        /// The operation id the message was queued under.
        operation_id: String,
    },
    /// The session ended: the caller has to sign in again. No retry helps.
    SignInNeeded,
    /// The mailbox can't be reached for a reason that is the PDS's or the
    /// account's state, not a bug: `kind` is one of
    /// [`crate::fault::unavailable`]. The worker stops; the app says why and
    /// offers to remove the account.
    MailboxUnavailable {
        /// The stable kind.
        kind: String,
    },
    /// A bug that will not fix itself (`docs/local-store.md`, "Errors"). The
    /// app asks the user to send a report. The same kind is reported once per
    /// run; a write's fault also names its operation.
    Fault(Fault),
    /// A failure the caller may want to show. It is a short, safe reason.
    Error(String),
}
