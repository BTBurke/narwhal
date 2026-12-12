//! Registering our `notifySpaceUpdate` endpoint with each user's space
//! authority and keeping it registered (`docs/signing-in.md`, "Live updates").
//!
//! A registration is made by `authorizeSpaceSync` with a `notify` object: the
//! space's base URL and a token we choose. The lexicon says the registration
//! lasts as long as the credential that came with it (10 minutes by default,
//! an hour at most), so this module renews it before the credential expires,
//! reusing the same endpoint and token. The authority calls
//! `confirmRegistration` on the endpoint once, before storing a new
//! registration, and `notifySpaceUpdate` for every update afterwards (both are
//! served in [`crate::notices`]).
//!
//! One registration covers a `(did, space)`, not a device: every upstream
//! sign-in for the same account joins the one the first made. Tokens are kept
//! only as their SHA-256 in SQLite; the plaintext lives in this process's
//! registry so a renewal can send the same token again. Nothing here logs a
//! token.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use atproto_oauth::reqwest::{Client, Url};
use serde_json::Value;
use spaces::{Authorize, Notify};

use crate::store::Store;
use crate::upstream::{SessionInfo, Upstream, now};

/// The user's mailbox space: `at:space/{did}/email.atmos.mailbox/primary`.
/// Its authority is the user's PDS.
pub fn mailbox_space(did: &str) -> String {
    format!("at:space/{did}/email.atmos.mailbox/primary")
}

/// Where the current time comes from: the system clock, or a test's manual
/// one. The re-registration loop reads it rather than calling `now()` directly
/// so tests can drive expiry without sleeping.
#[derive(Clone)]
pub struct Clock {
    read: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl Clock {
    pub fn system() -> Clock {
        Clock {
            read: Arc::new(now),
        }
    }

    fn now(&self) -> i64 {
        (self.read)()
    }
}

/// A clock a test sets by hand.
#[cfg(test)]
#[derive(Clone)]
pub struct ManualClock(Arc<std::sync::atomic::AtomicI64>);

#[cfg(test)]
impl ManualClock {
    pub fn new(at: i64) -> ManualClock {
        ManualClock(Arc::new(std::sync::atomic::AtomicI64::new(at)))
    }

    pub fn set(&self, at: i64) {
        self.0.store(at, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn clock(&self) -> Clock {
        let time = self.0.clone();
        Clock {
            read: Arc::new(move || time.load(std::sync::atomic::Ordering::SeqCst)),
        }
    }
}

/// One user's registration, as this process knows it.
struct Entry {
    did: String,
    space: String,
    authority: String,
    /// The plaintext token we registered with, reused on every renewal. The
    /// database keeps only its hash.
    token: String,
    /// When to register again (before the credential lapses), or when to retry
    /// after a failure's backoff.
    next_at: i64,
    attempts: u32,
    in_flight: bool,
}

/// Where a delegation token comes from. Production asks the user's PDS through
/// their upstream session; tests hand back a fixed token.
#[derive(Clone)]
enum Delegations {
    Upstream(Arc<Upstream>),
    #[cfg_attr(not(test), allow(dead_code))]
    Fixed(String),
}

impl Delegations {
    async fn token(&self, store: &Store, did: &str, space: &str) -> anyhow::Result<String> {
        match self {
            Delegations::Upstream(upstream) => {
                let session = store
                    .session_for_did(did)
                    .await?
                    .context("no live upstream session")?;
                let reply = upstream
                    .xrpc_get(
                        &session.id,
                        "com.atproto.space.getDelegationToken",
                        &[("space", space)],
                    )
                    .await?;
                reply
                    .get("token")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .context("the PDS answered without a delegation token")
            }
            Delegations::Fixed(token) => Ok(token.clone()),
        }
    }
}

struct Inner {
    /// The `notify.endpoint` we register: our base URL. The lexicon wants the
    /// syncer's base URL, not the method URL; the authority appends
    /// `/xrpc/com.atproto.space.notifySpaceUpdate` itself.
    public_url: String,
    store: Store,
    delegations: Delegations,
    client: spaces::Client,
    clock: Clock,
    active: tokio::sync::Mutex<HashMap<(String, String), Entry>>,
}

/// Registers the server's webhook for each signed-in user's mailbox and keeps
/// it fresh. Cloning shares the registry.
#[derive(Clone)]
pub struct Registrar {
    inner: Arc<Inner>,
}

impl Registrar {
    /// The production registrar: talks to each user's PDS through the hardened
    /// client that also serves the PDS sign-in.
    pub fn new(public_url: String, store: Store, upstream: Arc<Upstream>) -> Registrar {
        let http = upstream.http();
        Registrar::with_parts(
            public_url,
            store,
            Delegations::Upstream(upstream),
            Clock::system(),
            http,
        )
    }

    fn with_parts(
        public_url: String,
        store: Store,
        delegations: Delegations,
        clock: Clock,
        http: Client,
    ) -> Registrar {
        Registrar {
            inner: Arc::new(Inner {
                public_url,
                store,
                delegations,
                client: spaces::Client::new(http),
                clock,
                active: tokio::sync::Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Register for a session's account if it is not registered already, or
    /// renew it if it is due. A second device for the same account finds the
    /// existing registration and does nothing.
    pub async fn ensure(&self, session: &SessionInfo) -> anyhow::Result<()> {
        let space = mailbox_space(&session.did);
        let key = (session.did.clone(), space.clone());
        let at = self.inner.clock.now();
        let refresh_now = {
            let mut active = self.inner.active.lock().await;
            match active.get_mut(&key) {
                Some(entry) => {
                    if entry.in_flight || entry.next_at > at {
                        false
                    } else {
                        entry.next_at = at;
                        true
                    }
                }
                None => {
                    let token = self.inner.store.add_notify_token(&session.did, &space)?;
                    active.insert(
                        key.clone(),
                        Entry {
                            did: session.did.clone(),
                            space: space.clone(),
                            authority: session.pds.clone(),
                            token,
                            next_at: at,
                            attempts: 0,
                            in_flight: false,
                        },
                    );
                    true
                }
            }
        };
        if refresh_now {
            self.refresh(&key).await?;
        }
        Ok(())
    }

    /// Start the keeper and pick up sessions that outlived this process. Call
    /// once, from `main`.
    pub fn spawn(&self) {
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(error) = this.restore().await {
                tracing::warn!(
                    outcome = "notify registration restore failed",
                    error = %format!("{error:#}"),
                    "notify registration"
                );
            }
            this.run().await;
        });
    }

    /// Non-blocking `ensure` for the sign-in callback: registration never
    /// delays or fails a sign-in.
    pub fn schedule(&self, session: SessionInfo) {
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(error) = this.ensure(&session).await {
                tracing::warn!(
                    did = %session.did,
                    outcome = "notify registration not started",
                    error = %format!("{error:#}"),
                    "notify registration"
                );
            }
        });
    }

    /// A `registrationExpired` webhook: register again now, before the next
    /// update is lost.
    pub fn wake(&self, did: &str, space: &str) {
        let this = self.clone();
        let did = did.to_owned();
        let space = space.to_owned();
        tokio::spawn(async move {
            let key = (did.clone(), space);
            {
                let mut active = this.inner.active.lock().await;
                if let Some(entry) = active.get_mut(&key)
                    && !entry.in_flight
                {
                    entry.next_at = this.inner.clock.now();
                }
            }
            match this.inner.store.session_for_did(&did).await {
                Ok(Some(session)) => {
                    let _ = this.ensure(&session).await;
                }
                Ok(None) => {
                    let _ = this.refresh(&key).await;
                }
                Err(error) => {
                    tracing::warn!(
                        did = %did,
                        outcome = "notify registration wake failed",
                        error = %format!("{error:#}"),
                        "notify registration"
                    );
                }
            }
        });
    }

    /// Register every entry whose time has come. Returns how long the keeper
    /// may sleep before the next one is due.
    async fn tick(&self) -> Duration {
        let at = self.inner.clock.now();
        let due: Vec<(String, String)> = {
            let active = self.inner.active.lock().await;
            active
                .iter()
                .filter(|(_, entry)| !entry.in_flight && entry.next_at <= at)
                .map(|(key, _)| key.clone())
                .collect()
        };
        for key in &due {
            let _ = self.refresh(key).await;
        }
        let wait = {
            let active = self.inner.active.lock().await;
            active
                .values()
                .filter(|entry| !entry.in_flight)
                .map(|entry| entry.next_at)
                .min()
                .map(|next| (next - at).clamp(1, 60))
                .unwrap_or(60)
        };
        Duration::from_secs(wait as u64)
    }

    async fn run(&self) {
        loop {
            self.sweep().await;
            let wait = self.tick().await;
            tokio::time::sleep(wait).await;
        }
    }

    /// Forget registrations for accounts with no upstream session left, in one
    /// query for all of them rather than one per account.
    async fn sweep(&self) {
        let live: HashSet<String> = match self.inner.store.sessions().await {
            Ok(sessions) => sessions.into_iter().map(|session| session.did).collect(),
            Err(error) => {
                tracing::warn!(
                    outcome = "notify registration sweep failed",
                    error = %format!("{error:#}"),
                    "notify registration"
                );
                return;
            }
        };
        let removed: Vec<(String, String)> = {
            let mut active = self.inner.active.lock().await;
            let keys: Vec<(String, String)> = active
                .iter()
                .filter(|(_, entry)| !live.contains(&entry.did))
                .map(|(key, _)| key.clone())
                .collect();
            keys.into_iter()
                .filter_map(|key| active.remove(&key))
                .map(|entry| (entry.did, entry.space))
                .collect()
        };
        for (did, space) in removed {
            let _ = self.inner.store.remove_notify_tokens(&did, &space).await;
            tracing::info!(
                did = %did,
                space = %space,
                outcome = "notify registration stopped",
                "notify registration"
            );
        }
    }

    /// Register for the sessions already in the database (a restart), skipping
    /// accounts an earlier sign-in already covered.
    async fn restore(&self) -> anyhow::Result<()> {
        for session in self.inner.store.sessions().await? {
            if let Err(error) = self.ensure(&session).await {
                tracing::warn!(
                    did = %session.did,
                    outcome = "notify registration failed",
                    error = %format!("{error:#}"),
                    "notify registration"
                );
            }
        }
        Ok(())
    }

    /// One `authorizeSpaceSync` call: a fresh single-use delegation token, then
    /// the registration. Returns the credential's expiry, which is the
    /// registration's.
    async fn refresh(&self, key: &(String, String)) -> anyhow::Result<()> {
        let at = self.inner.clock.now();
        let (did, space, authority, token) = {
            let mut active = self.inner.active.lock().await;
            let Some(entry) = active.get_mut(key) else {
                return Ok(());
            };
            // A concurrent sign-in may have registered while this one waited
            // for the lock; only a due entry sends another request.
            if entry.in_flight || entry.next_at > at {
                return Ok(());
            }
            entry.in_flight = true;
            (
                entry.did.clone(),
                entry.space.clone(),
                entry.authority.clone(),
                entry.token.clone(),
            )
        };
        let result = self.register_once(&did, &space, &authority, &token).await;
        let finished = self.inner.clock.now();
        {
            let mut active = self.inner.active.lock().await;
            if let Some(entry) = active.get_mut(key) {
                entry.in_flight = false;
                match &result {
                    Ok(expires_at) => {
                        entry.next_at = next_renew(finished, *expires_at);
                        entry.attempts = 0;
                    }
                    Err(_) => {
                        entry.attempts = entry.attempts.saturating_add(1);
                        entry.next_at = finished + backoff(entry.attempts);
                    }
                }
            }
        }
        match result {
            Ok(expires_at) => {
                tracing::info!(
                    did = %did,
                    space = %space,
                    expires_at,
                    outcome = "notify registered",
                    "notify registration"
                );
                Ok(())
            }
            Err(error) => {
                tracing::warn!(
                    did = %did,
                    space = %space,
                    outcome = "authorizeSpaceSync failed",
                    error = %format!("{error:#}"),
                    "notify registration"
                );
                Err(error)
            }
        }
    }

    async fn register_once(
        &self,
        did: &str,
        space: &str,
        authority: &str,
        token: &str,
    ) -> anyhow::Result<i64> {
        let delegation = self
            .inner
            .delegations
            .token(&self.inner.store, did, space)
            .await?;
        let authority = Url::parse(authority)
            .with_context(|| format!("the PDS URL {authority} is not a URL"))?;
        let credential = self
            .inner
            .client
            .authorize(
                &authority,
                Authorize {
                    space,
                    delegation_token: &delegation,
                    notify: Some(Notify {
                        endpoint: &self.inner.public_url,
                        token,
                    }),
                },
            )
            .await?;
        Ok(credential.expires_at().as_second())
    }
}

/// Renew a little before the credential lapses: a tenth of its life, between
/// 5 and 60 seconds.
fn next_renew(at: i64, expires_at: i64) -> i64 {
    if expires_at <= at {
        return at + 30;
    }
    let margin = ((expires_at - at) / 10).clamp(5, 60);
    (expires_at - margin).max(at + 1)
}

/// Retry failures at 5, 10, 20 ... seconds, at most five minutes apart.
fn backoff(attempts: u32) -> i64 {
    (5i64 << attempts.saturating_sub(1).min(6)).min(300)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{Request, StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::{Json, Router};
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use http_body_util::BodyExt as _;
    use serde_json::{Value, json};
    use tower::ServiceExt as _;

    use super::*;
    use crate::{AppState, Config};

    const DID: &str = "did:plc:testuser";
    const SPACE: &str = "at:space/did:plc:testuser/email.atmos.mailbox/primary";
    const PUBLIC_URL: &str = "https://mail.example.com";

    #[derive(Clone)]
    struct Mock {
        attempts: Arc<Mutex<Vec<Value>>>,
        failures: Arc<AtomicUsize>,
        clock: ManualClock,
        ttl: i64,
    }

    impl Mock {
        fn new(clock: ManualClock, ttl: i64) -> Mock {
            Mock {
                attempts: Arc::new(Mutex::new(Vec::new())),
                failures: Arc::new(AtomicUsize::new(0)),
                clock,
                ttl,
            }
        }

        fn fail_once(&self) {
            self.failures.store(1, Ordering::SeqCst);
        }

        fn attempts(&self) -> Vec<Value> {
            self.attempts.lock().unwrap().clone()
        }
    }

    async fn start_mock(mock: Mock) -> String {
        let app = Router::new()
            .route(
                "/xrpc/com.atproto.space.authorizeSpaceSync",
                post(mock_authorize),
            )
            .with_state(mock);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("local address");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        format!("http://{addr}")
    }

    async fn mock_authorize(State(mock): State<Mock>, Json(body): Json<Value>) -> Response {
        mock.attempts.lock().unwrap().push(body.clone());
        if mock.failures.load(Ordering::SeqCst) > 0 {
            mock.failures.fetch_sub(1, Ordering::SeqCst);
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": "UpstreamFailure", "message": "not now"})),
            )
                .into_response();
        }
        let space = body["space"].as_str().expect("space").to_owned();
        let kid = body["credentialKey"]
            .as_str()
            .expect("credentialKey")
            .to_owned();
        let at = mock.clock.clock().now();
        let exp = at + mock.ttl;
        let claims = json!({
            "iss": "did:plc:authority",
            "sub": space,
            "cnf": {"kid": kid},
            "iat": at,
            "exp": exp,
            "jti": format!("jti-{at}"),
        });
        let encode = |value: &Value| URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).unwrap());
        let credential = format!(
            "{}.{}.signature",
            encode(&json!({"alg": "ES256", "typ": "atproto-space-credential+jwt"})),
            encode(&claims)
        );
        (
            StatusCode::OK,
            Json(json!({"credential": credential, "spaceRev": "3khead"})),
        )
            .into_response()
    }

    fn registrar(store: &Store, clock: &ManualClock) -> Registrar {
        Registrar::with_parts(
            PUBLIC_URL.to_owned(),
            store.clone(),
            Delegations::Fixed("delegation-token".to_owned()),
            clock.clock(),
            Client::new(),
        )
    }

    fn session(authority: &str, id: &str) -> SessionInfo {
        SessionInfo {
            id: id.to_owned(),
            did: DID.to_owned(),
            pds: authority.to_owned(),
            scope: "atproto".to_owned(),
        }
    }

    fn request(body: Value) -> Request<Body> {
        Request::post("/xrpc/com.atproto.space.confirmRegistration")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn post_json(state: &AppState, body: Value) -> (StatusCode, Value) {
        let response = crate::router(state.clone())
            .oneshot(request(body))
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn state(public_url: Option<&str>) -> AppState {
        let config = Config {
            bind: "127.0.0.1:0".parse().unwrap(),
            public_url: public_url.map(str::to_owned),
            data_dir: PathBuf::new(),
            dev: false,
            dns: vec![],
        };
        AppState::new(config, Store::in_memory([5; 32]).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn registers_once_with_the_endpoint_and_a_resolvable_token() {
        let clock = ManualClock::new(1_000);
        let mock = Mock::new(clock.clone(), 600);
        let authority = start_mock(mock.clone()).await;
        let store = Store::in_memory([1; 32]).unwrap();
        let registrar = registrar(&store, &clock);

        registrar
            .ensure(&session(&authority, "s1"))
            .await
            .expect("register");

        let attempts = mock.attempts();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0]["space"], SPACE);
        assert_eq!(attempts[0]["delegationToken"], "delegation-token");
        assert_eq!(attempts[0]["notify"]["endpoint"], PUBLIC_URL);
        let token = attempts[0]["notify"]["token"]
            .as_str()
            .expect("a notify token");
        assert_eq!(
            store.notify_target(token).unwrap(),
            Some((DID.to_owned(), SPACE.to_owned()))
        );

        // A second device signs in to the same account: same registration.
        registrar
            .ensure(&session(&authority, "s2"))
            .await
            .expect("second sign-in");
        assert_eq!(mock.attempts().len(), 1, "one registration per account");
    }

    #[tokio::test]
    async fn re_registers_before_the_credential_expires_with_the_same_token() {
        let clock = ManualClock::new(1_000);
        let mock = Mock::new(clock.clone(), 600);
        let authority = start_mock(mock.clone()).await;
        let store = Store::in_memory([2; 32]).unwrap();
        let registrar = registrar(&store, &clock);

        registrar
            .ensure(&session(&authority, "s1"))
            .await
            .expect("register");
        assert_eq!(mock.attempts().len(), 1);

        // Issued at 1000 with a 600 s credential: renew at 1540, before 1600.
        clock.set(1_539);
        registrar.tick().await;
        assert_eq!(mock.attempts().len(), 1, "not due yet");

        clock.set(1_540);
        registrar.tick().await;
        let attempts = mock.attempts();
        assert_eq!(attempts.len(), 2, "renewed before expiry");
        assert_eq!(
            attempts[0]["notify"]["token"], attempts[1]["notify"]["token"],
            "the token is reused across renewals"
        );
    }

    #[tokio::test]
    async fn failures_back_off_and_retry_with_the_same_token() {
        let clock = ManualClock::new(1_000);
        let mock = Mock::new(clock.clone(), 600);
        mock.fail_once();
        let authority = start_mock(mock.clone()).await;
        let store = Store::in_memory([3; 32]).unwrap();
        let registrar = registrar(&store, &clock);

        assert!(
            registrar.ensure(&session(&authority, "s1")).await.is_err(),
            "the attempt failed"
        );
        assert_eq!(mock.attempts().len(), 1);

        // First failure waits 5 seconds.
        clock.set(1_004);
        registrar.tick().await;
        assert_eq!(mock.attempts().len(), 1, "still backing off");

        clock.set(1_005);
        registrar.tick().await;
        let attempts = mock.attempts();
        assert_eq!(attempts.len(), 2, "retried after the backoff");
        assert_eq!(
            attempts[0]["notify"]["token"], attempts[1]["notify"]["token"],
            "a retry keeps the registration's token"
        );
    }

    #[tokio::test]
    async fn stops_when_the_session_is_gone() {
        let clock = ManualClock::new(1_000);
        let mock = Mock::new(clock.clone(), 600);
        let authority = start_mock(mock.clone()).await;
        let store = Store::in_memory([4; 32]).unwrap();
        let registrar = registrar(&store, &clock);
        let stored = session(&authority, "s1");
        let did = stored.did.clone();
        let row = (stored.id.clone(), stored.did.clone(), stored.pds.clone());
        store
            .with_db(move |db| {
                db.execute(
                    "INSERT INTO upstream_sessions (id, did, pds, issuer, scope, secrets, access_expires_at, created_at, refreshed_at)
                     VALUES (?1, ?2, ?3, 'https://pds.example', 'atproto', x'00', ?4, ?4, ?4)",
                    rusqlite::params![row.0, row.1, row.2, now()],
                )?;
                Ok(())
            })
            .await
            .unwrap();

        registrar.ensure(&stored).await.expect("register");
        let token = mock.attempts()[0]["notify"]["token"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(store.notify_target(&token).unwrap().is_some());

        store
            .with_db(move |db| {
                db.execute("DELETE FROM upstream_sessions WHERE did = ?1", [&did])?;
                Ok(())
            })
            .await
            .unwrap();
        registrar.sweep().await;
        assert_eq!(
            store.notify_target(&token).unwrap(),
            None,
            "the registration is dropped with the session"
        );
    }

    #[tokio::test]
    async fn confirm_registration_echoes_the_challenge_for_our_token_only() {
        let state = state(Some(PUBLIC_URL));
        let token = state.store.add_notify_token(DID, SPACE).unwrap();

        let (status, body) = post_json(
            &state,
            json!({"space": SPACE, "token": token, "challenge": "c1"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["challenge"], "c1");

        let (status, body) = post_json(
            &state,
            json!({
                "space": "at:space/did:plc:other/email.atmos.mailbox/primary",
                "token": token,
                "challenge": "c2",
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"].is_string(), "{body}");

        let (status, body) = post_json(
            &state,
            json!({"space": SPACE, "token": "not-a-token", "challenge": "c3"}),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body["error"].is_string(), "{body}");
    }

    #[tokio::test]
    async fn no_registration_without_a_public_url() {
        assert!(state(None).registrar.is_none());
        assert!(state(Some(PUBLIC_URL)).registrar.is_some());
    }
}
