//! The signed-in comail account, if this launch has one.
//!
//! `MAIL_SERVER_URL` (or the build's default, [`crate::build_info`]) names
//! the sign-in server. When there is none, or it has no stored `default`
//! session, there is no account and the app runs on synthetic mail exactly as
//! before (`docs/local-store.md`, "Launch").
//!
//! The app opens the account's [`mailcache::Cache`] on its own read
//! connection and projects the warm store into the [`MailStore`] before the
//! window opens. A background thread runs [`mailsync::Worker`] with its own
//! write connections and its own runtime, reporting [`AccountEvent`]s over a
//! channel; the app turns those into re-projections and notices.
//!
//! Nothing here logs a token, key, record value or body: only counts, CIDs
//! and short reasons.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fixtures::MailStore;
use mailcache::{AddressSource, Cache, OutgoingMessage, OutgoingState, OwnerAddress, OwnerInputs};
use mailsync::report::PendingNote;
use mailsync::{BodyRequests, Changes, Event as SyncEvent};
use signin::{FileStorage, KeyringStorage, SignIn, SignedIn, Storage};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, error, info, warn};

use crate::problems::ReportData;
use crate::projection::Projection;
use crate::store_dialog::OpenFailure;

const DEFAULT_ACCOUNT: &str = "default";

/// Where the sign-in is kept when `MAIL_SIGNIN_STORE` doesn't say: the OS
/// keyring, which macOS and Windows always have.
#[cfg(not(target_os = "linux"))]
fn default_storage(_: &Path) -> Arc<dyn Storage> {
    Arc::new(KeyringStorage::new())
}

/// Where the sign-in is kept when `MAIL_SIGNIN_STORE` doesn't say: the
/// keyring, or a private file on a desktop without one.
#[cfg(target_os = "linux")]
fn default_storage(accounts_dir: &Path) -> Arc<dyn Storage> {
    let file = FileStorage::new(accounts_dir);
    if keep_in_file(&file, crate::linux_desktop::has_keyring) {
        info!("the sign-in is kept in a file, not a keyring");
        Arc::new(file)
    } else {
        Arc::new(KeyringStorage::new())
    }
}

/// A sign-in already in the file stays there, so a keyring installed later
/// doesn't sign the user out; signing out and in again moves it.
#[cfg(target_os = "linux")]
fn keep_in_file(file: &FileStorage, has_keyring: impl FnOnce() -> bool) -> bool {
    file.holds(DEFAULT_ACCOUNT) || !has_keyring()
}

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
    /// The account's handle, name and avatar, fetched again.
    Identity(crate::identity::Identity),
}

/// The sign-in server this launch uses ([`crate::build_info::server_url`]). With one, the
/// app shows comail mail (or an empty mailbox until someone signs in);
/// without one it runs on synthetic mail.
pub struct Config {
    sign_in: Arc<SignIn>,
    accounts_dir: PathBuf,
}

impl Config {
    /// The configuration from the environment, or `None` for synthetic mail.
    pub fn from_env() -> Option<Config> {
        let server = crate::build_info::server_url()?;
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
            // A home of its own (a dev build, NARWHAL_HOME) never shares the
            // keyring with the installed app.
            Err(_) if places::home().is_some_and(places::Home::secrets_in_files) => {
                Arc::new(FileStorage::new(&accounts_dir))
            }
            Err(_) => default_storage(&accounts_dir),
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

    /// The sign-in server this launch talks to.
    pub fn server_url(&self) -> &str {
        self.sign_in.server()
    }

    /// The stored sign-in, if there is one, without opening its store. No
    /// network I/O.
    pub fn restore_signed(&self) -> Option<SignedIn> {
        match self.sign_in.restore(DEFAULT_ACCOUNT) {
            Ok(Some(signed)) => {
                debug!(did = %signed.did, "sign-in restored");
                Some(signed)
            }
            Ok(None) => {
                info!("not signed in");
                None
            }
            Err(error) => {
                error!(error = %error, "could not restore the session");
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

    /// The comail account the user added for `did`, if they did
    /// (`docs/signing-in.md`, "Adding an account"). For now a file next to
    /// the account's store; it becomes our settings record in the space.
    pub fn added(&self, did: &str) -> Option<AddedAccount> {
        let path = self.accounts_dir.join(did).join(ADDED_FILE);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => {
                warn!(error = %error, "could not read the added account");
                return None;
            }
        };
        match serde_json::from_slice::<AddedAccount>(&bytes) {
            Ok(added) if added.kind == AddedAccount::COMAIL => Some(added),
            Ok(_) => None,
            Err(error) => {
                warn!(error = %error, "the added account is unreadable; asking again");
                None
            }
        }
    }

    /// Record that the user added `did`'s comail mailbox, with the address
    /// they gave, if any.
    pub fn add(&self, did: &str, space: &str, address: Option<String>) -> Result<(), String> {
        let dir = self.accounts_dir.join(did);
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("could not make the account folder: {error}"))?;
        let added = AddedAccount {
            kind: AddedAccount::COMAIL.to_owned(),
            space: space.to_owned(),
            address,
        };
        let json = serde_json::to_vec_pretty(&added).expect("an added account serializes");
        let tmp = dir.join(format!("{ADDED_FILE}.tmp"));
        std::fs::write(&tmp, json)
            .and_then(|()| std::fs::rename(&tmp, dir.join(ADDED_FILE)))
            .map_err(|error| format!("could not save the account: {error}"))?;
        info!(did = %did, "comail account added");
        Ok(())
    }

    /// Look for `did`'s comail mailbox on a background thread
    /// ([`mailsync::probe_mailbox`]). `done` gets what was found, or a short
    /// reason when the look itself failed (offline, the server down).
    pub fn discover(&self, did: String, done: oneshot::Sender<Result<mailsync::Probe, String>>) {
        let sign_in = Arc::clone(&self.sign_in);
        let spawned = std::thread::Builder::new()
            .name("discover".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "the lookup could not start".to_owned())
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            let http = reqwest::Client::builder()
                                .timeout(Duration::from_secs(30))
                                .user_agent(crate::build_info::user_agent())
                                .build()
                                .map_err(|_| "could not make an HTTP client".to_owned())?;
                            mailsync::probe_mailbox(&sign_in, &did, &http)
                                .await
                                .map_err(|failure| failure.message())
                        })
                    });
                if let Err(reason) = &result {
                    warn!(reason = %reason, "the mailbox lookup failed");
                }
                let _ = done.send(result);
            });
        if spawned.is_err() {
            error!("the lookup thread could not start");
        }
    }

    /// Forget the stored sign-in when no session is running (the user
    /// declined to add the mailbox, or none was found), and with
    /// `delete_store` the DID's local store too. `done` gets the outcome.
    pub fn forget(&self, did: &str, delete_store: bool, done: oneshot::Sender<Result<(), String>>) {
        let sign_in = Arc::clone(&self.sign_in);
        let dir = self.accounts_dir.join(did);
        let spawned = std::thread::Builder::new()
            .name("forget".into())
            .spawn(move || {
                let mut result = sign_in
                    .sign_out(DEFAULT_ACCOUNT)
                    .map_err(|error| format!("could not forget the sign-in: {error}"));
                if delete_store && result.is_ok() {
                    result = match std::fs::remove_dir_all(&dir) {
                        Ok(()) => Ok(()),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        Err(error) => Err(format!("could not delete the local mail: {error}")),
                    };
                }
                match &result {
                    Ok(()) => info!(delete_store, "sign-in forgotten"),
                    Err(reason) => error!(reason = %reason, "the sign-in could not be forgotten"),
                }
                let _ = done.send(result);
            });
        if spawned.is_err() {
            error!("the forget thread could not start");
        }
    }

    /// The account a sign-in just made.
    pub fn account(&self, signed: SignedIn) -> Result<Account, OpenFailure> {
        let dir = self.accounts_dir.join(&signed.did);
        let cache = Cache::open(&dir, &signed.did)?;
        match cache.note_app_version(crate::build_info::version()) {
            Ok(Some(before)) => {
                info!(before = %before, "the store was last opened by another version")
            }
            Ok(None) => {}
            Err(error) => warn!(error = %error, "the app version could not be recorded"),
        }
        Ok(Account {
            sign_in: Arc::clone(&self.sign_in),
            signed,
            accounts_dir: self.accounts_dir.clone(),
            cache,
            projection: Projection::new(),
            owner: OwnerState::new(),
            // Last launch's, until the worker fetches it again.
            identity: crate::identity::load(&dir),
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

/// Where the added-account record lives, inside the account's folder.
const ADDED_FILE: &str = "account.json";

/// A mail account the user added: today only comail's mailbox. Stand-in for
/// the settings record we will keep in a space of our own.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AddedAccount {
    /// The protocol: `comail` (later `jmap`, `imap`).
    pub kind: String,
    /// comail's mailbox space.
    pub space: String,
    /// The address the user gave when adding it, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

impl AddedAccount {
    pub const COMAIL: &str = "comail";
}

/// The owner's address and the inputs it was resolved from. Resolution is
/// skipped while the inputs are unchanged, so reprojection stays cheap and the
/// heuristic does not run on every sync.
struct OwnerState {
    inputs: Option<OwnerInputs>,
    resolution: OwnerAddress,
    logged_source: Option<AddressSource>,
}

impl OwnerState {
    fn new() -> Self {
        Self {
            inputs: None,
            resolution: OwnerAddress {
                address: None,
                source: AddressSource::Unknown,
            },
            logged_source: Some(AddressSource::Unknown),
        }
    }

    fn source(&self) -> AddressSource {
        self.resolution.source
    }
}

/// Apply the owner's address to `store`, resolving only when the inputs
/// changed. Owner resolution never blocks projection: a failure logs a warning
/// and keeps the previous result.
fn apply_owner(
    owner: &mut OwnerState,
    cache: &Cache,
    store: &mut MailStore,
    configured: Option<&str>,
    resolve: &mut dyn FnMut(&Cache, &OwnerInputs) -> mailcache::Result<OwnerAddress>,
) {
    match cache.owner_inputs(configured) {
        Ok(inputs) => {
            if owner.inputs.as_ref() != Some(&inputs) {
                match resolve(cache, &inputs) {
                    Ok(resolution) => {
                        owner.resolution = resolution;
                        owner.inputs = Some(inputs);
                        if owner.logged_source != Some(owner.resolution.source) {
                            owner.logged_source = Some(owner.resolution.source);
                            info!(
                                source = owner.resolution.source.as_str(),
                                "account address resolved"
                            );
                        }
                    }
                    Err(_) => {
                        warn!("the account address could not be resolved");
                    }
                }
            }
        }
        Err(_) => warn!("the account address could not be resolved"),
    }
    store.set_me_address(owner.resolution.address.as_deref());
}

/// A signed-in account before its worker starts.
pub struct Account {
    sign_in: Arc<SignIn>,
    signed: SignedIn,
    accounts_dir: PathBuf,
    cache: Cache,
    projection: Projection,
    owner: OwnerState,
    identity: Option<crate::identity::Identity>,
}

impl Account {
    /// Project the warm store into `store` before any network I/O, and set
    /// the owner's address from `configured` or the mailbox's records.
    pub fn project(
        &mut self,
        store: &mut MailStore,
        configured: Option<&str>,
    ) -> mailcache::Result<()> {
        self.project_with(store, configured, &mut |cache, inputs| {
            cache.owner_address_with(inputs)
        })
    }

    fn project_with(
        &mut self,
        store: &mut MailStore,
        configured: Option<&str>,
        resolve: &mut dyn FnMut(&Cache, &OwnerInputs) -> mailcache::Result<OwnerAddress>,
    ) -> mailcache::Result<()> {
        apply_owner(&mut self.owner, &self.cache, store, configured, resolve);
        self.projection.project(&self.cache, store)
    }

    /// Start the worker thread and hand the app its read side. Without
    /// `sync` (this version is too old for it) there is only the read side.
    pub fn start(self, sync: bool) -> Session {
        let Account {
            sign_in,
            signed,
            accounts_dir,
            cache,
            projection,
            owner,
            identity,
        } = self;
        let (events, receiver) = mpsc::unbounded_channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let thread_events = events.clone();
        let did = signed.did.clone();
        let report_sign_in = Arc::clone(&sign_in);
        info!(did = %did, sync, "sync worker thread starting");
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
                    if !sync {
                        return;
                    }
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
            sign_in: report_sign_in,
            cache,
            projection,
            owner,
            identity,
            events: Some(receiver),
            changes: None,
            stop,
            thread,
        }
    }
}

/// The app's read side of a running account.
pub struct Session {
    /// The same client the worker uses: a report goes with this device's
    /// session.
    sign_in: Arc<SignIn>,
    cache: Cache,
    projection: Projection,
    owner: OwnerState,
    /// The handle, name and avatar: cached, then fetched again.
    identity: Option<crate::identity::Identity>,
    events: Option<mpsc::UnboundedReceiver<AccountEvent>>,
    /// Wakes the worker to push queued changes, once it is open.
    changes: Option<Changes>,
    /// Dropping it stops the worker.
    stop: oneshot::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    /// Stop syncing. The local mail still reads, and changes still queue.
    pub fn halt(&mut self) {
        self.changes = None;
        // Dropping the old one stops the worker.
        self.stop = oneshot::channel().0;
    }

    /// The account's handle, name and avatar, once known.
    pub fn identity(&self) -> Option<&crate::identity::Identity> {
        self.identity.as_ref()
    }

    pub fn set_identity(&mut self, identity: crate::identity::Identity) {
        self.identity = Some(identity);
    }

    /// Re-project after a sync, and refresh the owner's address when something
    /// it depends on changed (the sender and heuristic sources can change).
    pub fn project(
        &mut self,
        store: &mut MailStore,
        configured: Option<&str>,
    ) -> mailcache::Result<()> {
        apply_owner(
            &mut self.owner,
            &self.cache,
            store,
            configured,
            &mut |cache, inputs| cache.owner_address_with(inputs),
        );
        self.projection.project(&self.cache, store)
    }

    /// Where the current owner address came from.
    pub fn owner_source(&self) -> AddressSource {
        self.owner.source()
    }

    /// Update the messages a body arrival filled in.
    pub fn refresh_body(&mut self, store: &mut MailStore, cid: &str) -> Vec<fixtures::MessageId> {
        self.projection.refresh_body(&self.cache, store, cid)
    }

    /// Search the account's mail: the cache's results, each paired with the
    /// message it projects to (`None` for one not projected, which the
    /// caller drops).
    pub fn search(
        &self,
        query: &mailcache::Query,
        limit: usize,
    ) -> mailcache::Result<(mailcache::SearchResults, Vec<Option<fixtures::MessageId>>)> {
        let results = self.cache.search(query, limit)?;
        let ids = results
            .ids
            .iter()
            .map(|logical| self.projection.message_id(logical))
            .collect();
        Ok((results, ids))
    }

    /// Senders and recipients whose address or name starts with `prefix`.
    pub fn suggest_addresses(
        &self,
        prefix: &str,
        limit: usize,
    ) -> mailcache::Result<Vec<mailcache::AddressSuggestion>> {
        self.cache.suggest_addresses(prefix, limit)
    }

    /// How many local writes are waiting for confirmation.
    pub fn pending_count(&self) -> u64 {
        self.cache
            .counts()
            .map(|counts| counts.pending)
            .unwrap_or(0)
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

    /// The comail message behind a projected one. Unlike the app's own id, it
    /// means nothing in another account.
    pub fn logical_id(&self, id: fixtures::MessageId) -> Option<&str> {
        self.projection.logical_id(id)
    }

    /// Queue marking a message as replied to, unless it is already or is
    /// gone: every write is two permanent records. Returns whether it was
    /// queued; [`Session::push`] as after [`Session::submit`].
    pub fn mark_answered(&mut self, logical_id: &str) -> Result<bool, String> {
        const ANSWERED: &str = "$answered";
        let failed = |error| format!("the original could not be marked as replied: {error}");
        let wanted = self
            .cache
            .message(logical_id)
            .map_err(failed)?
            .is_some_and(|m| m.live && !m.keywords.iter().any(|k| k == ANSWERED));
        if wanted {
            let change = comail::intent::Change::keyword(ANSWERED, true);
            let operation_id = self.cache.submit(logical_id, &change).map_err(failed)?;
            info!(op = %operation_id, logical = %logical_id, change = "answered", "change queued");
        }
        Ok(wanted)
    }

    /// Queue a finished message for sending (`docs/local-store.md`,
    /// "Sending"). Call [`Session::push`] after it.
    pub fn queue_message(
        &mut self,
        raw: &[u8],
        sender: &str,
        recipients: &[String],
        delay: Duration,
    ) -> Result<(), String> {
        let operation_id = self
            .cache
            .queue_outgoing(raw, sender, recipients, delay)
            .map_err(|error| format!("The message could not be queued: {error}"))?;
        info!(op = %operation_id, bytes = raw.len(), "message queued");
        Ok(())
    }

    /// How many messages haven't left this device.
    pub fn sending(&self) -> usize {
        self.outgoing(OutgoingState::Queued).len()
    }

    /// The messages that could not be sent, oldest first.
    pub fn failed_messages(&self) -> Vec<OutgoingMessage> {
        self.outgoing(OutgoingState::Failed)
    }

    fn outgoing(&self, state: OutgoingState) -> Vec<OutgoingMessage> {
        self.cache.outgoing(state).unwrap_or_else(|error| {
            warn!(error = %error, "the outgoing messages could not be read");
            Vec::new()
        })
    }

    /// An outgoing message as it was to be sent.
    pub fn message_bytes(&self, message: &OutgoingMessage) -> Option<Vec<u8>> {
        self.cache.read_body(&message.blob_cid).ok().flatten()
    }

    pub fn forget_message(&mut self, operation_id: &str) {
        if let Err(error) = self.cache.forget_outgoing(operation_id) {
            warn!(error = %error, "an outgoing message could not be forgotten");
        }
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

    /// The pending writes and counts a report carries (`docs/reports.md`).
    pub fn report_data(&self) -> ReportData {
        ReportData {
            pending: self
                .cache
                .pending()
                .unwrap_or_default()
                .iter()
                .map(PendingNote::from)
                .collect(),
            counts: self.cache.counts().unwrap_or_default(),
        }
    }

    /// Send one report with this device's session, off the UI thread. The
    /// result is the server's report id, or a short safe reason.
    pub fn send_report(&self, json: String) -> oneshot::Receiver<Result<String, String>> {
        let (done, result) = oneshot::channel();
        let sign_in = Arc::clone(&self.sign_in);
        let spawned = std::thread::Builder::new()
            .name("report".into())
            .spawn(move || {
                let outcome = match runtime() {
                    Some(runtime) => runtime.block_on(upload_report(&sign_in, &json)),
                    None => Err("the report could not be sent".to_owned()),
                };
                match &outcome {
                    Ok(id) => info!(report = %id, "report sent"),
                    Err(reason) => warn!(reason = %reason, "report could not be sent"),
                }
                let _ = done.send(outcome);
            });
        if spawned.is_err() {
            error!("the report thread could not start");
        }
        result
    }

    /// Send the reports a failed send left on disk, quietly. The result is how
    /// many went, or the first reason one could not.
    pub fn flush_reports(&self) -> oneshot::Receiver<Result<usize, String>> {
        let (done, result) = oneshot::channel();
        let sign_in = Arc::clone(&self.sign_in);
        let Some(dir) = crate::problems::reports_dir() else {
            let _ = done.send(Ok(0));
            return result;
        };
        let spawned = std::thread::Builder::new()
            .name("reports".into())
            .spawn(move || {
                let outcome = match runtime() {
                    Some(runtime) => runtime.block_on(upload_queued(&sign_in, &dir)),
                    None => Err("the reports could not be sent".to_owned()),
                };
                match &outcome {
                    Ok(sent) if *sent > 0 => info!(sent, "queued reports sent"),
                    _ => {}
                }
                let _ = done.send(outcome);
            });
        if spawned.is_err() {
            error!("the report thread could not start");
        }
        result
    }

    /// A session over `cache` for tests that drive a write path without a
    /// sync worker.
    #[cfg(test)]
    pub(crate) fn for_test(cache: Cache) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let sign_in = Arc::new(
            SignIn::new(
                "https://mail.example.com",
                Arc::new(signin::MemoryStorage::new()),
            )
            .expect("test sign-in"),
        );
        let (stop, _stopped) = oneshot::channel();
        Self {
            sign_in,
            cache,
            projection: Projection::new(),
            owner: OwnerState::new(),
            identity: None,
            events: None,
            changes: None,
            stop,
            thread: None,
        }
    }
}

fn runtime() -> Option<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
}

/// POST one report to our server with this device's session
/// (`docs/signing-in.md`, "Reports"). Returns the server's id.
async fn upload_report(sign_in: &SignIn, json: &str) -> Result<String, String> {
    let body: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "the report is not JSON".to_owned())?;
    let url = format!("{}/reports", sign_in.server());
    let response = sign_in
        .request_json("POST", &url, &body)
        .await
        .map_err(|error| error.to_string())?;
    if !response.is_success() {
        return Err(format!("the server answered HTTP {}", response.status()));
    }
    Ok(response
        .json::<serde_json::Value>()
        .ok()
        .and_then(|body| body["id"].as_str().map(str::to_owned))
        .unwrap_or_default())
}

/// Send every report in `dir`; a sent report's file is deleted, and the first
/// failure stops the round (the rest go at the next successful sync).
async fn upload_queued(sign_in: &SignIn, dir: &std::path::Path) -> Result<usize, String> {
    let mut sent = 0;
    for path in mailsync::report::queued_reports(dir) {
        let json = std::fs::read_to_string(&path)
            .map_err(|_| "a saved report could not be read".to_owned())?;
        upload_report(sign_in, &json).await?;
        let _ = std::fs::remove_file(&path);
        sent += 1;
    }
    Ok(sent)
}

async fn worker(
    sign_in: Arc<SignIn>,
    did: String,
    accounts_dir: PathBuf,
    events: mpsc::UnboundedSender<AccountEvent>,
) {
    let http = match reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(crate::build_info::user_agent())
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
    // The handle and avatar, alongside the sync. A failure keeps the cached
    // one (or the initials); the next start tries again.
    {
        let (did, dir, http, events) = (
            did.clone(),
            accounts_dir.join(&did),
            http.clone(),
            events.clone(),
        );
        tokio::spawn(async move {
            match crate::identity::refresh(&did, &dir, &http).await {
                Ok(identity) => {
                    debug!(identity = ?identity, "identity refreshed");
                    let _ = events.send(AccountEvent::Identity(identity));
                }
                Err(error) => {
                    warn!(error = %format!("{error:#}"), "could not refresh the identity")
                }
            }
        });
    }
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
            // A store bug is a fault like any other: the dialog offers a
            // report even though no worker is running.
            if let mailsync::Failure::Bug(fault) = &failure {
                error!(
                    kind = fault.kind,
                    detail = %fault.detail,
                    op = fault.op.as_deref().unwrap_or("-"),
                    "fault"
                );
                let _ = events.send(AccountEvent::Sync(SyncEvent::Fault(fault.clone())));
            }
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
    let relay = tokio::spawn(async move {
        while let Some(event) = received.recv().await {
            if events.send(AccountEvent::Sync(event)).is_err() {
                break;
            }
        }
    });
    worker.run(notices).await;
    // The worker stopped by itself (a lapsed session, a mailbox gone): its
    // last events say why. `run` consumed it, closing its sender; let the
    // relay pass them on before this runtime ends and takes the relay with it.
    let _ = relay.await;
}

fn accounts_dir() -> Option<PathBuf> {
    Some(places::home()?.accounts())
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

#[cfg(test)]
mod tests {
    use super::*;

    use atproto_space::commit::Commit;
    use atproto_space::set_hash::{LtHash, SetHash as _, record_element_bytes};
    use comail::records::{SubmissionIntent, collection};
    use comail::{BlobRef, Entry, Record};
    use fixtures::MailboxRole;
    use signin::{MemoryStorage, SignIn, SignedIn};
    use tempfile::tempdir;

    const DID: &str = "did:plc:accountownertest123456789abcd";
    const CREATED_AT: &str = "2026-12-01T09:00:00Z";

    fn record_cid(record: &Record) -> String {
        atproto_dasl::atproto_json::compute_cid(&record.to_value())
            .expect("record encodes")
            .to_string()
    }

    fn snapshot(entries: &[Entry]) -> comail::Snapshot {
        let mut set_hash = LtHash::empty();
        let mut with_cids = Vec::new();
        for entry in entries {
            let cid = record_cid(&entry.record);
            set_hash.add(&record_element_bytes(
                entry.record.collection(),
                &entry.rkey,
                &cid,
            ));
            with_cids.push((entry.clone(), cid));
        }
        comail::Snapshot {
            commit: Commit {
                ver: 1,
                repo: DID.to_owned(),
                space: comail::mailbox_space(DID),
                rev: "3accountowner000".to_owned(),
                data: set_hash.digest(),
            },
            set_hash,
            entries: with_cids,
        }
    }

    fn entries_of(batch: &comail::Batch) -> Vec<Entry> {
        batch
            .writes
            .iter()
            .map(|(rkey, record)| Entry {
                rkey: rkey.clone(),
                record: record.clone(),
            })
            .collect()
    }

    fn merge(entries: &mut Vec<Entry>, batch: &comail::Batch) {
        for (rkey, record) in &batch.writes {
            if let Some(entry) = entries.iter_mut().find(|entry| {
                entry.rkey == *rkey && entry.record.collection() == record.collection()
            }) {
                entry.record = record.clone();
            } else {
                entries.push(Entry {
                    rkey: rkey.clone(),
                    record: record.clone(),
                });
            }
        }
    }

    fn raw_message(seq: usize, to: &str) -> Vec<u8> {
        format!(
            "From: Friend <friend@example.com>\r\n\
             To: {to}\r\n\
             Subject: Test {seq}\r\n\
             Date: Tue, 08 Dec 2026 14:00:00 +0000\r\n\
             Message-ID: <{seq}@example.com>\r\n\
             \r\n\
             Body {seq}.\r\n"
        )
        .into_bytes()
    }

    fn add_inbound(entries: &mut Vec<Entry>, raw: &[u8], seq: usize) -> (String, String, Vec<u8>) {
        let at = format!("2026-12-{:02}T10:00:00Z", seq + 1);
        let blob = BlobRef::for_message(raw);
        let batch = comail::intent::store_inbound(DID, raw, blob.clone(), &at).unwrap();
        merge(entries, &batch);
        (String::new(), blob.link.cid, raw.to_vec())
    }

    fn intent_entry(rkey: &str, sender: &str, not_before: Option<&str>) -> Entry {
        Entry {
            rkey: rkey.to_owned(),
            record: Record::SubmissionIntent(SubmissionIntent {
                kind: collection::SUBMISSION_INTENT.into(),
                operation_id: format!("op-{rkey}"),
                request_digest: "digest".into(),
                logical_message_id: "logical".into(),
                fingerprint: "fingerprint".into(),
                sender: sender.to_owned(),
                recipients: vec!["recipient@example.com".into()],
                not_before: not_before.map(str::to_owned),
                dsn_notify: None,
            }),
        }
    }

    fn open_cache(entries: &[Entry], bodies: &[(String, Vec<u8>)]) -> (tempfile::TempDir, Cache) {
        let dir = tempdir().unwrap();
        let mut cache = Cache::open(dir.path(), DID).unwrap();
        cache.replace_all(&snapshot(entries)).unwrap();
        for (cid, raw) in bodies {
            cache.store_body(cid, raw).unwrap();
        }
        (dir, cache)
    }

    fn account(cache: Cache) -> Account {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let sign_in = Arc::new(
            SignIn::new("https://mail.example.com", Arc::new(MemoryStorage::new())).unwrap(),
        );
        let dir = tempdir().unwrap();
        Account {
            sign_in,
            signed: SignedIn {
                did: DID.to_owned(),
                server: "https://mail.example.com".into(),
            },
            accounts_dir: dir.path().to_owned(),
            cache,
            projection: Projection::new(),
            owner: OwnerState::new(),
            identity: None,
        }
    }

    fn received_fixture() -> (tempfile::TempDir, Cache) {
        let mut entries = entries_of(&comail::intent::standard_folders(DID, CREATED_AT).unwrap());
        let raw = raw_message(0, "Me <me@comail.at>");
        let (_, cid, raw) = add_inbound(&mut entries, &raw, 0);
        open_cache(&entries, &[(cid, raw)])
    }

    #[test]
    fn a_message_is_marked_as_replied_once() {
        let (_dir, cache) = received_fixture();
        let mut session = Session::for_test(cache);
        let mut store = fixtures::empty();
        session.project(&mut store, None).unwrap();
        let id = store.messages()[0].id;
        assert!(!store.message(id).flags.answered);
        let logical = session.logical_id(id).unwrap().to_owned();

        assert_eq!(session.mark_answered(&logical), Ok(true));
        session.project(&mut store, None).unwrap();
        assert!(store.message(id).flags.answered);
        assert_eq!(session.mark_answered(&logical), Ok(false));
        assert_eq!(session.pending_count(), 1);
        // Another account's, or one that is gone.
        assert_eq!(session.mark_answered("message-unknown"), Ok(false));

        session
            .submit(id, &comail::intent::Change::delete())
            .unwrap();
        assert_eq!(session.mark_answered(&logical), Ok(false));
    }

    #[test]
    fn second_project_with_unchanged_inputs_skips_owner_resolution() {
        let (_dir, cache) = received_fixture();
        let mut account = account(cache);
        let mut store = fixtures::empty();
        let mut calls = 0;

        account
            .project_with(&mut store, None, &mut |cache, inputs| {
                calls += 1;
                cache.owner_address_with(inputs)
            })
            .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(account.owner.source(), AddressSource::Heuristic);
        assert_eq!(store.me().email, "me@comail.at");

        account
            .project_with(&mut store, None, &mut |cache, inputs| {
                calls += 1;
                cache.owner_address_with(inputs)
            })
            .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(account.owner.source(), AddressSource::Heuristic);
        assert_eq!(store.me().email, "me@comail.at");
    }

    #[test]
    fn malformed_intent_does_not_block_projection_and_valid_sender_wins() {
        let mut entries = entries_of(&comail::intent::standard_folders(DID, CREATED_AT).unwrap());
        entries.push(intent_entry(
            "submission-good",
            "sender@comail.at",
            Some("2026-12-01T00:00:00Z"),
        ));
        let raw = raw_message(0, "Me <me@comail.at>");
        let (_, cid, raw) = add_inbound(&mut entries, &raw, 0);
        let (_dir, cache) = open_cache(&entries, &[(cid, raw)]);
        let db = rusqlite::Connection::open(cache.dir().join("state.sqlite")).unwrap();
        db.execute(
            "INSERT INTO records (collection, rkey, cid, subject, value)
             VALUES (?1, ?2, ?3, NULL, ?4)",
            rusqlite::params![
                collection::SUBMISSION_INTENT,
                "submission-bad",
                "bad-cid",
                "{ not json"
            ],
        )
        .unwrap();
        drop(db);

        let mut account = account(cache);
        let mut store = fixtures::empty();
        account.project(&mut store, None).unwrap();
        assert_eq!(account.owner.source(), AddressSource::Sender);
        assert_eq!(store.me().email, "sender@comail.at");
        let inbox = store.mailbox_by_role(MailboxRole::Inbox).id;
        assert_eq!(store.messages_in(inbox).len(), 1);
    }

    #[test]
    fn owner_resolution_failure_keeps_the_previous_result_and_projects() {
        let (_dir, cache) = received_fixture();
        let mut account = account(cache);
        let mut store = fixtures::empty();
        account.project(&mut store, None).unwrap();
        assert_eq!(account.owner.source(), AddressSource::Heuristic);
        assert_eq!(store.me().email, "me@comail.at");

        // A changed configured value triggers resolution; this failure must not
        // hide the mailbox or lose the previous owner.
        account
            .project_with(&mut store, Some("alias@other.example"), &mut |_, _| {
                Err(mailcache::Error::Recovery("boom".into()))
            })
            .unwrap();
        assert_eq!(account.owner.source(), AddressSource::Heuristic);
        assert_eq!(store.me().email, "me@comail.at");
        let inbox = store.mailbox_by_role(MailboxRole::Inbox).id;
        assert_eq!(store.messages_in(inbox).len(), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn without_a_keyring_the_sign_in_goes_in_a_file_and_stays_there() {
        let dir = tempfile::tempdir().unwrap();
        let file = FileStorage::new(dir.path());
        assert!(!keep_in_file(&file, || true));
        assert!(keep_in_file(&file, || false));

        let session = file.account_dir(DEFAULT_ACCOUNT);
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(session.join("session.json"), "{}").unwrap();
        assert!(keep_in_file(&file, || true));

        file.delete(DEFAULT_ACCOUNT).unwrap();
        assert!(!keep_in_file(&file, || true));
    }
}
