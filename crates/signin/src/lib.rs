//! The install's OAuth client: each install signs in to the user's PDS as its
//! own confidential client (`docs/signing-in.md`).
//!
//! On the first sign-in the install makes a P-256 key and registers it with
//! the install service, which serves the install's client metadata at
//! `https://<label>.<domain>/oauth-client-metadata.json`. A sign-in resolves
//! the handle to its PDS, pushes an authorization request there (PKCE, DPoP,
//! a client assertion signed by the install key), opens the install's
//! `/oauth/start` in the browser, receives the code on a loopback port by way
//! of the service's `/oauth/callback`, and redeems it. The client then keeps
//! the session: access tokens are refreshed before they expire, rotated
//! refresh tokens are saved before they are used, and [`SignIn::request`]
//! makes DPoP-bound requests to the PDS.
//!
//! The install key and every session are one [`Vault`]: [`Storage`] is the
//! interface, [`KeyringStorage`] the OS keyring (opened only when needed: a
//! marker file says whether there is anything in it), [`FileStorage`] a
//! private file, [`MemoryStorage`] for tests.
//!
//! Tokens, codes, verifiers and keys never appear in logs, `Debug` output or
//! [`Error`] messages.

mod client;
mod clock;
mod error;
mod install;
mod notices;
mod storage;

pub use atproto_identity::key::KeyData;
pub use client::{Authorize, Progress, REFRESH_SKEW_SECS, Response, SignIn, SignedIn, scope};
pub use clock::{Clock, ManualClock, SystemClock};
pub use error::{Error, Result};
pub use install::{machine_name, os};
pub use notices::{Notice, NoticeOptions, NoticeSender, Notices, Watcher};
pub use storage::{
    AccountSummary, FileStorage, InstallRecord, KEYRING_SERVICE, KeyringStorage, MemoryStorage,
    Session, Storage, Summary, Vault,
};
