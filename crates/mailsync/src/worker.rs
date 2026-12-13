//! The per-account sync worker (`docs/local-store.md`, "Syncing" and
//! "Downloading bodies").
//!
//! It ties a signed-in session, a space credential and the local store
//! together: full-state recovery when there is no cursor, incremental
//! `listRepoOps` after that, full recovery again when incremental can't
//! proceed, and transport failures that keep the store and retry. Body
//! downloads follow every sync, six at a time in queue order, with a body the
//! caller asks for first.
//!
//! No gpui and no UI types here. The app runs one `Worker` per account on a
//! background task and reads the store through its own `mailcache` connections
//! while this one writes.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use atproto_identity::key::KeyData;
use comail::intent::Change;
use comail::reduce::MessageState;
use mailcache::{Cache, Counts, Op as CacheOp, Pending};
use signin::{Error as SignInError, Notice, Notices, SignIn};
use spaces::{Authorize, Client, Credential};
use tokio::sync::mpsc;
use tokio::time::{Instant as TokioInstant, MissedTickBehavior, interval};
use tracing::{Instrument, debug, error, info, info_span, warn};
use url::Url;

use crate::Event;

/// How long between safety-net polls when nothing else triggers a sync.
const DEFAULT_POLL: Duration = Duration::from_secs(60);
/// How many body downloads run at once.
const DEFAULT_PARALLEL: usize = 6;
const INITIAL_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(5 * 60);

/// Where one account's worker reads and writes.
#[derive(Clone)]
pub struct Settings {
    /// The account's DID; the workspace's repo is its mailbox.
    pub did: String,
    /// The mailbox space (`comail::mailbox_space(did)` by default).
    pub space: String,
    /// The space host: the DID document's `#atproto_pds` endpoint.
    pub host: Url,
    /// The repo author's `#atproto_kem` key, from the DID document.
    pub kem: KeyData,
    /// The directory holding every account's directory. The cache lives in
    /// `<accounts_dir>/<did>/`.
    pub accounts_dir: PathBuf,
    /// The safety-net poll interval.
    pub poll_interval: Duration,
    /// How many bodies to fetch at once.
    pub max_parallel: usize,
}

impl Settings {
    /// Settings for `did`'s mailbox on `host`, with the default poll and
    /// download width.
    pub fn new(
        did: impl Into<String>,
        host: Url,
        kem: KeyData,
        accounts_dir: impl Into<PathBuf>,
    ) -> Settings {
        let did = did.into();
        let space = comail::mailbox_space(&did);
        Settings {
            did,
            space,
            host,
            kem,
            accounts_dir: accounts_dir.into(),
            poll_interval: DEFAULT_POLL,
            max_parallel: DEFAULT_PARALLEL,
        }
    }

    /// The account's cache directory.
    pub fn account_dir(&self) -> PathBuf {
        self.accounts_dir.join(&self.did)
    }
}

/// The worker holds the only write connections to `<accounts_dir>/<did>/`.
pub struct Worker {
    sign_in: Arc<SignIn>,
    did: String,
    space: String,
    host: Url,
    kem: KeyData,
    client: Client,
    cache: Cache,
    credential: Option<Arc<Credential>>,
    events: mpsc::UnboundedSender<Event>,
    requests: mpsc::UnboundedSender<String>,
    requests_rx: mpsc::UnboundedReceiver<String>,
    changes: mpsc::UnboundedSender<()>,
    changes_rx: mpsc::UnboundedReceiver<()>,
    poll_interval: Duration,
    max_parallel: usize,
}

/// A send-only handle for asking a running worker to push pending intents now
/// (the app calls this after [`Cache::submit`](mailcache::Cache::submit)).
#[derive(Clone, Debug)]
pub struct Changes(mpsc::UnboundedSender<()>);

impl Changes {
    /// Ask the worker to push what is queued.
    pub fn poke(&self) {
        let _ = self.0.send(());
    }
}

/// A send-only handle for asking a running worker to fetch one body now (the
/// message the user opened), ahead of the queue.
#[derive(Clone, Debug)]
pub struct BodyRequests(mpsc::UnboundedSender<String>);

impl BodyRequests {
    /// Ask for `cid`'s body next.
    pub fn request(&self, cid: impl Into<String>) {
        let _ = self.0.send(cid.into());
    }
}

/// What a completed sync did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The revision the store is at.
    pub rev: String,
    /// What the store holds.
    pub counts: Counts,
    /// Whether this run was full-state recovery.
    pub full: bool,
}

/// Why a sync did not commit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Failure {
    /// The session ended; the caller must sign in again. No retry helps.
    SignInAgain,
    /// A transport or host failure. The store is unchanged; try again at the
    /// next trigger.
    Transport(String),
    /// The local store failed.
    Store(String),
}

impl Failure {
    /// A short, printable reason. Carries no token, key, record value or body.
    pub fn message(&self) -> String {
        match self {
            Failure::SignInAgain => "sign in again".to_owned(),
            Failure::Transport(what) => format!("could not sync: {what}"),
            Failure::Store(what) => format!("the local store failed: {what}"),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Failure {}

/// Logs that the worker's task ended, however it ended.
struct WorkerRunning(String);

impl Drop for WorkerRunning {
    fn drop(&mut self) {
        info!(did = %self.0, "worker thread stopped");
    }
}

fn log_failure(failure: &Failure, started: Instant) {
    let ms = started.elapsed().as_millis() as u64;
    match failure {
        Failure::SignInAgain => error!(ms, "sync failed: sign in again"),
        Failure::Store(reason) => error!(error = %reason, ms, "sync failed: local store"),
        Failure::Transport(reason) => warn!(error = %reason, ms, "sync failed: transport"),
    }
}

/// The kind of a queued change, for a log line.
fn change_kind(change: &Change) -> &'static str {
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

/// How many attempts a write the PDS refuses by name (a 4xx with an XRPC
/// error) gets before the change is dropped: a refusal can be momentary, so
/// it is tried again, but one the PDS repeats is final.
const NAMED_REFUSAL_ATTEMPTS: i64 = 3;

impl Worker {
    /// Open the account's cache and prepare to sync it. `sign_in` must already
    /// hold the restored (or freshly signed-in) account.
    pub fn open(
        sign_in: Arc<SignIn>,
        settings: Settings,
        events: mpsc::UnboundedSender<Event>,
    ) -> Result<Worker, Failure> {
        let cache = Cache::open(settings.account_dir(), &settings.did).map_err(store)?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .user_agent(concat!("atmosphere-mail/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| Failure::Store("could not build the HTTP client".into()))?;
        let (requests, requests_rx) = mpsc::unbounded_channel();
        let (changes, changes_rx) = mpsc::unbounded_channel();
        debug!(
            did = %settings.did,
            space = %settings.space,
            host = %settings.host,
            account_dir = %settings.account_dir().display(),
            "worker opened"
        );
        Ok(Worker {
            sign_in,
            did: settings.did,
            space: settings.space,
            host: settings.host,
            kem: settings.kem,
            client: Client::new(http),
            cache,
            credential: None,
            events,
            requests,
            requests_rx,
            changes,
            changes_rx,
            poll_interval: settings.poll_interval,
            max_parallel: settings.max_parallel.max(1),
        })
    }

    /// A handle other tasks can use to request one body ahead of the queue.
    pub fn body_requests(&self) -> BodyRequests {
        BodyRequests(self.requests.clone())
    }

    /// A handle other tasks can use to wake the worker after submitting an
    /// intent.
    pub fn changes(&self) -> Changes {
        Changes(self.changes.clone())
    }

    /// Ask for one body now. Equivalent to [`BodyRequests::request`].
    pub fn request_body(&self, cid: impl Into<String>) {
        self.body_requests().request(cid);
    }

    /// The account's store, for reads.
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// What the store holds now.
    pub fn counts(&self) -> Result<Counts, Failure> {
        self.cache.counts().map_err(store)
    }

    /// Run one sync and then download the bodies it queued, and push any
    /// intents waiting.
    pub async fn sync(&mut self) -> Result<Outcome, Failure> {
        self.sync_with_trigger("manual").await
    }

    async fn sync_with_trigger(&mut self, trigger: &'static str) -> Result<Outcome, Failure> {
        let span = info_span!("sync", trigger = trigger);
        self.sync_inner().instrument(span).await
    }

    async fn sync_inner(&mut self) -> Result<Outcome, Failure> {
        let started = Instant::now();
        let result = async {
            let mut outcome = self.sync_records().await?;
            self.download_bodies().await?;
            match self.push_pending().await {
                Ok(()) => {}
                // The view is fine and the intent stays queued; the next
                // trigger retries it.
                Err(Failure::SignInAgain) => return Err(Failure::SignInAgain),
                Err(failure) => self.report(&failure),
            }
            outcome.counts = self.counts()?;
            Ok(outcome)
        }
        .await;
        match &result {
            Ok(outcome) => info!(
                mode = if outcome.full { "full" } else { "incremental" },
                rev = %outcome.rev,
                records = outcome.counts.records,
                folders = outcome.counts.folders,
                messages = outcome.counts.messages,
                live = outcome.counts.live_messages,
                pending = outcome.counts.pending,
                ms = started.elapsed().as_millis() as u64,
                "sync done"
            ),
            Err(failure) => log_failure(failure, started),
        }
        if let Err(failure) = &result {
            self.report(failure);
        }
        result
    }

    /// Run one sync only: recover or catch up, but leave bodies for
    /// [`Worker::download_bodies`].
    pub async fn sync_records(&mut self) -> Result<Outcome, Failure> {
        let started = Instant::now();
        let cursor = self.cache.cursor().map_err(store)?;
        let result = if let Some(cursor) = cursor {
            info!(mode = "incremental", from = %cursor.rev, "sync start");
            self.sync_incremental().await
        } else {
            info!(mode = "full", from = "", "sync start");
            self.sync_full().await
        };
        match &result {
            Ok(outcome) => info!(
                mode = if outcome.full { "full" } else { "incremental" },
                rev = %outcome.rev,
                records = outcome.counts.records,
                messages = outcome.counts.messages,
                live = outcome.counts.live_messages,
                pending = outcome.counts.pending,
                ms = started.elapsed().as_millis() as u64,
                "sync records done"
            ),
            Err(failure) => log_failure(failure, started),
        }
        result
    }

    /// Download the bodies after a sync: queue them, then fetch up to
    /// `max_parallel` at once, in queue order, with requested bodies first.
    pub async fn download_bodies(&mut self) -> Result<u64, Failure> {
        let queued = self.cache.enqueue_bodies().map_err(store)?;
        if queued > 0 {
            info!(queued, "bodies queued");
        }
        let mut stored = 0u64;
        let mut requested: VecDeque<String> = VecDeque::new();
        loop {
            while let Ok(cid) = self.requests_rx.try_recv() {
                requested.push_back(cid);
            }
            if let Some(cid) = requested.pop_front() {
                if self.cache.read_body(&cid).map_err(store)?.is_some() {
                    continue;
                }
                let credential = self.credential().await?;
                debug!(cid = %cid, "requested body fetched first");
                let started = Instant::now();
                match self
                    .client
                    .get_blob(&credential, &self.host, &self.did, &cid)
                    .await
                {
                    Ok(bytes) => {
                        debug!(
                            cid = %cid,
                            bytes = bytes.len(),
                            ms = started.elapsed().as_millis() as u64,
                            "body fetched"
                        );
                        if self.store_body(&cid, &bytes) {
                            stored += 1;
                        }
                    }
                    Err(error) => self.body_failed(&cid, &error),
                }
                continue;
            }

            let batch = self.cache.next_batch(self.max_parallel).map_err(store)?;
            if batch.is_empty() {
                break;
            }
            let credential = self.credential().await?;
            let cids: Vec<String> = batch.into_iter().map(|queued| queued.cid).collect();
            let results = {
                let client = &self.client;
                let host = &self.host;
                let did = &self.did;
                let fetches = cids.iter().map(|cid| {
                    let credential = Arc::clone(&credential);
                    async move {
                        let started = Instant::now();
                        let result = client.get_blob(&credential, host, did, cid).await;
                        if let Ok(bytes) = &result {
                            debug!(
                                cid = %cid,
                                bytes = bytes.len(),
                                ms = started.elapsed().as_millis() as u64,
                                "body fetched"
                            );
                        }
                        result
                    }
                });
                futures_util::future::join_all(fetches).await
            };
            for (cid, result) in cids.into_iter().zip(results) {
                match result {
                    Ok(bytes) => {
                        if self.store_body(&cid, &bytes) {
                            stored += 1;
                        }
                    }
                    Err(error) => self.body_failed(&cid, &error),
                }
            }
            self.progress();
            if let Ok(counts) = self.cache.counts() {
                info!(
                    stored = counts.blobs,
                    queued = counts.queued,
                    "bodies progress"
                );
            }
        }
        if stored > 0 {
            info!(stored, "bodies downloaded");
        }
        Ok(stored)
    }

    /// Queue a change optimistically: the derived view shows it at once and
    /// it stays queued until the PDS confirms it (`docs/local-store.md`,
    /// "Writing"). Returns the intent's operation id.
    pub fn submit(&mut self, logical_id: &str, change: &Change) -> Result<String, Failure> {
        let operation_id = self.cache.submit(logical_id, change).map_err(store)?;
        info!(
            op = %operation_id,
            logical = logical_id,
            change = change_kind(change),
            "change queued"
        );
        let _ = self.events.send(Event::Changed);
        Ok(operation_id)
    }

    /// Push queued intents one at a time, oldest first, until none is left or
    /// a transport failure stops the round. Every attempt starts by catching
    /// up, so a write whose response was lost is found by its claim and not
    /// written twice.
    pub async fn push_pending(&mut self) -> Result<(), Failure> {
        loop {
            let pending = self.cache.pending().map_err(store)?;
            let Some(intent) = pending.into_iter().next() else {
                debug!("no pending writes");
                return Ok(());
            };
            if !self.push_one(&intent).await? {
                // Sent but not confirmed by the catch-up: leave it queued and
                // stop, rather than writing it again in this round.
                return Ok(());
            }
        }
    }

    /// One intent through the write path. Returns whether the round may move
    /// on (the intent was confirmed or dropped); `false` means it was sent but
    /// not yet confirmed, and the round stops.
    async fn push_one(&mut self, intent: &Pending) -> Result<bool, Failure> {
        let span = info_span!(
            "push",
            op = %intent.operation_id,
            logical = %intent.logical_id,
            change = change_kind(&intent.change),
            attempt = intent.attempts + 1
        );
        self.push_one_inner(intent).instrument(span).await
    }

    async fn push_one_inner(&mut self, intent: &Pending) -> Result<bool, Failure> {
        info!(
            state = if intent.sent { "sent" } else { "queued" },
            "push intent picked"
        );
        // 1. A push never builds on an unverified view.
        self.sync_records().await?;
        debug!("push caught up");

        // 2. The claim is already in the records: confirmed (this is what
        //    makes a retry after a lost response safe).
        if self
            .cache
            .has_operation(&intent.logical_id, &intent.operation_id)
            .map_err(store)?
        {
            info!("claim already present; confirmed");
            return self.confirm_intent(intent).map(|()| true);
        }

        // 3. Build only on confirmed state, with no pending intent applied.
        let Some(state) = self
            .cache
            .confirmed_state(&intent.logical_id)
            .map_err(store)?
        else {
            return self
                .reject_intent(intent, "the message no longer exists")
                .map(|()| true);
        };
        if state.tombstone {
            // Moot: a tombstone can't be undone.
            return self.drop_intent(intent).map(|()| true);
        }
        if satisfied(&state, &intent.change) {
            // Already what the intent asks for: no write (every write is two
            // permanent records).
            info!("intent already satisfied; confirmed");
            return self.confirm_intent(intent).map(|()| true);
        }

        let snapshot = self
            .cache
            .cursor()
            .map_err(store)?
            .map(|cursor| cursor.rev)
            .unwrap_or_default();
        let created_at = comail::intent::timestamp(jiff::Timestamp::now());
        let batch = match comail::intent::change(
            &self.did,
            &state,
            &intent.operation_id,
            &intent.change,
            &created_at,
            &snapshot,
        ) {
            Ok(batch) => batch,
            Err(error) => {
                return self
                    .reject_intent(intent, &format!("the change was refused: {error}"))
                    .map(|()| true);
            }
        };

        self.cache.mark_sent(&intent.operation_id).map_err(store)?;
        let url = format!(
            "{}/xrpc/com.atproto.space.applyWrites",
            self.sign_in.server()
        );
        let body = batch.apply_writes_input(&self.did);
        debug!(
            records = batch.writes.len(),
            bytes = body.to_string().len(),
            "write batch built"
        );
        let response = match self.sign_in.request_json("POST", &url, &body).await {
            Ok(response) => response,
            Err(SignInError::SignInAgain) => return Err(Failure::SignInAgain),
            Err(error) => {
                let _ = self.cache.note_error(&intent.operation_id, "network");
                warn!(error = %error, "write could not be sent; will retry");
                return Err(Failure::Transport(error.to_string()));
            }
        };
        let status = response.status();
        if !response.is_success() {
            if (500..=599).contains(&status) || status == 408 || status == 429 {
                let _ = self
                    .cache
                    .note_error(&intent.operation_id, &format!("HTTP {status}"));
                warn!(status, "write refused; will retry");
                return Err(Failure::Transport(format!(
                    "the write answered HTTP {status}"
                )));
            }
            // A refusal from the PDS names an XRPC error. A 4xx without one
            // came from something in between (a proxy that couldn't pass the
            // request on): the PDS never decided, so the write is retried
            // like a network failure, for as long as it takes. A named
            // refusal is retried too, up to NAMED_REFUSAL_ATTEMPTS.
            let body = response.json::<serde_json::Value>().ok();
            let name = body
                .as_ref()
                .and_then(|body| body["error"].as_str())
                .unwrap_or_default();
            if name.is_empty() || intent.attempts + 1 < NAMED_REFUSAL_ATTEMPTS {
                let _ = self
                    .cache
                    .note_error(&intent.operation_id, &format!("HTTP {status} {name}"));
                warn!(
                    status,
                    xrpc_error = if name.is_empty() { "-" } else { name },
                    "write refused; will retry"
                );
                return Err(Failure::Transport(format!(
                    "the write answered HTTP {status} {name}"
                )));
            }
            // The XRPC error name and message say why; they carry no record
            // value (short_text trims them).
            let message = body
                .as_ref()
                .and_then(|body| body["message"].as_str())
                .unwrap_or_default();
            let why = format!(": {name} {message}");
            return self
                .reject_intent(
                    intent,
                    &format!("the PDS refused it (HTTP {status}){}", why.trim_end()),
                )
                .map(|()| true);
        }
        info!(status, "write sent");

        // 4. Catch up from the rev the write was built on. The claim should
        //    arrive; then check the intent still holds.
        self.sync_records().await?;
        debug!("push catch-up after the write");
        if !self
            .cache
            .has_operation(&intent.logical_id, &intent.operation_id)
            .map_err(store)?
        {
            let _ = self
                .cache
                .note_error(&intent.operation_id, "the write is not confirmed yet");
            warn!("write not confirmed yet; the round stops");
            return Ok(false);
        }
        info!("write confirmed after catch-up");
        let holds = self
            .cache
            .confirmed_state(&intent.logical_id)
            .map_err(store)?
            .is_some_and(|state| state.tombstone || satisfied(&state, &intent.change));
        if holds {
            self.confirm_intent(intent)?;
        } else {
            self.correct_intent(intent)?;
        }
        Ok(true)
    }

    /// The claim came back: drop the intent, which re-derives the view, and
    /// say so.
    fn confirm_intent(&mut self, intent: &Pending) -> Result<(), Failure> {
        self.cache
            .drop_pending(&intent.operation_id)
            .map_err(store)?;
        info!("write confirmed");
        let _ = self.events.send(Event::WriteConfirmed {
            operation_id: intent.operation_id.clone(),
        });
        let _ = self.events.send(Event::Changed);
        Ok(())
    }

    /// The write was refused: drop the intent (the view reverts) and say why.
    fn reject_intent(&mut self, intent: &Pending, reason: &str) -> Result<(), Failure> {
        self.cache
            .drop_pending(&intent.operation_id)
            .map_err(store)?;
        error!(reason, "write rejected; the change is dropped");
        let _ = self.events.send(Event::WriteRejected {
            operation_id: intent.operation_id.clone(),
            reason: short_text(reason),
        });
        let _ = self.events.send(Event::Changed);
        Ok(())
    }

    /// The intent is moot (the message is deleted in confirmed state): drop it
    /// without a write.
    fn drop_intent(&mut self, intent: &Pending) -> Result<(), Failure> {
        self.cache
            .drop_pending(&intent.operation_id)
            .map_err(store)?;
        info!("intent moot; dropped");
        let _ = self.events.send(Event::Changed);
        Ok(())
    }

    /// The write was confirmed but another writer's revision at the same
    /// height overwrote its field. Queue one correction for the same change,
    /// and never correct a correction.
    fn correct_intent(&mut self, intent: &Pending) -> Result<(), Failure> {
        // Queue the correction before dropping the original, so the view never
        // falls back to the overwritten confirmed state in between.
        if intent.corrects.is_none() {
            let correction = self
                .cache
                .submit_correction(&intent.logical_id, &intent.change, &intent.operation_id)
                .map_err(store)?;
            info!(
                correction = %correction,
                "write corrected; one correction queued"
            );
            let _ = self.events.send(Event::WriteCorrected {
                operation_id: intent.operation_id.clone(),
            });
        }
        self.cache
            .drop_pending(&intent.operation_id)
            .map_err(store)?;
        let _ = self.events.send(Event::Changed);
        Ok(())
    }

    /// Run until the notices stop: sync at start, on connection and on a
    /// newer revision for this account's space, poll slowly, and serve body
    /// requests and push pokes. A transport failure backs off; a finished
    /// session ends it.
    pub async fn run(mut self, mut notices: Notices) {
        let _running = WorkerRunning(self.did.clone());
        info!(did = %self.did, space = %self.space, host = %self.host, "worker thread started");
        let mut retry_at: Option<TokioInstant> = None;
        let mut backoff = INITIAL_BACKOFF;
        if self
            .scheduled_sync("startup", &mut retry_at, &mut backoff)
            .await
        {
            notices.stop();
            return;
        }

        let mut poll = interval(self.poll_interval.max(Duration::from_millis(1)));
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        poll.tick().await;

        loop {
            enum Trigger {
                Notice(Option<signin::Result<Notice>>),
                Poll,
                Request(String),
                Push,
                Stop,
            }
            let trigger = {
                tokio::select! {
                    notice = notices.next() => Trigger::Notice(notice),
                    _ = poll.tick() => Trigger::Poll,
                    request = self.requests_rx.recv() => match request {
                        Some(cid) => Trigger::Request(cid),
                        None => Trigger::Stop,
                    },
                    change = self.changes_rx.recv() => match change {
                        Some(()) => Trigger::Push,
                        None => Trigger::Stop,
                    },
                }
            };
            match trigger {
                Trigger::Stop => {
                    info!("worker stopping");
                    break;
                }
                Trigger::Notice(None) => {
                    info!("notices ended; worker stopping");
                    break;
                }
                Trigger::Notice(Some(Err(SignInError::SignInAgain))) => {
                    warn!("notices session ended; sign in again");
                    let _ = self.events.send(Event::SignInNeeded);
                    break;
                }
                Trigger::Notice(Some(Err(error))) => {
                    debug!(error = %error, "notice connection error");
                }
                Trigger::Notice(Some(Ok(Notice::Connected))) => {
                    info!("websocket connected; syncing");
                    if self
                        .scheduled_sync("websocket connected", &mut retry_at, &mut backoff)
                        .await
                    {
                        break;
                    }
                }
                Trigger::Notice(Some(Ok(Notice::Space { space, rev }))) => {
                    let newer = self.rev_is_newer(&rev);
                    debug!(space = %space, rev = %rev, newer, "notice received");
                    if space == self.space
                        && newer
                        && self
                            .scheduled_sync("notice", &mut retry_at, &mut backoff)
                            .await
                    {
                        break;
                    }
                }
                Trigger::Poll => {
                    debug!("poll trigger");
                    if self
                        .scheduled_sync("poll", &mut retry_at, &mut backoff)
                        .await
                    {
                        break;
                    }
                }
                Trigger::Request(cid) => {
                    debug!(cid = %cid, "body request");
                    self.serve_request(&cid).await;
                }
                Trigger::Push => {
                    info!("push poke");
                    if let Err(failure) = self.push_pending().await {
                        self.report(&failure);
                        if matches!(failure, Failure::SignInAgain) {
                            break;
                        }
                    }
                }
                // A notice kind this build doesn't know yet: ignore it.
                Trigger::Notice(Some(Ok(_))) => {}
            }
        }
        notices.stop();
    }

    /// The space the worker syncs. Callers match notices against it.
    pub fn space(&self) -> &str {
        &self.space
    }

    async fn scheduled_sync(
        &mut self,
        trigger: &'static str,
        retry_at: &mut Option<TokioInstant>,
        backoff: &mut Duration,
    ) -> bool {
        if let Some(at) = retry_at
            && TokioInstant::now() < *at
        {
            debug!(
                trigger,
                retry_in_s = (*at - TokioInstant::now()).as_secs(),
                "sync skipped: backing off"
            );
            return false;
        }
        match self.sync_with_trigger(trigger).await {
            Ok(_) => {
                *retry_at = None;
                *backoff = INITIAL_BACKOFF;
                false
            }
            // `sync` already reported `SignInNeeded`.
            Err(Failure::SignInAgain) => true,
            Err(failure) => {
                let delay = *backoff;
                *retry_at = Some(TokioInstant::now() + delay);
                *backoff = (*backoff * 2).min(MAX_BACKOFF);
                warn!(
                    trigger,
                    error = %failure,
                    retry_in_s = delay.as_secs(),
                    "sync failed; retry scheduled"
                );
                false
            }
        }
    }

    fn rev_is_newer(&self, rev: &str) -> bool {
        match self.cache.cursor() {
            Ok(Some(cursor)) => rev > cursor.rev.as_str(),
            _ => true,
        }
    }

    async fn serve_request(&mut self, cid: &str) {
        if self.cache.read_body(cid).ok().flatten().is_some() {
            debug!(cid = %cid, "requested body already stored");
            return;
        }
        let credential = match self.credential().await {
            Ok(credential) => credential,
            Err(failure) => {
                self.report(&failure);
                return;
            }
        };
        let started = Instant::now();
        match self
            .client
            .get_blob(&credential, &self.host, &self.did, cid)
            .await
        {
            Ok(bytes) => {
                debug!(
                    cid = %cid,
                    bytes = bytes.len(),
                    ms = started.elapsed().as_millis() as u64,
                    "body fetched"
                );
                self.store_body(cid, &bytes);
            }
            Err(error) => self.body_failed(cid, &error),
        }
    }

    /// One incremental run; on any data/protocol failure it falls back to a
    /// fresh snapshot (the doc's "Falling back").
    async fn sync_incremental(&mut self) -> Result<Outcome, Failure> {
        if self.cache.cursor().map_err(store)?.is_none() {
            return self.sync_full().await;
        }
        let mut retried_auth = false;
        loop {
            let credential = self.credential().await?;
            let result = incremental(
                &self.client,
                &mut self.cache,
                &credential,
                &self.host,
                &self.did,
                &self.space,
                &self.kem,
            )
            .await;
            match result {
                Ok(rev) => return self.outcome(rev, false),
                Err(SyncError::Auth) if !retried_auth => {
                    retried_auth = true;
                    self.credential = None;
                    debug!("space credential refused; renewing it once");
                }
                Err(SyncError::Auth) => {
                    warn!("space credential refused twice");
                    return Err(Failure::Transport(
                        "the space credential was refused".into(),
                    ));
                }
                // Data and protocol failures heal by starting over.
                Err(SyncError::Recover(reason)) => {
                    warn!(error = %reason, "incremental sync needs full recovery");
                    return self.sync_full().await;
                }
                Err(SyncError::Transport(reason)) => return Err(Failure::Transport(reason)),
                Err(SyncError::Local(reason)) => return Err(Failure::Store(reason)),
            }
        }
    }

    async fn sync_full(&mut self) -> Result<Outcome, Failure> {
        let mut retried_auth = false;
        loop {
            let credential = self.credential().await?;
            let archive = match self
                .client
                .get_repo(&credential, &self.host, &self.did, &self.kem)
                .await
            {
                Ok(archive) => archive,
                Err(error) => match space_error(error) {
                    SyncError::Auth if !retried_auth => {
                        retried_auth = true;
                        self.credential = None;
                        debug!("space credential refused; renewing it once");
                        continue;
                    }
                    SyncError::Auth => {
                        warn!("space credential refused twice");
                        return Err(Failure::Transport(
                            "the space credential was refused".into(),
                        ));
                    }
                    SyncError::Transport(reason) | SyncError::Recover(reason) => {
                        return Err(Failure::Transport(reason));
                    }
                    SyncError::Local(reason) => return Err(Failure::Store(reason)),
                },
            };
            let did = self.did.clone();
            let snapshot = tokio::task::spawn_blocking(move || {
                let star = archive.star;
                let mac = archive.verify;
                comail::snapshot::read_verified(&did, &star, &mac)
            })
            .await
            .map_err(|_| Failure::Store("the snapshot task failed".into()))?
            .map_err(|error| {
                let error = format!("{error:#}");
                warn!(error = %error, "repo snapshot did not verify");
                Failure::Transport(format!("the repo snapshot did not verify: {error}"))
            })?;
            debug!(
                rev = %snapshot.commit.rev,
                records = snapshot.entries.len(),
                "snapshot verified"
            );
            self.cache.replace_all(&snapshot).map_err(store)?;
            let rev = snapshot.commit.rev;
            return self.outcome(rev, true);
        }
    }

    /// The current space credential, renewed before it expires. It lives in
    /// memory only.
    async fn credential(&mut self) -> Result<Arc<Credential>, Failure> {
        if let Some(credential) = &self.credential
            && !credential.renew_due(jiff::Timestamp::now())
        {
            return Ok(Arc::clone(credential));
        }
        if let Some(credential) = &self.credential {
            debug!(
                expires_at = %credential.expires_at(),
                "space credential renewal due"
            );
        }
        self.authorize().await
    }

    async fn authorize(&mut self) -> Result<Arc<Credential>, Failure> {
        let mut url = Url::parse(&format!(
            "{}/xrpc/com.atproto.space.getDelegationToken",
            self.sign_in.server()
        ))
        .map_err(|_| Failure::Store("the sign-in server URL is not a URL".into()))?;
        url.query_pairs_mut().append_pair("space", &self.space);
        let response = self
            .sign_in
            .request("GET", url.as_str())
            .await
            .map_err(sign_in_failure)?;
        if !response.is_success() {
            warn!(
                status = response.status(),
                "delegation token request refused"
            );
            return Err(Failure::Transport(format!(
                "the delegation token request answered HTTP {}",
                response.status()
            )));
        }
        let body: serde_json::Value = response
            .json()
            .map_err(|_| Failure::Transport("the delegation token answer was not JSON".into()))?;
        let token = body["token"]
            .as_str()
            .ok_or_else(|| Failure::Transport("the delegation token answer had no token".into()))?;
        let credential = self
            .client
            .authorize(
                &self.host,
                Authorize {
                    space: &self.space,
                    delegation_token: token,
                    notify: None,
                },
            )
            .await
            .map_err(|error| {
                let error = format!("{error:#}");
                warn!(error = %error, "authorizeSpaceSync failed");
                Failure::Transport(error)
            })?;
        let credential = Arc::new(credential);
        debug!(
            expires_at = %credential.expires_at(),
            "space credential renewed"
        );
        self.credential = Some(Arc::clone(&credential));
        Ok(credential)
    }

    fn outcome(&mut self, rev: String, full: bool) -> Result<Outcome, Failure> {
        let counts = self.cache.counts().map_err(store)?;
        let _ = self.events.send(Event::Synced {
            rev: rev.clone(),
            counts,
            full,
        });
        Ok(Outcome { rev, counts, full })
    }

    /// Store one downloaded body. Returns whether it is now stored; a refused
    /// or unstoreable body goes on the queue's backoff instead.
    fn store_body(&mut self, cid: &str, bytes: &[u8]) -> bool {
        match self.cache.store_body(cid, bytes) {
            Ok(()) => {
                debug!(cid = %cid, bytes = bytes.len(), "body stored");
                let _ = self.events.send(Event::BodyArrived {
                    cid: cid.to_owned(),
                });
                self.progress();
                true
            }
            Err(error) => {
                let reason = body_error_reason(&error);
                warn!(cid = %cid, error = %error, "body refused");
                let _ = self.cache.failed(cid, &reason);
                let _ = self.events.send(Event::Error(format!(
                    "the body for {cid} was refused: {reason}"
                )));
                false
            }
        }
    }

    fn body_failed(&mut self, cid: &str, error: &anyhow::Error) {
        let reason = short_reason(error);
        warn!(cid = %cid, error = %format!("{error:#}"), "body download failed");
        let _ = self.cache.failed(cid, &reason);
        if matches!(status_of(error), Some(401 | 403)) {
            self.credential = None;
        }
        let _ = self.events.send(Event::Error(format!(
            "the body for {cid} could not be downloaded: {reason}"
        )));
    }

    fn progress(&self) {
        if let Ok(counts) = self.cache.counts() {
            let _ = self.events.send(Event::BodiesProgress {
                stored: counts.blobs,
                queued: counts.queued,
            });
        }
    }

    fn report(&self, failure: &Failure) {
        match failure {
            Failure::SignInAgain => {
                error!("sign-in needed");
                let _ = self.events.send(Event::SignInNeeded);
            }
            other => {
                let _ = self.events.send(Event::Error(other.message()));
            }
        }
    }
}

/// An incremental failure, before it is turned into the caller's [`Failure`].
enum SyncError {
    /// The copy cannot be advanced; start from a fresh snapshot.
    Recover(String),
    /// Try again later; the store is unchanged.
    Transport(String),
    /// The space credential was refused; renew it and try once more.
    Auth,
    /// The local store failed.
    Local(String),
}

async fn incremental(
    client: &Client,
    cache: &mut Cache,
    credential: &Credential,
    host: &Url,
    did: &str,
    space: &str,
    kem: &KeyData,
) -> Result<String, SyncError> {
    let started = Instant::now();
    let cursor = cache
        .cursor()
        .map_err(|error| SyncError::Local(applog::chain(&error)))?;
    let Some(cursor) = cursor else {
        return Err(SyncError::Recover("there is no sync cursor".into()));
    };
    let since = cursor.rev;

    // Fetch every page first. `mailcache::Sync` holds a connection by
    // reference, so it must not be alive across an await for the worker's
    // future to stay `Send`; the pages are bounded by the host, and the last
    // one carries the head commit.
    let mut pages = Vec::new();
    let mut next: Option<String> = None;
    let mut total_ops = 0usize;
    loop {
        let page = client
            .list_repo_ops(credential, host, did, Some(&since), next.as_deref(), kem)
            .await
            .map_err(space_error)?;
        total_ops += page.ops.len();
        next = page.cursor.clone();
        debug!(
            since = %since,
            page = pages.len() + 1,
            ops = page.ops.len(),
            cursor = next.as_deref().unwrap_or(""),
            "listRepoOps page"
        );
        pages.push(page);
        if next.is_none() {
            break;
        }
    }

    let mut sync = cache.begin_sync().map_err(|error| {
        let reason = applog::chain(&error);
        if error.needs_full_recovery() {
            SyncError::Recover(reason)
        } else {
            SyncError::Local(reason)
        }
    })?;
    for page in &pages {
        let mut ops = Vec::with_capacity(page.ops.len());
        for op in &page.ops {
            let value = op
                .checked_value()
                .map_err(|error| SyncError::Recover(format!("{error:#}")))?;
            ops.push(CacheOp::new(&op.op, value));
        }
        sync.apply_page(&ops).map_err(|error| {
            let reason = applog::chain(&error);
            if error.needs_full_recovery() {
                SyncError::Recover(reason)
            } else {
                SyncError::Local(reason)
            }
        })?;
    }
    let last = pages
        .last()
        .ok_or_else(|| SyncError::Recover("the listing had no pages".into()))?;
    last.verify_commit(space, did)
        .map_err(|error| SyncError::Recover(format!("{error:#}")))?;
    let rev = last.commit.rev.clone();
    sync.finish(&last.commit).map_err(|error| {
        let reason = applog::chain(&error);
        if error.needs_full_recovery() {
            SyncError::Recover(reason)
        } else {
            SyncError::Local(reason)
        }
    })?;
    info!(
        rev = %rev,
        pages = pages.len(),
        ops = total_ops,
        ms = started.elapsed().as_millis() as u64,
        "incremental applied"
    );
    Ok(rev)
}

fn sign_in_failure(error: SignInError) -> Failure {
    match error {
        SignInError::SignInAgain => Failure::SignInAgain,
        SignInError::WrongServer | SignInError::Config(_) => Failure::Store(error.to_string()),
        other => Failure::Transport(other.to_string()),
    }
}

fn store(error: mailcache::Error) -> Failure {
    Failure::Store(applog::chain(&error))
}

fn space_error(error: anyhow::Error) -> SyncError {
    let reason = format!("{error:#}");
    match status_of(&error) {
        Some(401 | 403) => SyncError::Auth,
        Some(status) if status >= 500 || status == 408 || status == 429 => {
            SyncError::Transport(reason)
        }
        Some(_) => SyncError::Recover(reason),
        None => SyncError::Transport(reason),
    }
}

/// The HTTP status in a `spaces` error, whose text names the method and status.
fn status_of(error: &anyhow::Error) -> Option<u16> {
    let text = format!("{error:#}");
    let rest = text.split("HTTP ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn short_reason(error: &anyhow::Error) -> String {
    match status_of(error) {
        Some(status) => status.to_string(),
        None => "network".to_owned(),
    }
}

fn body_error_reason(error: &mailcache::Error) -> String {
    match error {
        mailcache::Error::Invalid(_) => "invalid body".to_owned(),
        _ => "store error".to_owned(),
    }
}

/// Whether confirmed state already has what the intent asks for. Only the
/// fields the change carries count.
fn satisfied(state: &MessageState, change: &Change) -> bool {
    if change.tombstone {
        return state.tombstone;
    }
    if state.tombstone {
        // A tombstone can't be undone; nothing else the intent asks for
        // matters.
        return true;
    }
    if let Some(ids) = &change.mailbox_ids {
        let mut want = ids.clone();
        want.sort();
        want.dedup();
        if state.mailbox_ids != want {
            return false;
        }
    }
    for (name, present) in &change.keywords {
        if state.has_keyword(name) != *present {
            return false;
        }
    }
    if let Some(delete_pending) = change.delete_pending
        && state.delete_pending != delete_pending
    {
        return false;
    }
    if let Some(version) = &change.version
        && &state.version != version
    {
        return false;
    }
    true
}

/// A reason safe to print: one line, at most 200 characters, never a record
/// value (callers only pass statuses and our own messages).
fn short_text(reason: &str) -> String {
    reason
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_can_move_to_a_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<Worker>();
    }
}
