//! The signed-in comail account, if this launch has one.
//!
//! `MAIL_SERVER_URL` names the sign-in server. When it is unset, or it has no
//! stored `default` session, there is no account and the app runs on synthetic
//! mail exactly as before (`docs/local-store.md`, "Launch").
//!
//! The app opens the account's [`mailcache::Cache`] on its own read
//! connection and projects the warm store into the [`MailStore`] before the
//! window opens. A background thread runs [`mailsync::Worker`] with its own
//! write connections and its own runtime, reporting [`AccountEvent`]s over a
//! channel; the app turns those into re-projections and notices.
//!
//! Nothing here logs a token, key, record value or body: only counts, CIDs
//! and short reasons.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fixtures::MailStore;
use mailcache::Cache;
use mailsync::{BodyRequests, Event as SyncEvent};
use signin::{FileStorage, KeyringStorage, SignIn, SignedIn, Storage};
use tokio::sync::mpsc;

use crate::projection::Projection;

const DEFAULT_ACCOUNT: &str = "default";

/// What the worker thread tells the app.
#[non_exhaustive]
pub enum AccountEvent {
    /// The worker is open and will fetch a requested body.
    Ready(BodyRequests),
    /// One event from the sync worker.
    Sync(SyncEvent),
    /// The worker could not start. A short, safe reason.
    Failed(String),
}

/// A signed-in account before its worker starts.
pub struct Account {
    sign_in: Arc<SignIn>,
    signed: SignedIn,
    accounts_dir: PathBuf,
    cache: Cache,
    projection: Projection,
}

impl Account {
    /// Open the account described by the environment, or `None` when this
    /// launch has no signed-in account. This does no network I/O.
    pub fn open() -> Option<Account> {
        let server = std::env::var("MAIL_SERVER_URL").ok()?;
        if server.trim().is_empty() {
            return None;
        }
        // The app already links rustls; install its provider before any HTTP
        // client (the sign-in client builds one below).
        let _ = rustls::crypto::ring::default_provider().install_default();

        let accounts_dir = accounts_dir()?;
        let storage: Arc<dyn Storage> = match std::env::var("MAIL_SIGNIN_STORE") {
            Ok(value) if value.eq_ignore_ascii_case("file") => {
                Arc::new(FileStorage::new(&accounts_dir))
            }
            Ok(value) if value.is_empty() || value.eq_ignore_ascii_case("keyring") => {
                Arc::new(KeyringStorage::new())
            }
            Ok(_) => {
                eprintln!("comail: MAIL_SIGNIN_STORE must be `keyring` or `file`");
                return None;
            }
            Err(_) => Arc::new(KeyringStorage::new()),
        };
        let sign_in = match SignIn::new(server, storage) {
            Ok(sign_in) => Arc::new(sign_in),
            Err(error) => {
                eprintln!("comail: could not use the sign-in server: {error}");
                return None;
            }
        };
        let signed = match sign_in.restore(DEFAULT_ACCOUNT) {
            Ok(Some(signed)) => signed,
            Ok(None) => return None,
            Err(error) => {
                eprintln!("comail: could not restore the session: {error}");
                return None;
            }
        };
        let cache = match Cache::open(accounts_dir.join(&signed.did), &signed.did) {
            Ok(cache) => cache,
            Err(error) => {
                eprintln!("comail: the local store could not be opened: {error}");
                return None;
            }
        };
        Some(Account {
            sign_in,
            signed,
            accounts_dir,
            cache,
            projection: Projection::new(),
        })
    }

    /// Project the warm store into `store` before any network I/O.
    pub fn project(&mut self, store: &mut MailStore) -> mailcache::Result<()> {
        self.projection.project(&self.cache, store)
    }

    /// Start the worker thread and hand the app its read side.
    pub fn start(self) -> Session {
        let Account {
            sign_in,
            signed,
            accounts_dir,
            cache,
            projection,
        } = self;
        let (events, receiver) = mpsc::unbounded_channel();
        let thread_events = events.clone();
        let did = signed.did.clone();
        let spawned = std::thread::Builder::new()
            .name("mailsync".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(_) => {
                        let _ = thread_events.send(AccountEvent::Failed(
                            "the sync worker could not start".into(),
                        ));
                        return;
                    }
                };
                runtime.block_on(worker(sign_in, did, accounts_dir, thread_events));
            });
        if spawned.is_err() {
            let _ = events.send(AccountEvent::Failed(
                "the sync worker thread could not start".into(),
            ));
        }
        Session {
            cache,
            projection,
            events: Some(receiver),
        }
    }
}

/// The app's read side of a running account.
pub struct Session {
    cache: Cache,
    projection: Projection,
    events: Option<mpsc::UnboundedReceiver<AccountEvent>>,
}

impl Session {
    /// Re-project after a sync.
    pub fn project(&mut self, store: &mut MailStore) -> mailcache::Result<()> {
        self.projection.project(&self.cache, store)
    }

    /// Update the messages a body arrival filled in.
    pub fn refresh_body(&mut self, store: &mut MailStore, cid: &str) -> Vec<fixtures::MessageId> {
        self.projection.refresh_body(&self.cache, store, cid)
    }

    /// The body CID of a projected message.
    pub fn body_cid(&self, id: fixtures::MessageId) -> Option<&str> {
        self.projection.body_cid(id)
    }

    pub fn take_events(&mut self) -> Option<mpsc::UnboundedReceiver<AccountEvent>> {
        self.events.take()
    }
}

async fn worker(
    sign_in: Arc<SignIn>,
    did: String,
    accounts_dir: PathBuf,
    events: mpsc::UnboundedSender<AccountEvent>,
) {
    let http = match reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("atmosphere-mail/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(http) => http,
        Err(_) => {
            let _ = events.send(AccountEvent::Failed(
                "the sync worker could not make an HTTP client".into(),
            ));
            return;
        }
    };
    let host = match mailsync::space_host(&did, &http).await {
        Ok(host) => host,
        Err(error) => {
            let _ = events.send(AccountEvent::Failed(format!(
                "could not find the mailbox host: {error}"
            )));
            return;
        }
    };
    let settings = mailsync::Settings::new(&did, host.url, host.kem, accounts_dir);
    let (worker_events, mut received) = mpsc::unbounded_channel();
    let worker = match mailsync::Worker::open(Arc::clone(&sign_in), settings, worker_events) {
        Ok(worker) => worker,
        Err(failure) => {
            let _ = events.send(AccountEvent::Failed(failure.message()));
            return;
        }
    };
    let _ = events.send(AccountEvent::Ready(worker.body_requests()));
    let notices = match sign_in.notices() {
        Ok(notices) => notices,
        Err(error) => {
            let _ = events.send(AccountEvent::Failed(format!(
                "could not watch for mail updates: {error}"
            )));
            return;
        }
    };
    tokio::spawn(async move {
        while let Some(event) = received.recv().await {
            if events.send(AccountEvent::Sync(event)).is_err() {
                break;
            }
        }
    });
    worker.run(notices).await;
}

fn accounts_dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("narwhal").join("accounts"))
}
