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

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use atproto_identity::key::KeyData;
use comail::intent::Change;
use comail::reduce::MessageState;
use mailcache::{Cache, Counts, Op as CacheOp, Pending};
use signin::{Error as SignInError, Notice, Notices, SignIn};
use spaces::{Authorize, Client, Credential, Notify};
use tokio::sync::mpsc;
use tokio::time::{Instant as TokioInstant, MissedTickBehavior, interval};
use tracing::{Instrument, debug, error, info, info_span, warn};
use url::Url;

use crate::Event;
use crate::Fault;
use crate::fault::{self, Verdict};
use crate::report::change_kind;

/// How long between safety-net polls when nothing else triggers a sync.
const DEFAULT_POLL: Duration = Duration::from_secs(60);
/// With the webhook registered and the relay connected, a poll this often
/// still, in case a notice was lost on the way.
const LIVE_POLL: Duration = Duration::from_secs(10 * 60);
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
    pub(crate) sign_in: Arc<SignIn>,
    pub(crate) did: String,
    space: String,
    host: Url,
    kem: KeyData,
    client: Client,
    pub(crate) cache: Cache,
    credential: Option<Arc<Credential>>,
    /// Registers the live-update webhook with the relay, while connected
    /// ([`Worker::run`] takes it from the notices).
    watcher: Option<signin::Watcher>,
    /// Whether the current credential's authorize registered the webhook and
    /// the relay is still connected: then polls are rare ([`LIVE_POLL`]).
    live: bool,
    /// The newest notice revision a sync has started for.
    noticed_rev: Option<String>,
    pub(crate) events: mpsc::UnboundedSender<Event>,
    requests: mpsc::UnboundedSender<String>,
    requests_rx: mpsc::UnboundedReceiver<String>,
    changes: mpsc::UnboundedSender<()>,
    changes_rx: mpsc::UnboundedReceiver<()>,
    poll_interval: Duration,
    max_parallel: usize,
    /// Sync-level bug kinds already reported in this run: each is reported
    /// once, and the worker keeps retrying at the maximum backoff.
    reported: HashSet<&'static str>,
    /// The `problems` count the last sync left; a grower is a new problem.
    problems: u64,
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

/// Why a sync did not commit, binned as `docs/local-store.md`, "Errors" says
/// (the classification itself is [`crate::fault`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Failure {
    /// The session ended; the caller must sign in again. No retry helps.
    SignInAgain,
    /// A transport or host failure. The store is unchanged; try again at the
    /// next trigger.
    Transport(String),
    /// The local store was busy or locked: another writer's transaction will
    /// end, so try again at the next trigger.
    Store(String),
    /// A bug that will not fix itself. The app asks the user to send a report.
    Bug(Fault),
    /// The mailbox can't be reached for a reason that is the PDS's or the
    /// account's state ([`fault::unavailable`]): no retry, no report.
    Unavailable(&'static str),
}

impl Failure {
    /// A short, printable reason. Carries no token, key, record value or body.
    pub fn message(&self) -> String {
        match self {
            Failure::SignInAgain => "sign in again".to_owned(),
            Failure::Transport(what) => format!("could not sync: {what}"),
            Failure::Store(what) => format!("the local store was busy: {what}"),
            Failure::Bug(fault) => format!("a bug: {}", fault.message()),
            Failure::Unavailable(kind) => format!("the mailbox is unavailable: {kind}"),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Failure {}

/// What a write or an upload came to.
pub(crate) enum Answer {
    /// Accepted; the answer's JSON, if it is any.
    Done(Option<serde_json::Value>),
    /// The PDS decided against it: asking again asks the same thing.
    Refused { kind: &'static str, reason: String },
    /// Nobody decided. `note` is safe to keep with the intent (it can end up
    /// in a report); `reason` also has the answer's message.
    Retry { note: String, reason: String },
}

/// Sort an answer by the classification table (`docs/local-store.md`,
/// "Errors"): a 5xx, 408 or 429 is retried; so is a 4xx with no XRPC error in
/// its body, which came from something in between (pds.rip's Caddy answers
/// empty 400s) and means the PDS never decided. A 4xx the PDS names with an
/// XRPC error it decided: a bug in the request or the PDS.
pub(crate) fn answer(
    what: &str,
    response: signin::Result<signin::Response>,
) -> Result<Answer, Failure> {
    let response = match response {
        Ok(response) => response,
        Err(error) if fault::sign_in_error(&error) != Verdict::Retry => {
            return Err(sign_in_failure(error));
        }
        Err(error) => {
            warn!(error = %error, "{what} could not be sent; will retry");
            return Ok(Answer::Retry {
                note: "network".to_owned(),
                reason: error.to_string(),
            });
        }
    };
    let status = response.status();
    let body = response.json::<serde_json::Value>().ok();
    if response.is_success() {
        return Ok(Answer::Done(body));
    }
    let field = |name: &str| {
        body.as_ref()
            .and_then(|body| body[name].as_str())
            .unwrap_or_default()
    };
    let (name, message) = (field("error"), field("message"));
    let reason = format!("HTTP {status} {name} {message}");
    match fault::write_refusal(status, (!name.is_empty()).then_some(name)) {
        Verdict::Bug(kind) => return Ok(Answer::Refused { kind, reason }),
        Verdict::SignInAgain => {
            warn!(
                status,
                xrpc_error = name,
                "{what} needs a scope the sign-in lacks"
            );
            return Err(Failure::SignInAgain);
        }
        _ => {}
    }
    warn!(
        status,
        xrpc_error = if name.is_empty() { "-" } else { name },
        "{what} refused; will retry"
    );
    Ok(Answer::Retry {
        note: format!("HTTP {status} {name}").trim_end().to_owned(),
        reason: format!("{what} answered {}", reason.trim_end()),
    })
}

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
        Failure::Store(reason) => warn!(error = %reason, ms, "sync failed: local store busy"),
        Failure::Transport(reason) => warn!(error = %reason, ms, "sync failed: transport"),
        Failure::Unavailable(kind) => warn!(kind, ms, "sync failed: mailbox unavailable"),
        Failure::Bug(fault) => error!(
            kind = fault.kind,
            detail = %fault.detail,
            op = fault.op.as_deref().unwrap_or("-"),
            ms,
            "sync failed: a bug"
        ),
    }
}

/// How many times a write the PDS refuses by name is retried before it is
/// treated as a bug: none. The classification table puts a named 4xx in the
/// "not retryable" bin, so the intent is dropped at once.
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
            .map_err(|_| {
                Failure::Bug(Fault::new(
                    fault::kind::CONFIG,
                    "could not build the HTTP client",
                ))
            })?;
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
            watcher: None,
            live: false,
            noticed_rev: None,
            events,
            requests,
            requests_rx,
            changes,
            changes_rx,
            poll_interval: settings.poll_interval,
            max_parallel: settings.max_parallel.max(1),
            reported: HashSet::new(),
            problems: 0,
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
            // Before the bodies: a first import can download for minutes.
            match self.push_outgoing().await {
                Err(Failure::SignInAgain) => return Err(Failure::SignInAgain),
                Err(failure) => self.report(&failure),
                Ok(()) => {}
            }
            self.download_bodies().await?;
            match self.push_pending().await {
                Ok(()) => {}
                // The view is fine and the intent stays queued; the next
                // trigger retries it.
                Err(Failure::SignInAgain) => return Err(Failure::SignInAgain),
                Err(failure) => self.report(&failure),
            }
            outcome.counts = self.counts()?;
            self.report_new_problems(outcome.counts.problems);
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
        let _ = self.events.send(Event::SyncStarted);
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
        if result.is_ok() {
            self.settle_outgoing();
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
        self.send_pending();
        let _ = self.events.send(Event::Changed);
        Ok(operation_id)
    }

    /// Tell the caller how many pending writes remain, if the store can say.
    pub(crate) fn send_pending(&self) {
        if let Ok(counts) = self.cache.counts() {
            let _ = self.events.send(Event::PendingChanged {
                pending: counts.pending,
            });
        }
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
            // A conflict, settled silently: there is nothing to write and
            // nothing to report.
            match fault::write_conflict() {
                Verdict::Conflict => {
                    return self
                        .reject_intent(intent, "the message no longer exists", None)
                        .map(|()| true);
                }
                _ => return self.drop_intent(intent).map(|()| true),
            }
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
                // A batch comail won't build never will: a bug, dropped at
                // once rather than retried.
                let kind = match fault::write_build() {
                    Verdict::Bug(kind) => kind,
                    _ => fault::kind::WRITE_UNBUILDABLE,
                };
                let fault = Fault::new(kind, format!("the change was refused: {error}"))
                    .for_op(&intent.operation_id);
                return self
                    .reject_intent(intent, &fault.message(), Some(fault))
                    .map(|()| true);
            }
        };

        self.cache.mark_sent(&intent.operation_id).map_err(store)?;
        match self.write(&batch).await? {
            Answer::Done(_) => {}
            Answer::Refused { kind, reason } => {
                let fault = Fault::new(kind, reason).for_op(&intent.operation_id);
                return self
                    .reject_intent(intent, &fault.message(), Some(fault))
                    .map(|()| true);
            }
            Answer::Retry { note, reason } => {
                let _ = self.cache.note_error(&intent.operation_id, &note);
                return Err(Failure::Transport(reason));
            }
        }
        info!("write sent");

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

    /// POST one batch to our server's `applyWrites`.
    pub(crate) async fn write(&mut self, batch: &comail::Batch) -> Result<Answer, Failure> {
        let url = format!(
            "{}/xrpc/com.atproto.space.applyWrites",
            self.sign_in.pds().unwrap_or_default()
        );
        let body = batch.apply_writes_input(&self.did);
        debug!(
            records = batch.writes.len(),
            bytes = body.to_string().len(),
            "write batch built"
        );
        let response = self.sign_in.request_json("POST", &url, &body).await;
        answer("the write", response)
    }

    /// The claim came back: drop the intent, which re-derives the view, and
    /// say so.
    fn confirm_intent(&mut self, intent: &Pending) -> Result<(), Failure> {
        self.cache
            .drop_pending(&intent.operation_id)
            .map_err(store)?;
        info!("write confirmed");
        self.send_pending();
        let _ = self.events.send(Event::WriteConfirmed {
            operation_id: intent.operation_id.clone(),
        });
        let _ = self.events.send(Event::Changed);
        Ok(())
    }

    /// The write was refused: drop the intent (the view reverts) and say why.
    /// A fault in `Some` is a bug: it is logged at `error` with its kind and
    /// sent on so the app can offer a report.
    fn reject_intent(
        &mut self,
        intent: &Pending,
        reason: &str,
        fault: Option<Fault>,
    ) -> Result<(), Failure> {
        self.cache
            .drop_pending(&intent.operation_id)
            .map_err(store)?;
        match &fault {
            Some(fault) => error!(
                kind = fault.kind,
                detail = %fault.detail,
                op = fault.op.as_deref().unwrap_or("-"),
                "write fault; the change is dropped"
            ),
            None => error!(reason, "write rejected; the change is dropped"),
        }
        self.send_pending();
        let _ = self.events.send(Event::WriteRejected {
            operation_id: intent.operation_id.clone(),
            reason: short_text(reason),
        });
        if let Some(fault) = fault {
            let _ = self.events.send(Event::Fault(fault));
        }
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
        self.send_pending();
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
        self.send_pending();
        let _ = self.events.send(Event::Changed);
        Ok(())
    }

    /// Run until the notices stop: sync at start, on connection and on a
    /// newer revision for this account's space, poll slowly, and serve body
    /// requests and push pokes. A transport failure backs off; a finished
    /// session ends it.
    pub async fn run(mut self, mut notices: Notices) {
        let _running = WorkerRunning(self.did.clone());
        self.watcher = notices.watcher();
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
        let mut last_poll = TokioInstant::now();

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
                    info!("notices connected; syncing");
                    // Live once the webhook is registered, below. Authorize again, with the webhook: while the socket was
                    // down the host may have dropped it, or it was never made.
                    self.credential = None;
                    if self
                        .scheduled_sync("notices connected", &mut retry_at, &mut backoff)
                        .await
                    {
                        break;
                    }
                }
                Trigger::Notice(Some(Ok(Notice::Disconnected))) => {
                    info!("notices disconnected; polling");
                    self.set_live(false);
                }
                Trigger::Notice(Some(Ok(Notice::Space { space, rev }))) => {
                    // The host sends one notice per record written, all with
                    // the same revision, and that revision is not the commit
                    // listRepoOps reports (it sorts after it). A sync started
                    // after a revision arrived has everything up to it, so
                    // each revision syncs once.
                    let newer = self.rev_is_newer(&rev)
                        && self
                            .noticed_rev
                            .as_deref()
                            .is_none_or(|seen| rev.as_str() > seen);
                    debug!(space = %space, rev = %rev, newer, "notice received");
                    if space == self.space && newer {
                        self.noticed_rev = Some(rev);
                    }
                    if space == self.space
                        && newer
                        && self
                            .scheduled_sync("notice", &mut retry_at, &mut backoff)
                            .await
                    {
                        break;
                    }
                }
                Trigger::Notice(Some(Ok(Notice::RegistrationExpired { space }))) => {
                    info!(space = %space, "the webhook registration expired; registering again");
                    if space == self.space {
                        self.credential = None;
                        if self
                            .scheduled_sync("notice", &mut retry_at, &mut backoff)
                            .await
                        {
                            break;
                        }
                    }
                }
                Trigger::Notice(Some(Ok(Notice::SpaceDeleted { space }))) => {
                    info!(space = %space, "the space host says the space was deleted");
                    // Confirm it: a fresh authorizeSpaceSync answers
                    // SpaceDeleted (an unavailable mailbox) or, if the host
                    // was wrong, syncs as usual.
                    if space == self.space {
                        self.credential = None;
                        if self
                            .scheduled_sync("notice", &mut retry_at, &mut backoff)
                            .await
                        {
                            break;
                        }
                    }
                }
                Trigger::Poll => {
                    // Live: notices bring changes, so most polls are
                    // skipped; a retry after a failure still rides on them.
                    if self.live && retry_at.is_none() && last_poll.elapsed() < LIVE_POLL {
                        continue;
                    }
                    last_poll = TokioInstant::now();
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
                    let changes = self.push_pending().await;
                    // Changes that can't get through don't hold up a message.
                    let outgoing = match changes {
                        Err(Failure::SignInAgain) => Ok(()),
                        _ => self.push_outgoing().await,
                    };
                    let mut lapsed = false;
                    for failure in [changes, outgoing].into_iter().filter_map(Result::err) {
                        self.report(&failure);
                        lapsed |= matches!(failure, Failure::SignInAgain);
                    }
                    if lapsed {
                        break;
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
            // `sync` already reported `SignInNeeded` or `MailboxUnavailable`:
            // no retry helps either, so the worker stops.
            Err(Failure::SignInAgain | Failure::Unavailable(_)) => true,
            Err(failure) => {
                // A bug may start working after a server fix, so it keeps
                // being retried, but slowly: the maximum backoff.
                let delay = if matches!(failure, Failure::Bug(_)) {
                    *backoff = MAX_BACKOFF;
                    MAX_BACKOFF
                } else {
                    let delay = *backoff;
                    *backoff = (*backoff * 2).min(MAX_BACKOFF);
                    delay
                };
                *retry_at = Some(TokioInstant::now() + delay);
                warn!(
                    trigger,
                    error = %failure,
                    retry_in_s = delay.as_secs(),
                    "sync failed; retry scheduled"
                );
                if let Failure::Transport(reason) = &failure {
                    let _ = self.events.send(Event::TransportFailed {
                        reason: short_text(reason),
                        retry_in: delay,
                    });
                }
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
                Err(SyncError::Local(error)) => return Err(store(error)),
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
                    SyncError::Local(error) => return Err(store(error)),
                },
            };
            let did = self.did.clone();
            let snapshot = tokio::task::spawn_blocking(move || {
                let star = archive.star;
                let mac = archive.verify;
                comail::snapshot::read_verified(&did, &star, &mac)
            })
            .await
            .map_err(|_| {
                Failure::Bug(Fault::new(
                    fault::kind::SNAPSHOT_UNVERIFIED,
                    "the snapshot task failed",
                ))
            })?
            .map_err(|error| {
                // A snapshot that doesn't verify after a full recovery is a
                // bug (ours, the host's or another client's), not something a
                // retry of the same path fixes.
                let error = format!("{error:#}");
                match fault::snapshot_verified(false) {
                    Verdict::Bug(kind) => Failure::Bug(Fault::new(
                        kind,
                        format!("the snapshot did not verify: {error}"),
                    )),
                    _ => Failure::Transport(format!("the repo snapshot did not verify: {error}")),
                }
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

    /// Notices arrive through the webhook (or stop): the status bar shows
    /// Live or Polling from the events this sends when that changes.
    fn set_live(&mut self, live: bool) {
        if self.live != live {
            self.live = live;
            let _ = self.events.send(if live {
                Event::Connected
            } else {
                Event::Disconnected
            });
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
        // With the relay connected, register the webhook on the way.
        let notify = match &self.watcher {
            Some(watcher) => watcher.notify(&self.space).await,
            None => None,
        };
        let credential = match notify {
            Some((endpoint, token)) => {
                let webhook = Notify {
                    endpoint: &endpoint,
                    token: &token,
                };
                match authorize_space(
                    &self.sign_in,
                    &self.client,
                    &self.host,
                    &self.space,
                    Some(webhook),
                )
                .await
                {
                    Ok(credential) => {
                        debug!("authorized with the live-update webhook");
                        self.set_live(true);
                        credential
                    }
                    // The host couldn't confirm the webhook, or refused it:
                    // sync without one (and poll) rather than not at all. A
                    // delegation token is single use, so this asks again.
                    Err(Failure::Transport(_) | Failure::Bug(_)) => {
                        warn!("authorizing with the webhook failed; authorizing without it");
                        self.set_live(false);
                        authorize_space(&self.sign_in, &self.client, &self.host, &self.space, None)
                            .await?
                    }
                    Err(other) => return Err(other),
                }
            }
            None => {
                self.set_live(false);
                authorize_space(&self.sign_in, &self.client, &self.host, &self.space, None).await?
            }
        };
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
                // A body that fails validation is a bug; the body stays
                // queued with its backoff. A busy store is just retried.
                if let Verdict::Bug(kind) = fault::body_error(&error) {
                    let fault =
                        Fault::new(kind, format!("the body for {cid} was refused: {reason}"));
                    self.emit_fault(&fault);
                } else {
                    let _ = self.events.send(Event::Error(format!(
                        "the body for {cid} was refused: {reason}"
                    )));
                }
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

    fn report(&mut self, failure: &Failure) {
        match failure {
            Failure::SignInAgain => {
                error!("sign-in needed");
                let _ = self.events.send(Event::SignInNeeded);
            }
            Failure::Bug(fault) => {
                let fault = fault.clone();
                self.report_fault(&fault);
            }
            Failure::Unavailable(kind) => {
                warn!(kind, "the mailbox is unavailable; the worker stops");
                let _ = self.events.send(Event::MailboxUnavailable {
                    kind: (*kind).to_owned(),
                });
            }
            other => {
                let _ = self.events.send(Event::Error(other.message()));
            }
        }
    }

    /// A fault that is not deduped: logged at `error` and sent on (a fault per
    /// dropped write, and one per new refused record).
    pub(crate) fn emit_fault(&self, fault: &Fault) {
        error!(
            kind = fault.kind,
            detail = %fault.detail,
            op = fault.op.as_deref().unwrap_or("-"),
            "fault"
        );
        let _ = self.events.send(Event::Fault(fault.clone()));
    }

    /// A sync-level fault: reported once per kind in this run, then the
    /// worker keeps retrying at the maximum backoff.
    fn report_fault(&mut self, fault: &Fault) {
        error!(
            kind = fault.kind,
            detail = %fault.detail,
            op = fault.op.as_deref().unwrap_or("-"),
            "fault"
        );
        if !self.reported.insert(fault.kind) {
            debug!(
                kind = fault.kind,
                "the same fault kind was already reported"
            );
            return;
        }
        let _ = self.events.send(Event::Fault(fault.clone()));
    }

    /// Records the reducer refused: one fault each time the count grows.
    fn report_new_problems(&mut self, problems: u64) {
        if problems > self.problems
            && let Some(kind) = fault::records_refused(true)
        {
            let fault = Fault::new(
                kind,
                format!("{} record(s) the reducer refused", problems - self.problems),
            );
            self.emit_fault(&fault);
            self.problems = problems;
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
    /// The local store failed; the classification decides whether it is the
    /// busy kind (retry) or a bug.
    Local(mailcache::Error),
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
    let cursor = cache.cursor().map_err(SyncError::Local)?;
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
        if error.needs_full_recovery() {
            SyncError::Recover(applog::chain(&error))
        } else {
            SyncError::Local(error)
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
            if error.needs_full_recovery() {
                SyncError::Recover(applog::chain(&error))
            } else {
                SyncError::Local(error)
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
        if error.needs_full_recovery() {
            SyncError::Recover(applog::chain(&error))
        } else {
            SyncError::Local(error)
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

/// A delegation token from our server, then `authorizeSpaceSync` on `host`:
/// a fresh credential for `space`. Shared by the worker and
/// [`probe_mailbox`], so discovery binds errors exactly as sync does.
async fn authorize_space(
    sign_in: &SignIn,
    client: &Client,
    host: &Url,
    space: &str,
    notify: Option<Notify<'_>>,
) -> Result<Credential, Failure> {
    let mut url = Url::parse(&format!(
        "{}/xrpc/com.atproto.space.getDelegationToken",
        sign_in.pds().unwrap_or_default()
    ))
    .map_err(|_| {
        Failure::Bug(Fault::new(
            fault::kind::CONFIG,
            "the sign-in server URL is not a URL",
        ))
    })?;
    url.query_pairs_mut().append_pair("space", space);
    let response = sign_in
        .request("GET", url.as_str())
        .await
        .map_err(sign_in_failure)?;
    let status = response.status();
    if !response.is_success() {
        let error = response
            .json::<serde_json::Value>()
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_owned));
        let verdict = fault::delegation_refusal(status, error.as_deref());
        let detail = format!("HTTP {status} {}", error.as_deref().unwrap_or("-"));
        match verdict {
            Verdict::SignInAgain => {
                warn!(
                    status,
                    "the delegation token needs a scope the sign-in lacks"
                );
                return Err(Failure::SignInAgain);
            }
            Verdict::Bug(kind) => {
                warn!(status, "the delegation token request was refused");
                return Err(Failure::Bug(Fault::new(kind, detail)));
            }
            _ => {
                warn!(status, "delegation token request failed; will retry");
                return Err(Failure::Transport(format!(
                    "the delegation token request answered {detail}"
                )));
            }
        }
    }
    let parsed = response.json::<serde_json::Value>();
    let has_token = parsed
        .as_ref()
        .ok()
        .is_some_and(|body| body["token"].as_str().is_some());
    if let Verdict::Bug(kind) = fault::delegation_answer(parsed.is_ok(), has_token) {
        let detail = if parsed.is_err() {
            "the delegation token answer was not JSON"
        } else {
            "the delegation token answer had no token"
        };
        return Err(Failure::Bug(Fault::new(kind, detail)));
    }
    let body = parsed.map_err(|_| {
        Failure::Bug(Fault::new(
            fault::kind::DELEGATION_REFUSED,
            "the delegation token answer was not JSON",
        ))
    })?;
    let token = body["token"].as_str().ok_or_else(|| {
        Failure::Bug(Fault::new(
            fault::kind::DELEGATION_REFUSED,
            "the delegation token answer had no token",
        ))
    })?;
    let credential = client
        .authorize(
            host,
            Authorize {
                space,
                delegation_token: token,
                notify,
            },
        )
        .await
        .map_err(|error| {
            let error = format!("{error:#}");
            match fault::authorize_refusal(status_of_text(&error), xrpc_name_in(&error).as_deref())
            {
                Verdict::Bug(kind) => Failure::Bug(Fault::new(
                    kind,
                    format!("authorizeSpaceSync failed: {error}"),
                )),
                Verdict::Unavailable(kind) => {
                    warn!(kind, "authorizeSpaceSync: the mailbox is unavailable");
                    Failure::Unavailable(kind)
                }
                _ => {
                    warn!(error = %error, "authorizeSpaceSync failed; will retry");
                    Failure::Transport(error)
                }
            }
        })?;
    Ok(credential)
}

/// What [`probe_mailbox`] found for an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// comail's mailbox space is there and this app may read it.
    Found {
        /// The space, `at:space/<did>/email.atmos.mailbox/primary`.
        space: String,
    },
    /// No usable mailbox, for a reason in [`fault::unavailable`].
    Missing(&'static str),
}

/// Look for comail's mailbox space for `did` (signed in on `sign_in`) without
/// opening a local store: resolve the host, then authorize once. This is the
/// discovery step of onboarding (`docs/signing-in.md`, "Adding an
/// account"); later it also reads our own settings record there.
pub async fn probe_mailbox(
    sign_in: &SignIn,
    did: &str,
    http: &reqwest::Client,
) -> Result<Probe, Failure> {
    let host = crate::space_host(did, http)
        .await
        .map_err(|error| Failure::Transport(format!("{error:#}")))?;
    let space = comail::ids::mailbox_space(did);
    let client = Client::new(http.clone());
    match authorize_space(sign_in, &client, &host.url, &space, None).await {
        Ok(_) => {
            info!("probe: comail mailbox found");
            Ok(Probe::Found { space })
        }
        Err(Failure::Unavailable(kind)) => {
            info!(kind, "probe: no usable comail mailbox");
            Ok(Probe::Missing(kind))
        }
        Err(failure) => Err(failure),
    }
}

fn sign_in_failure(error: SignInError) -> Failure {
    match fault::sign_in_error(&error) {
        Verdict::SignInAgain => Failure::SignInAgain,
        Verdict::Bug(kind) => Failure::Bug(Fault::new(kind, error.to_string())),
        _ => Failure::Transport(error.to_string()),
    }
}

/// A store error, binned: busy is retried, anything else is a bug.
pub(crate) fn store(error: mailcache::Error) -> Failure {
    match fault::store_error(&error) {
        Verdict::Retry => Failure::Store(applog::chain(&error)),
        Verdict::Bug(kind) => Failure::Bug(Fault::new(kind, applog::chain(&error))),
        _ => Failure::Store(applog::chain(&error)),
    }
}

fn space_error(error: anyhow::Error) -> SyncError {
    let reason = format!("{error:#}");
    match fault::space_read(status_of(&error)) {
        fault::SpaceRead::CredentialRefused => SyncError::Auth,
        fault::SpaceRead::Retry => SyncError::Transport(reason),
        fault::SpaceRead::Recover => SyncError::Recover(reason),
    }
}

/// The HTTP status in a `spaces` error, whose text names the method and status.
fn status_of(error: &anyhow::Error) -> Option<u16> {
    status_of_text(&format!("{error:#}"))
}

fn status_of_text(text: &str) -> Option<u16> {
    let rest = text.split("HTTP ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The XRPC error name in a `spaces` error's text (`... HTTP 400 ErrorName`),
/// if it named one.
fn xrpc_name_in(text: &str) -> Option<String> {
    let rest = text.split("HTTP ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let mut rest = rest[digits.len()..].trim_start();
    // A status prints with its reason phrase ("400 Bad Request"): the XRPC
    // name, if any, comes after it.
    if let Some(reason) = digits
        .parse::<u16>()
        .ok()
        .and_then(|code| reqwest::StatusCode::from_u16(code).ok())
        .and_then(|status| status.canonical_reason())
    {
        rest = rest.strip_prefix(reason).unwrap_or(rest).trim_start();
    }
    let name = rest
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned();
    (!name.is_empty()).then_some(name)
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
    fn xrpc_names_skip_the_reason_phrase() {
        // What `spaces` prints for a named refusal and for an empty one
        // (pds.rip's proxy answers bare 400s, which must stay retryable).
        assert_eq!(
            xrpc_name_in("authorizeSpaceSync failed: HTTP 400 Bad Request SpaceNotFound")
                .as_deref(),
            Some("SpaceNotFound")
        );
        assert_eq!(
            xrpc_name_in("authorizeSpaceSync failed: HTTP 400 Bad Request"),
            None
        );
        assert_eq!(
            xrpc_name_in("x failed: HTTP 403 Forbidden AppNotAuthorized").as_deref(),
            Some("AppNotAuthorized")
        );
        assert_eq!(xrpc_name_in("HTTP 499 Custom"), Some("Custom".to_owned()));
        assert_eq!(xrpc_name_in("no status here"), None);
    }

    #[test]
    fn the_worker_can_move_to_a_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<Worker>();
    }
}
