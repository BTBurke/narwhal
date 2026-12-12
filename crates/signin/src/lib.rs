//! The app's OAuth client of our sign-in server (`docs/signing-in.md`,
//! "App → our server").
//!
//! The app is a public native client with a loopback redirect. A sign-in runs
//! a pushed authorization request with PKCE, opens the browser at
//! `/oauth/authorize`, waits for the browser to come back to the loopback
//! listener, and redeems the one-time code with a DPoP proof from the key it
//! pushed with. The client then keeps the session: access tokens are refreshed
//! before they expire, rotated refresh tokens are saved before they are used,
//! and [`SignIn::request`] makes DPoP-bound requests to the server.
//!
//! [`SignIn::notices`] keeps a websocket open to the server's `/notices` for
//! live updates, reconnecting and refreshing its proof as needed.
//!
//! The DPoP key, tokens, DID and server URL live in one [`Record`] per
//! account: [`Storage`] is the interface, [`KeyringStorage`] the OS keyring,
//! and [`MemoryStorage`] the in-memory implementation for tests.
//!
//! Nothing here logs. Tokens, codes, verifiers and the DPoP key never appear
//! in `Debug` output or in [`Error`] messages.

mod client;
mod clock;
mod error;
mod notices;
mod storage;

pub use atproto_identity::key::KeyData;
pub use client::{Authorize, CLIENT_ID, REFRESH_SKEW_SECS, Response, SignIn, SignedIn};
pub use clock::{Clock, ManualClock, SystemClock};
pub use error::{Error, Result};
pub use notices::{Notice, NoticeOptions, Notices};
pub use storage::{FileStorage, KEYRING_SERVICE, KeyringStorage, MemoryStorage, Record, Storage};
