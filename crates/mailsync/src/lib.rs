//! The app's sync worker: one signed-in account from nothing to a local
//! mailbox, kept current.
//!
//! This is `docs/local-store.md` "Syncing" and "Downloading bodies" without
//! gpui. A [`Worker`] owns one account's write connections and:
//!
//! - opens the store at `<data dir>/narwhal/accounts/<did>/` (the accounts
//!   directory is injectable for tests);
//! - with no cursor runs full-state recovery, with one runs incremental sync,
//!   and falls back to recovery on any data or protocol failure;
//! - keeps the store and retries on a transport failure;
//! - after each sync queues and downloads bodies, six at a time in queue
//!   order, while a requested body (the message being opened) goes first;
//! - reports [`Event`]s to its caller and never puts a token, key, record
//!   value or body in one.
//!
//! The app drives it from a background thread. Reads use `mailcache` through
//! another connection; this crate only writes.
//!
//! ```no_run
//! # async fn run(sign_in: std::sync::Arc<signin::SignIn>) -> anyhow::Result<()> {
//! let http = reqwest::Client::new();
//! let host = mailsync::space_host("did:plc:example", &http).await?;
//! let settings = mailsync::Settings::new(
//!     "did:plc:example",
//!     host.url,
//!     host.kem,
//!     "/home/me/.local/share/narwhal/accounts",
//! );
//! let notices = sign_in.notices()?;
//! let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
//! let worker = mailsync::Worker::open(sign_in, settings, events)?;
//! tokio::spawn(worker.run(notices));
//! while let Some(event) = received.recv().await {
//!     println!("{event:?}");
//! }
//! # Ok(())
//! # }
//! ```

mod events;
pub mod fault;
mod outgoing;
pub mod report;
mod resolve;
mod worker;

pub use events::Event;
pub use fault::{Fault, Verdict};
pub use report::{Details, FaultNote, PendingNote, Report, ReportType, Sender};
pub use resolve::{SpaceHost, document_url, resolve_document, service_endpoint, space_host};
pub use worker::{BodyRequests, Changes, Failure, Outcome, Probe, Settings, Worker, probe_mailbox};
