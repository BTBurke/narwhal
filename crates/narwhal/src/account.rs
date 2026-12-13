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
use mailsync::{BodyRequests, Changes, Event as SyncEvent};
use signin::{FileStorage, KeyringStorage, SignIn, SignedIn, Storage};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, error, info, warn};

use crate::projection::Projection;

const DEFAULT_ACCOUNT: &str = "default";

/// What the worker thread tells the app.
#[derive(Debug)]
#[non_exhaustive]
pub enum AccountEvent {
    /// The worker is open: it fetches a requested body, and pushes queued
    /// changes when poked.
    Ready(BodyRequests, Changes),
    /// One event from the sync worker.
    Sync(SyncEvent),
    /// The worker could not start. A short, safe reason.
    Failed(String),
}

/// The sign-in server this launch uses, from `MAIL_SERVER_URL`. With one, the
/// app shows comail mail (or an empty mailbox until someone signs in);
/// without one it runs on synthetic mail.
pub struct Config {
    sign_in: Arc<SignIn>,
    accounts_dir: PathBuf,
}

impl Config {
    /// The configuration from the environment, or `None` for synthetic mail.
    pub fn from_env() -> Option<Config> {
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
                warn!("MAIL_SIGNIN_STORE must be `keyring` or `file`");
                return None;
            }
            Err(_) => Arc::new(KeyringStorage::new()),
        };
        match SignIn::new(server, storage) {
            Ok(sign_in) => Some(Config {
                sign_in: Arc::new(sign_in),
                accounts_dir,
            }),
            Err(error) => {
                error!(error = %error, "could not use the sign-in server");
                None
            }
        }
    }

    /// The stored sign-in, if there is one. No network I/O.
    pub fn restore(&self) -> Option<Account> {
        let signed = match self.sign_in.restore(DEFAULT_ACCOUNT) {
            Ok(Some(signed)) => signed,
            Ok(None) => {
                info!("not signed in");
                return None;
            }
            Err(error) => {
                error!(error = %error, "could not restore the session");
                return None;
            }
        };
        debug!(did = %signed.did, "account restored");
        match self.account(signed) {
            Ok(account) => Some(account),
            Err(error) => {
                error!(error = %error, "the account could not be opened");
                None
            }
        }
    }

    /// Sign `handle` in on a background thread. The authorization URL arrives
    /// on `urls` (the app opens it in the browser); the result is sent on
    /// `done`, as a short safe reason on failure. Dropping the sender of
    /// `cancelled` stops it (its loopback listener closes).
    pub fn sign_in(
        &self,
        handle: String,
        urls: mpsc::UnboundedSender<String>,
        done: oneshot::Sender<Result<SignedIn, String>>,
        cancelled: oneshot::Receiver<()>,
    ) {
        info!(handle = %handle, "sign-in started");
        let sign_in = Arc::clone(&self.sign_in);
        let spawned = std::thread::Builder::new()
            .name("sign-in".into())
            .spawn(move || {
                let result = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(async move {
                        let signing_in =
                            sign_in.sign_in(DEFAULT_ACCOUNT, &handle, move |authorize| {
                                info!("sign-in browser opened");
                                let _ = urls.send(authorize.url.clone());
                                Ok(())
                            });
                        // The sender is dropped (or sent) when the app starts
                        // another sign-in: stop waiting for the browser.
                        tokio::select! {
                            result = signing_in => result.map_err(|error| error.to_string()),
                            _ = cancelled => Err("cancelled".to_owned()),
                        }
                    }),
                    Err(_) => Err("the sign-in could not start".to_owned()),
                };
                match &result {
                    Ok(signed) => info!(did = %signed.did, "signed in"),
                    Err(reason) if reason == "cancelled" => info!("sign-in cancelled"),
                    Err(reason) => warn!(reason = %reason, "sign-in failed"),
                }
                let _ = done.send(result);
            });
        if let Err(_error) = spawned {
            error!("the sign-in thread could not start");
        }
    }

    /// The account a sign-in just made.
    pub fn account(&self, signed: SignedIn) -> Result<Account, String> {
        let cache = Cache::open(self.accounts_dir.join(&signed.did), &signed.did)
            .map_err(|error| format!("the local store could not be opened: {error}"))?;
        Ok(Account {
            sign_in: Arc::clone(&self.sign_in),
            signed,
            accounts_dir: self.accounts_dir.clone(),
            cache,
            projection: Projection::new(),
        })
    }

    /// Sign out: stop `session`'s worker, forget the stored sign-in and
    /// delete the account's local store (`docs/local-store.md`). The slow
    /// part runs on a background thread; `done` gets the outcome.
    pub fn sign_out(&self, session: Session, done: oneshot::Sender<Result<(), String>>) {
        self.retire(session, true, true, done);
    }

    /// A new sign-in replaces `session`: stop its worker. Its local store
    /// stays: stores are per DID, so switching between two accounts (say
    /// personal and work) keeps both on the device and only changes which
    /// one the app reads and writes. Only "Sign out" deletes a store. The
    /// stored sign-in is the new one's: keep it. `done` is sent once the old
    /// worker has stopped, so the new one never syncs alongside it.
    pub fn replace(&self, session: Session, done: oneshot::Sender<Result<(), String>>) {
        self.retire(session, false, false, done);
    }

    fn retire(
        &self,
        session: Session,
        forget_sign_in: bool,
        delete_store: bool,
        done: oneshot::Sender<Result<(), String>>,
    ) {
        info!(delete_store, forget_sign_in, "session retiring");
        let sign_in = Arc::clone(&self.sign_in);
        let Session {
            cache,
            stop,
            thread,
            ..
        } = session;
        let dir = cache.dir().to_owned();
        // The app's own connection goes first, then the worker's.
        drop(cache);
        drop(stop);
        let spawned = std::thread::Builder::new()
            .name("sign-out".into())
            .spawn(move || {
                if let Some(thread) = thread {
                    let _ = thread.join();
                }
                let mut result = Ok(());
                if forget_sign_in {
                    result = sign_in
                        .sign_out(DEFAULT_ACCOUNT)
                        .map_err(|error| format!("could not forget the sign-in: {error}"));
                }
                if delete_store && result.is_ok() {
                    result = match std::fs::remove_dir_all(&dir) {
                        Ok(()) => Ok(()),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        Err(error) => Err(format!("could not delete the local mail: {error}")),
                    };
                }
                match &result {
                    Ok(()) if delete_store => info!("signed out; the local store is deleted"),
                    Ok(()) => info!("session retired"),
                    Err(reason) => error!(reason = %reason, "session could not be retired"),
                }
                let _ = done.send(result);
            });
        if spawned.is_err() {
            error!("the sign-out thread could not start");
        }
    }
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
        let (stop, stopped) = oneshot::channel::<()>();
        let thread_events = events.clone();
        let did = signed.did.clone();
        info!(did = %did, "sync worker thread starting");
        let spawned = std::thread::Builder::new()
            .name("mailsync".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(_) => {
                        error!("the sync worker could not start");
                        let _ = thread_events.send(AccountEvent::Failed(
                            "the sync worker could not start".into(),
                        ));
                        return;
                    }
                };
                // Sign-out drops `stop`: the worker's future is dropped at
                // its next await, which closes its store connections.
                runtime.block_on(async move {
                    tokio::select! {
                        () = worker(sign_in, did, accounts_dir, thread_events) => {}
                        _ = stopped => {}
                    }
                });
                info!("sync worker thread stopped");
            });
        let thread = match spawned {
            Ok(thread) => Some(thread),
            Err(_) => {
                error!("the sync worker thread could not start");
                let _ = events.send(AccountEvent::Failed(
                    "the sync worker thread could not start".into(),
                ));
                None
            }
        };
        Session {
            cache,
            projection,
            events: Some(receiver),
            changes: None,
            stop,
            thread,
        }
    }
}

/// The app's read side of a running account.
pub struct Session {
    cache: Cache,
    projection: Projection,
    events: Option<mpsc::UnboundedReceiver<AccountEvent>>,
    /// Wakes the worker to push queued changes, once it is open.
    changes: Option<Changes>,
    /// Dropping it stops the worker.
    stop: oneshot::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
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

    /// Whether `id` is one of this account's messages.
    pub fn owns(&self, id: fixtures::MessageId) -> bool {
        self.projection.logical_id(id).is_some()
    }

    /// The comail folder behind a projected folder.
    pub fn folder_id(&self, id: fixtures::MailboxId) -> Option<&str> {
        self.projection.folder_id(id)
    }

    /// Queue a change to one message in the local store. The store's view
    /// shows it at once (confirmed state with pending changes on top); the
    /// worker pushes it and confirms it through `listRepoOps`
    /// (`docs/local-store.md`, "Writing"). Call [`Session::push`] after a
    /// batch of these.
    pub fn submit(
        &mut self,
        id: fixtures::MessageId,
        change: &comail::intent::Change,
    ) -> Result<(), String> {
        let logical_id = self
            .projection
            .logical_id(id)
            .ok_or("that message isn't in this account")?
            .to_owned();
        let operation_id = self
            .cache
            .submit(&logical_id, change)
            .map_err(|error| format!("the change could not be queued: {error}"))?;
        info!(
            op = %operation_id,
            logical = %logical_id,
            change = change_kind(change),
            "change queued"
        );
        Ok(())
    }

    /// Wake the worker to push what is queued. Before it is open, it pushes
    /// after its first sync anyway.
    pub fn push(&self) {
        if let Some(changes) = &self.changes {
            changes.poke();
        }
    }

    pub(crate) fn set_changes(&mut self, changes: Changes) {
        self.changes = Some(changes);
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
            error!("the sync worker could not make an HTTP client");
            let _ = events.send(AccountEvent::Failed(
                "the sync worker could not make an HTTP client".into(),
            ));
            return;
        }
    };
    // Resolving the mailbox host needs the network: a failure is retried
    // with backoff (sign-out or quit ends the wait), never shown.
    let mut delay = Duration::from_secs(5);
    let host = loop {
        match mailsync::space_host(&did, &http).await {
            Ok(host) => break host,
            Err(error) => {
                warn!(
                    error = %format!("{error:#}"),
                    retry_in_s = delay.as_secs(),
                    "could not find the mailbox host; will retry"
                );
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(300));
            }
        }
    };
    debug!(did = %did, host = %host.url, "mailbox host resolved");
    let settings = mailsync::Settings::new(&did, host.url, host.kem, accounts_dir);
    let (worker_events, mut received) = mpsc::unbounded_channel();
    let worker = match mailsync::Worker::open(Arc::clone(&sign_in), settings, worker_events) {
        Ok(worker) => worker,
        Err(failure) => {
            error!(error = %failure, "the sync worker could not open");
            let _ = events.send(AccountEvent::Failed(failure.message()));
            return;
        }
    };
    let _ = events.send(AccountEvent::Ready(
        worker.body_requests(),
        worker.changes(),
    ));
    let notices = match sign_in.notices() {
        Ok(notices) => notices,
        Err(error) => {
            error!(error = %error, "could not watch for mail updates");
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

fn change_kind(change: &comail::intent::Change) -> &'static str {
    if change.tombstone {
        "delete"
    } else if change.mailbox_ids.is_some() {
        "move"
    } else if change.version.is_some() {
        "version"
    } else if change.delete_pending.is_some() {
        "delete_pending"
    } else if !change.keywords.is_empty() {
        "keywords"
    } else {
        "change"
    }
}
