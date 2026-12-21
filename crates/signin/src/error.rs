//! The client's errors.
//!
//! Every one is safe to print: a token, code, verifier or key is never part of
//! an error. [`Error::OAuth`] carries only the server's error name, never its
//! description or the response body.

use std::fmt;

/// The crate's `Result`.
pub type Result<T> = std::result::Result<T, Error>;

/// What a sign-in or a request can fail with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// No account is signed in: `restore` found nothing, or `sign_in` hasn't run.
    NotSignedIn,
    /// The session is over: the refresh token was revoked, reused or lapsed,
    /// or the stored session is gone. The app must sign in again, not retry.
    SignInAgain,
    /// The authorization server answered with an OAuth error. `error` is its
    /// name (`invalid_grant`, `invalid_client`, ...); nothing else is kept.
    OAuth {
        /// The HTTP status.
        status: u16,
        /// The server's OAuth error name.
        error: String,
    },
    /// The install service refused a request.
    Install {
        /// The HTTP status.
        status: u16,
        /// Which request: `registration`, `removal` or `report`.
        what: &'static str,
    },
    /// The handle or DID could not be resolved to an account and its PDS.
    Resolve(&'static str),
    /// An answer did not have the shape the flow needs.
    Protocol(&'static str),
    /// The loopback callback's `state` was not the one this sign-in sent.
    StateMismatch,
    /// The loopback request was malformed or not on `/callback`.
    Callback(&'static str),
    /// The browser did not come back before the client's timeout.
    Timeout,
    /// The browser opener failed.
    Browser,
    /// The user or the authorization server refused the sign-in, with its
    /// `error_description`, or its error code when there is none.
    Refused(String),
    /// A request could not be made.
    Network(String),
    /// Storing or loading the secrets failed.
    Storage(String),
    /// What is stored is malformed.
    Corrupt(&'static str),
    /// A stored key is not a private P-256 key.
    BadKey,
    /// The URL is not on the session's PDS; the client will not send the
    /// access token anywhere else.
    WrongServer,
    /// The client was configured with something unusable.
    Config(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotSignedIn => write!(f, "not signed in"),
            Error::SignInAgain => write!(f, "the session ended; sign in again"),
            Error::OAuth { status, error } => {
                write!(f, "the authorization server answered {status}: {error}")
            }
            Error::Install { status, what } => {
                write!(f, "the install service refused the {what}: HTTP {status}")
            }
            Error::Resolve(what) => write!(f, "{what}"),
            Error::Protocol(what) => write!(f, "unexpected answer: {what}"),
            Error::StateMismatch => write!(f, "the sign-in callback's state did not match"),
            Error::Callback(what) => write!(f, "the sign-in callback was bad: {what}"),
            Error::Timeout => write!(f, "the browser did not return before the timeout"),
            Error::Browser => write!(f, "the browser could not be opened"),
            Error::Refused(code) => write!(f, "the sign-in was refused: {code}"),
            Error::Network(what) => write!(f, "request failed: {what}"),
            Error::Storage(what) => write!(f, "the stored secrets could not be used: {what}"),
            Error::Corrupt(what) => write!(f, "the stored secrets are corrupt: {what}"),
            Error::BadKey => write!(f, "a stored key is not a private P-256 key"),
            Error::WrongServer => write!(f, "the URL is not on the account's PDS"),
            Error::Config(what) => write!(f, "bad client configuration: {what}"),
        }
    }
}

impl std::error::Error for Error {}
