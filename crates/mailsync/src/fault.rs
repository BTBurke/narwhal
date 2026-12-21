//! What an error means: one classification, in one place
//! (`docs/local-store.md`, "Writing", the table under "Errors").
//!
//! Every error the worker meets falls in one of four bins:
//!
//! - **Retryable**: the worker retries quietly with its backoff (5 s doubling
//!   to 5 min). Nothing is shown.
//! - **Needs the user**: the session lapsed; the app asks them to sign in
//!   again. Nothing else asks the user to act.
//! - **Conflict**: a newer write or a moot change; the write path settles it
//!   silently.
//! - **Not retryable**: a bug (ours, the PDS's or another client's) that will
//!   never fix itself. A write in this bin is dropped at once and the app
//!   offers to send a report. The fault's `kind` is a stable fingerprint.
//!
//! Everything here is a pure function of what a caller observed, so the whole
//! table is unit-tested. Details never carry a token, key, nonce, record
//! value, subject, address or body: statuses, XRPC error names and messages,
//! and our own error chains only.

use mailcache::Error as StoreError;
use signin::Error as SignInError;

/// A bug that will not fix itself, as the worker reports it: a stable `kind`
/// (what the app dedupes and the report carries), a short safe `detail`, and
/// the operation id when it is a write's fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    /// One of [`kind`].
    pub kind: &'static str,
    /// Short and safe: a status, an XRPC error name and message, an error
    /// chain. Never a token, key, record value, subject, address or body.
    pub detail: String,
    /// The intent's operation id, for a write's fault.
    pub op: Option<String>,
}

impl Fault {
    /// A fault with the given kind and detail; the detail is made one short,
    /// safe line.
    pub fn new(kind: &'static str, detail: impl Into<String>) -> Fault {
        Fault {
            kind,
            detail: self::detail(detail),
            op: None,
        }
    }

    /// The same fault, for a write's intent.
    pub fn for_op(mut self, op: impl Into<String>) -> Fault {
        self.op = Some(op.into());
        self
    }

    /// A one-line description, safe to print.
    pub fn message(&self) -> String {
        format!("{}: {}", self.kind, self.detail)
    }
}

/// A stable fingerprint for a bug that will not fix itself. The variants are
/// the table's "not retryable" rows; the strings are what the app dedupes and
/// what a report carries.
pub mod kind {
    /// `applyWrites` answered 4xx with an XRPC error.
    pub const WRITE_REFUSED: &str = "write-refused";
    /// The PDS refused an outgoing message, or it can't be built.
    pub const SEND_REFUSED: &str = "send-refused";
    /// A batch `comail` refuses to build.
    pub const WRITE_UNBUILDABLE: &str = "write-unbuildable";
    /// The repo snapshot does not verify (MAC or LtHash).
    pub const SNAPSHOT_UNVERIFIED: &str = "snapshot-unverified";
    /// The delegation token request was refused, or its answer was unusable.
    pub const DELEGATION_REFUSED: &str = "delegation-refused";
    /// `authorizeSpaceSync` refused a delegation token it should accept.
    pub const AUTHORIZE_REFUSED: &str = "authorize-refused";
    /// The local store failed in a way a retry cannot fix.
    pub const STORE: &str = "store";
    /// The client is configured wrong (wrong server, bad settings).
    pub const CONFIG: &str = "config";
    /// The reducer refused records: the `problems` count grew.
    pub const RECORDS_REFUSED: &str = "records-refused";
    /// A downloaded body failed validation against its record.
    pub const BODY_REFUSED: &str = "body-refused";
}

/// What one error means (the table under "Errors" in `docs/local-store.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Bin 1: retried quietly with the worker's backoff, no UI.
    Retry,
    /// Bin 2: the session lapsed; the app asks the user to sign in again.
    SignInAgain,
    /// Bin 3: a newer write or a moot change; settled silently.
    Conflict,
    /// Bin 4: a bug, with its stable kind. Not retryable.
    Bug(&'static str),
    /// Bin 5: the mailbox can't be reached, for a reason that is a state of
    /// the user's PDS or account rather than our bug (the space is gone, the
    /// account is deactivated, the app isn't allowed). Not retried and not
    /// reported: the app says why and offers to remove the account.
    Unavailable(&'static str),
}

/// Why a mailbox is unavailable (bin 5): stable kinds, as the event carries
/// them.
pub mod unavailable {
    /// `SpaceNotFound`: the PDS has no such space (never made, or lost).
    pub const SPACE_NOT_FOUND: &str = "space-not-found";
    /// `SpaceDeleted`: the space was deleted.
    pub const SPACE_DELETED: &str = "space-deleted";
    /// `RepoDeactivated`: the account is deactivated on its PDS.
    pub const ACCOUNT_DEACTIVATED: &str = "account-deactivated";
    /// `RepoTakendown`: the account was taken down.
    pub const ACCOUNT_TAKEN_DOWN: &str = "account-taken-down";
    /// `AccountNotAuthorized`, `AppNotAuthorized`, `NotAuthorized`: the
    /// space's policy doesn't let this account or app read it.
    pub const NOT_AUTHORIZED: &str = "not-authorized";
    /// `RegistrationNotConfirmed`: the PDS hasn't confirmed this app's
    /// access to the space.
    pub const REGISTRATION_NOT_CONFIRMED: &str = "registration-not-confirmed";

    /// The kind for an `authorizeSpaceSync` XRPC error name, if the name
    /// describes the mailbox or account rather than a bug.
    pub fn from_xrpc(name: &str) -> Option<&'static str> {
        Some(match name {
            "SpaceNotFound" => SPACE_NOT_FOUND,
            "SpaceDeleted" => SPACE_DELETED,
            "RepoDeactivated" => ACCOUNT_DEACTIVATED,
            "RepoTakendown" => ACCOUNT_TAKEN_DOWN,
            "AccountNotAuthorized" | "AppNotAuthorized" | "NotAuthorized" => NOT_AUTHORIZED,
            "RegistrationNotConfirmed" => REGISTRATION_NOT_CONFIRMED,
            _ => return None,
        })
    }

    /// A sentence for the user.
    pub fn sentence(kind: &str) -> &'static str {
        match kind {
            SPACE_NOT_FOUND => "Your PDS has no comail mailbox for this account.",
            SPACE_DELETED => "The comail mailbox on your PDS was deleted.",
            ACCOUNT_DEACTIVATED => "Your account is deactivated on its PDS.",
            ACCOUNT_TAKEN_DOWN => "Your account was taken down by its PDS.",
            NOT_AUTHORIZED => "The mailbox's settings don't allow this app to read it.",
            REGISTRATION_NOT_CONFIRMED => {
                "Your PDS hasn't confirmed this app's access to the mailbox yet."
            }
            _ => "The mailbox can't be reached.",
        }
    }
}

/// Whether an HTTP status is worth another try: 5xx, 408 and 429. Anything
/// that is not a 4xx is too (a 3xx from a broken proxy, say).
fn retryable_status(status: u16) -> bool {
    status >= 500 || status == 408 || status == 429 || !(400..=499).contains(&status)
}

/// A 4xx: a client error, which a decision by a server (the PDS, the space
/// host) produced.
fn client_error(status: u16) -> bool {
    (400..=499).contains(&status)
}

/// Whether `status` is a 4xx the server decided, named by an XRPC error. A
/// 408 or 429 is a 4xx too, but it asks for another try rather than deciding.
fn named_refusal(status: u16, xrpc_error: Option<&str>) -> bool {
    client_error(status)
        && !retryable_status(status)
        && xrpc_error.is_some_and(|name| !name.is_empty())
}

/// The PDS's answer when the session's grant lacks a scope the request needs
/// (`403 ScopeMissingError`). The grant is the user's consent, and a new
/// sign-in asks for today's scope, so it needs the user, not a report: an
/// update that needs more permissions, say.
fn scope_missing(status: u16, xrpc_error: Option<&str>) -> bool {
    status == 403 && xrpc_error == Some("ScopeMissingError")
}

/// An `applyWrites` or `uploadBlob` answer. A missing scope needs a new
/// sign-in. Another 4xx the PDS names with an XRPC error is a refusal it
/// decided: a bug in the batch, or in the PDS, and retrying sends the same
/// thing again. A 4xx with no XRPC error came from something in between
/// (pds.rip's Caddy answers empty 400s), so the PDS never decided and the
/// write is retried like a network failure. A refused or expired access
/// token never gets here: the sign-in client refreshes once and retries, and
/// a refused refresh is `SignInAgain`.
pub fn write_refusal(status: u16, xrpc_error: Option<&str>) -> Verdict {
    if scope_missing(status, xrpc_error) {
        Verdict::SignInAgain
    } else if named_refusal(status, xrpc_error) {
        Verdict::Bug(kind::WRITE_REFUSED)
    } else {
        Verdict::Retry
    }
}

/// A batch `comail` refuses to build: the intent asks for something the
/// records cannot express, so no retry will build it.
pub fn write_build() -> Verdict {
    Verdict::Bug(kind::WRITE_UNBUILDABLE)
}

/// The message a write names is gone, so the intent is moot: a conflict with
/// the confirmed state, settled silently (the view simply shows it).
pub fn write_conflict() -> Verdict {
    Verdict::Conflict
}

/// A repo snapshot that does not verify after a full recovery.
pub fn snapshot_verified(verified: bool) -> Verdict {
    if verified {
        Verdict::Retry
    } else {
        Verdict::Bug(kind::SNAPSHOT_UNVERIFIED)
    }
}

/// A delegation token request to the PDS: the status and the XRPC error
/// name it answered with, if any. A missing scope needs a new sign-in, as
/// for a write.
pub fn delegation_refusal(status: u16, xrpc_error: Option<&str>) -> Verdict {
    if scope_missing(status, xrpc_error) {
        Verdict::SignInAgain
    } else if named_refusal(status, xrpc_error) {
        Verdict::Bug(kind::DELEGATION_REFUSED)
    } else {
        Verdict::Retry
    }
}

/// The delegation token answer's shape: whether it was JSON, and whether it
/// carried a token.
pub fn delegation_answer(parsed: bool, has_token: bool) -> Verdict {
    if parsed && has_token {
        Verdict::Retry
    } else {
        Verdict::Bug(kind::DELEGATION_REFUSED)
    }
}

/// An `authorizeSpaceSync` failure. 401/403 is the credential being refused
/// (renewed once, then retried); a 4xx with an XRPC error is the space host
/// refusing a delegation token that should work.
pub fn authorize_refusal(status: Option<u16>, xrpc_error: Option<&str>) -> Verdict {
    // A named state of the mailbox or account (beta's authorizeSpaceSync
    // errors) is not ours to fix, whatever the status.
    if let Some(kind) = xrpc_error.and_then(unavailable::from_xrpc) {
        return Verdict::Unavailable(kind);
    }
    match status {
        Some(401 | 403) => Verdict::Retry,
        Some(status) if named_refusal(status, xrpc_error) => Verdict::Bug(kind::AUTHORIZE_REFUSED),
        _ => Verdict::Retry,
    }
}

/// A space read (`getRepo`, `listRepoOps`) failing: 401/403 is the credential
/// being refused (renewed once, then retried); a 5xx, 408, 429 or no status
/// at all is retried; another 4xx is a protocol failure that falls back to a
/// fresh snapshot. Never a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceRead {
    /// Renew the credential and try once more.
    CredentialRefused,
    /// Try again later; the store is unchanged.
    Retry,
    /// Abandon incremental sync and recover from a fresh snapshot.
    Recover,
}

pub fn space_read(status: Option<u16>) -> SpaceRead {
    match status {
        Some(401 | 403) => SpaceRead::CredentialRefused,
        None => SpaceRead::Retry,
        Some(status) if retryable_status(status) => SpaceRead::Retry,
        Some(_) => SpaceRead::Recover,
    }
}

/// An error from the sign-in client making a request.
pub fn sign_in_error(error: &SignInError) -> Verdict {
    match error {
        // A stored session the client can't use (an unreadable DPoP key):
        // a new sign-in replaces it.
        SignInError::SignInAgain | SignInError::Corrupt(_) | SignInError::BadKey => {
            Verdict::SignInAgain
        }
        SignInError::WrongServer | SignInError::Config(_) => Verdict::Bug(kind::CONFIG),
        _ => Verdict::Retry,
    }
}

/// A failure from the local store. SQLite busy and locked clear themselves:
/// the other writer's transaction ends. Anything else is ours to fix.
pub fn store_error(error: &StoreError) -> Verdict {
    if error.is_busy() {
        Verdict::Retry
    } else {
        Verdict::Bug(kind::STORE)
    }
}

/// A body that could not be stored. A body that fails validation is the
/// sender's or server's bug and stays queued on its backoff; a busy store is
/// retried; another store failure is the store's bug.
pub fn body_error(error: &StoreError) -> Verdict {
    match error {
        StoreError::Invalid(_) => Verdict::Bug(kind::BODY_REFUSED),
        other => store_error(other),
    }
}

/// The reducer refused records: whether the `problems` count grew.
pub fn records_refused(grew: bool) -> Option<&'static str> {
    grew.then_some(kind::RECORDS_REFUSED)
}

/// A fault's detail: one line, short, never a record value or a body.
pub fn detail(text: impl Into<String>) -> String {
    text.into()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table in `docs/local-store.md`, row by row.
    #[test]
    fn the_classification_table() {
        // A write: a named 4xx is a bug, an empty one is a proxy's, and a 5xx,
        // 408 or 429 is the server's trouble.
        assert_eq!(
            write_refusal(400, Some("InvalidRequest")),
            Verdict::Bug(kind::WRITE_REFUSED)
        );
        assert_eq!(
            write_refusal(403, Some("Forbidden")),
            Verdict::Bug(kind::WRITE_REFUSED)
        );
        assert_eq!(write_refusal(400, Some("")), Verdict::Retry);
        assert_eq!(write_refusal(400, None), Verdict::Retry);
        assert_eq!(write_refusal(404, None), Verdict::Retry);
        assert_eq!(
            write_refusal(500, Some("InternalServerError")),
            Verdict::Retry
        );
        assert_eq!(write_refusal(503, None), Verdict::Retry);
        assert_eq!(write_refusal(408, None), Verdict::Retry);
        assert_eq!(
            write_refusal(429, Some("RateLimitExceeded")),
            Verdict::Retry
        );
        // A grant without a scope the write needs: sign in again for it.
        assert_eq!(
            write_refusal(403, Some("ScopeMissingError")),
            Verdict::SignInAgain
        );
        // Too big for the PDS: the same bytes will never fit.
        assert_eq!(
            write_refusal(413, Some("PayloadTooLarge")),
            Verdict::Bug(kind::WRITE_REFUSED)
        );

        // A batch comail won't build.
        assert_eq!(write_build(), Verdict::Bug(kind::WRITE_UNBUILDABLE));

        // The message is gone: a conflict, settled silently.
        assert_eq!(write_conflict(), Verdict::Conflict);

        // A snapshot that doesn't verify.
        assert_eq!(
            snapshot_verified(false),
            Verdict::Bug(kind::SNAPSHOT_UNVERIFIED)
        );
        assert_eq!(snapshot_verified(true), Verdict::Retry);

        // The delegation token.
        assert_eq!(
            delegation_refusal(400, Some("InvalidRequest")),
            Verdict::Bug(kind::DELEGATION_REFUSED)
        );
        assert_eq!(delegation_refusal(400, None), Verdict::Retry);
        assert_eq!(
            delegation_refusal(403, Some("ScopeMissingError")),
            Verdict::SignInAgain
        );
        assert_eq!(delegation_refusal(502, None), Verdict::Retry);
        assert_eq!(
            delegation_answer(false, false),
            Verdict::Bug(kind::DELEGATION_REFUSED)
        );
        assert_eq!(
            delegation_answer(true, false),
            Verdict::Bug(kind::DELEGATION_REFUSED)
        );
        assert_eq!(delegation_answer(true, true), Verdict::Retry);

        // authorizeSpaceSync: auth is renewed and retried; another named
        // refusal is a bug.
        assert_eq!(
            authorize_refusal(Some(401), Some("Unauthorized")),
            Verdict::Retry
        );
        assert_eq!(authorize_refusal(Some(403), None), Verdict::Retry);
        assert_eq!(
            authorize_refusal(Some(400), Some("InvalidRequest")),
            Verdict::Bug(kind::AUTHORIZE_REFUSED)
        );
        assert_eq!(authorize_refusal(Some(400), None), Verdict::Retry);
        assert_eq!(authorize_refusal(None, None), Verdict::Retry);
        // A named state of the mailbox or account is unavailable, not a bug:
        // what pds.rip answered after its spaces migration (2026-12-16).
        assert_eq!(
            authorize_refusal(Some(400), Some("SpaceNotFound")),
            Verdict::Unavailable(unavailable::SPACE_NOT_FOUND)
        );
        assert_eq!(
            authorize_refusal(Some(400), Some("SpaceDeleted")),
            Verdict::Unavailable(unavailable::SPACE_DELETED)
        );
        assert_eq!(
            authorize_refusal(Some(403), Some("AppNotAuthorized")),
            Verdict::Unavailable(unavailable::NOT_AUTHORIZED)
        );
        assert_eq!(
            authorize_refusal(Some(400), Some("RepoDeactivated")),
            Verdict::Unavailable(unavailable::ACCOUNT_DEACTIVATED)
        );
        assert_eq!(
            authorize_refusal(Some(400), Some("RegistrationNotConfirmed")),
            Verdict::Unavailable(unavailable::REGISTRATION_NOT_CONFIRMED)
        );

        // A space read: the credential is renewed, the rest retried, and
        // another 4xx falls back to a fresh snapshot; never a report.
        assert_eq!(space_read(Some(401)), SpaceRead::CredentialRefused);
        assert_eq!(space_read(Some(403)), SpaceRead::CredentialRefused);
        for status in [None, Some(408), Some(429), Some(500), Some(503)] {
            assert_eq!(space_read(status), SpaceRead::Retry, "{status:?}");
        }
        assert_eq!(space_read(Some(400)), SpaceRead::Recover);

        // The sign-in client.
        assert_eq!(
            sign_in_error(&SignInError::SignInAgain),
            Verdict::SignInAgain
        );
        assert_eq!(
            sign_in_error(&SignInError::Corrupt("a stored DPoP key is unreadable")),
            Verdict::SignInAgain
        );
        assert_eq!(sign_in_error(&SignInError::BadKey), Verdict::SignInAgain);
        assert_eq!(
            sign_in_error(&SignInError::WrongServer),
            Verdict::Bug(kind::CONFIG)
        );
        assert_eq!(
            sign_in_error(&SignInError::Config("bad")),
            Verdict::Bug(kind::CONFIG)
        );
        for retry in [
            SignInError::Network("offline".into()),
            SignInError::OAuth {
                status: 503,
                error: "temporarily_unavailable".into(),
            },
            SignInError::NotSignedIn,
        ] {
            assert_eq!(sign_in_error(&retry), Verdict::Retry, "{retry:?}");
        }

        // The store: busy and locked retry, anything else is a bug.
        let busy = StoreError::Sql(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ffi::ErrorCode::DatabaseBusy,
                extended_code: 5,
            },
            None,
        ));
        assert_eq!(store_error(&busy), Verdict::Retry);
        assert_eq!(
            store_error(&StoreError::Recovery("broken".into())),
            Verdict::Bug(kind::STORE)
        );

        // A body that fails validation.
        assert_eq!(
            body_error(&StoreError::Invalid(comail::Invalid::new("bad size"))),
            Verdict::Bug(kind::BODY_REFUSED)
        );
        assert_eq!(body_error(&busy), Verdict::Retry);

        // Records the reducer refused.
        assert_eq!(records_refused(true), Some(kind::RECORDS_REFUSED));
        assert_eq!(records_refused(false), None);
    }

    #[test]
    fn details_stay_one_short_line() {
        let long = "a\tb\nc".to_owned() + &"x".repeat(400);
        let detail = detail(long);
        assert!(!detail.contains('\n') && !detail.contains('\t'));
        assert_eq!(detail.chars().count(), 300);
    }
}
