//! The app signing in to our server, in process: the real router, a real
//! loopback listener, and the PDS step faked the way
//! `crates/server/tests/authz.rs` fakes it (an upstream session and
//! `Authz::issue_code`).
//!
//! The test plays the browser: it receives the authorization URL from the
//! client's opener, acts out the PDS exchange, and follows the redirect to the
//! loopback callback over TCP.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::middleware::{self, Next};
use axum::response::Response;
use narwhal_server::authz::{ACCESS_LIFETIME, APP_CLIENT_ID};
use narwhal_server::upstream::{SessionInfo, now};
use narwhal_server::{AppState, Config, Store, router};
use signin::{Authorize, Error, ManualClock, MemoryStorage, Record, SignIn, SignedIn, Storage};

const DID: &str = "did:plc:testuser";
const ACCOUNT: &str = "someone.example";
const HANDLE: &str = "someone.example";
const START: i64 = 1_000_000;

type Seen = Arc<Mutex<Vec<(String, u16)>>>;

/// The real server on a local TCP port, counting what it answered.
struct Harness {
    issuer: String,
    state: AppState,
    seen: Seen,
    _server: tokio::task::JoinHandle<()>,
}

async fn start() -> Harness {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // Plain HTTP in process: the client's proofs name the same origin, so the
    // only difference from the deployed server is the transport.
    let issuer = format!("http://127.0.0.1:{port}");
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: Some(issuer.clone()),
        data_dir: PathBuf::new(),
        dev: false,
        dns: vec![],
    };
    let state = AppState::new(config, Store::in_memory([7; 32]).unwrap()).unwrap();
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let app = router(state.clone()).layer(middleware::from_fn_with_state(seen.clone(), record));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Harness {
        issuer,
        state,
        seen,
        _server: server,
    }
}

async fn record(State(seen): State<Seen>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;
    seen.lock()
        .unwrap()
        .push((path, response.status().as_u16()));
    response
}

/// Start `client.sign_in` in a task and hand the authorization URL back
/// through a channel (the opener is synchronous, as opening a browser is).
fn spawn_sign_in(
    client: Arc<SignIn>,
) -> (
    tokio::sync::mpsc::UnboundedReceiver<Authorize>,
    tokio::task::JoinHandle<Result<SignedIn, Error>>,
) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        client
            .sign_in(ACCOUNT, HANDLE, move |authorize| {
                sender.send(authorize.clone()).map_err(|_| Error::Browser)
            })
            .await
    });
    (receiver, task)
}

fn request_uri(url: &str) -> String {
    let url = reqwest::Url::parse(url).unwrap();
    url.query_pairs()
        .find(|(name, _)| name == "request_uri")
        .map(|(_, value)| value.into_owned())
        .expect("the authorization URL names a pushed request")
}

/// The PDS leg: what the server does after the user approves at their PDS.
async fn issue_code(harness: &Harness, authorize: &Authorize) -> String {
    let pending = harness
        .state
        .authz
        .as_ref()
        .unwrap()
        .pending(APP_CLIENT_ID, &request_uri(&authorize.url))
        .await
        .unwrap();
    assert_eq!(pending.login_hint.as_deref(), Some(HANDLE));
    let session = SessionInfo {
        id: format!("session-{}", pending.id),
        did: DID.into(),
        pds: "https://pds.example".into(),
        scope: "atproto".into(),
    };
    let s = session.clone();
    harness
        .state
        .store
        .with_db(move |db| {
            db.execute(
                "INSERT INTO upstream_sessions (id, did, pds, issuer, scope, secrets, access_expires_at, created_at, refreshed_at)
                 VALUES (?1, ?2, ?3, 'https://pds.example', 'atproto', x'00', ?4, ?4, ?4)",
                rusqlite::params![s.id, s.did, s.pds, now()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    harness
        .state
        .authz
        .as_ref()
        .unwrap()
        .issue_code(&pending.id, &session)
        .await
        .unwrap()
}

async fn follow(url: &str) -> reqwest::Response {
    reqwest::Client::new().get(url).send().await.unwrap()
}

fn get_session(harness: &Harness) -> String {
    format!("{}/xrpc/com.atproto.server.getSession", harness.issuer)
}

struct Signed {
    harness: Harness,
    client: Arc<SignIn>,
    storage: Arc<MemoryStorage>,
    clock: Arc<ManualClock>,
    record: Record,
}

/// A full sign-in, ready to make requests.
async fn sign_in() -> Signed {
    let harness = start().await;
    let storage = Arc::new(MemoryStorage::new());
    let clock = Arc::new(ManualClock::new(START));
    let client = Arc::new(
        SignIn::new(&harness.issuer, storage.clone())
            .unwrap()
            .with_clock(clock.clone())
            .with_callback_timeout(Duration::from_secs(5)),
    );
    let (mut browser, task) = spawn_sign_in(client.clone());
    let authorize = browser.recv().await.expect("the client opened a URL");
    let code_url = issue_code(&harness, &authorize).await;
    assert_eq!(follow(&code_url).await.status(), 200);
    let signed = task.await.unwrap().unwrap();
    assert_eq!(signed.did, DID);
    let record = storage.load(ACCOUNT).unwrap().unwrap();
    Signed {
        harness,
        client,
        storage,
        clock,
        record,
    }
}

async fn with_timeout<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(20), future)
        .await
        .expect("the test timed out")
}

#[tokio::test]
async fn full_sign_in_then_get_session() {
    with_timeout(async {
        let harness = start().await;
        let storage = Arc::new(MemoryStorage::new());
        let clock = Arc::new(ManualClock::new(START));
        let client = Arc::new(
            SignIn::new(&harness.issuer, storage.clone())
                .unwrap()
                .with_clock(clock.clone())
                .with_callback_timeout(Duration::from_secs(5)),
        );
        assert_eq!(signin::CLIENT_ID, APP_CLIENT_ID);

        let (mut browser, task) = spawn_sign_in(client.clone());
        let authorize = browser.recv().await.expect("the client opened a URL");
        assert!(
            authorize
                .url
                .starts_with(&format!("{}/oauth/authorize?", harness.issuer)),
            "{}",
            authorize.url
        );
        assert!(
            authorize.redirect_uri.starts_with("http://127.0.0.1:")
                && authorize.redirect_uri.ends_with("/callback"),
            "{}",
            authorize.redirect_uri
        );

        let code_url = issue_code(&harness, &authorize).await;
        let page = follow(&code_url).await;
        assert_eq!(page.status(), 200);
        assert!(page.text().await.unwrap().contains("Signed in"));

        let signed = task.await.unwrap().unwrap();
        assert_eq!(signed.did, DID);
        assert_eq!(signed.server, harness.issuer);

        let record = storage.load(ACCOUNT).unwrap().unwrap();
        assert_eq!(record.did, DID);
        assert_eq!(record.server, harness.issuer);
        assert_eq!(record.access_expires_at, START + ACCESS_LIFETIME);
        assert!(!record.access_token.is_empty());
        assert!(!record.refresh_token.is_empty());

        // The authenticated helper: `getSession` answers the DID.
        let reply = client.request("GET", &get_session(&harness)).await.unwrap();
        assert_eq!(reply.status(), 200);
        let body: serde_json::Value = reply.json().unwrap();
        assert_eq!(body["did"], DID);

        // The first PAR carried no nonce: it was challenged and retried.
        let seen = harness.seen.lock().unwrap().clone();
        assert!(
            seen.iter()
                .any(|(path, status)| path == "/oauth/par" && *status == 400),
            "{seen:?}"
        );
        assert!(
            seen.iter()
                .any(|(path, status)| path == "/oauth/par" && *status == 201),
            "{seen:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn refresh_when_due_saves_the_rotated_token() {
    with_timeout(async {
        let signed = sign_in().await;
        let before = signed.record.clone();

        // Not yet due: a minute before expiry, a request uses the old token.
        signed.clock.advance(ACCESS_LIFETIME - 120);
        let reply = signed
            .client
            .request("GET", &get_session(&signed.harness))
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
        let unchanged = signed.storage.load(ACCOUNT).unwrap().unwrap();
        assert_eq!(unchanged.refresh_token, before.refresh_token);

        // Inside the refresh skew: the next request refreshes first.
        signed.clock.advance(90);
        let reply = signed
            .client
            .request("GET", &get_session(&signed.harness))
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
        let body: serde_json::Value = reply.json().unwrap();
        assert_eq!(body["did"], DID);

        let rotated = signed.storage.load(ACCOUNT).unwrap().unwrap();
        assert_ne!(rotated.refresh_token, before.refresh_token);
        assert_ne!(rotated.access_token, before.access_token);
        assert_eq!(
            rotated.access_expires_at,
            signed.clock.get() + ACCESS_LIFETIME
        );

        // One redemption and one refresh: the old refresh token was sent once.
        let seen = signed.harness.seen.lock().unwrap().clone();
        let token_oks = seen
            .iter()
            .filter(|(path, status)| path == "/oauth/token" && *status == 200)
            .count();
        assert_eq!(token_oks, 2, "{seen:?}");
    })
    .await;
}

#[tokio::test]
async fn a_reused_refresh_token_signs_in_again() {
    with_timeout(async {
        let signed = sign_in().await;
        let used = signed.record.clone();

        // Rotate once, so `used`'s refresh token is spent on the server.
        signed.clock.advance(ACCESS_LIFETIME);
        assert_eq!(
            signed
                .client
                .request("GET", &get_session(&signed.harness))
                .await
                .unwrap()
                .status(),
            200
        );

        // Put the spent token back, as restoring an old copy would.
        signed.storage.save(ACCOUNT, &used).unwrap();
        let second = Arc::new(
            SignIn::new(&signed.harness.issuer, signed.storage.clone())
                .unwrap()
                .with_clock(signed.clock.clone()),
        );
        assert!(second.restore(ACCOUNT).unwrap().is_some());

        let error = second
            .request("GET", &get_session(&signed.harness))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::SignInAgain), "{error:?}");
        assert!(!format!("{error:?}").contains(&used.refresh_token));
        assert!(!format!("{error}").contains(&used.refresh_token));
    })
    .await;
}

#[tokio::test]
async fn a_revoked_refresh_token_signs_in_again() {
    with_timeout(async {
        let signed = sign_in().await;
        let revoked = signed.record.clone();
        let reply = reqwest::Client::new()
            .post(format!("{}/oauth/revoke", signed.harness.issuer))
            .form(&[("token", revoked.refresh_token.as_str())])
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);

        signed.clock.advance(ACCESS_LIFETIME);
        let error = signed
            .client
            .request("GET", &get_session(&signed.harness))
            .await
            .unwrap_err();
        assert!(matches!(error, Error::SignInAgain), "{error:?}");
    })
    .await;
}

#[tokio::test]
async fn a_wrong_state_at_the_loopback_is_refused() {
    with_timeout(async {
        let harness = start().await;
        let storage = Arc::new(MemoryStorage::new());
        let clock = Arc::new(ManualClock::new(START));
        let client = Arc::new(
            SignIn::new(&harness.issuer, storage.clone())
                .unwrap()
                .with_clock(clock.clone())
                .with_callback_timeout(Duration::from_secs(5)),
        );
        let (mut browser, task) = spawn_sign_in(client);
        let authorize = browser.recv().await.expect("the client opened a URL");
        let code_url = issue_code(&harness, &authorize).await;
        let wrong = with_state(&code_url, "not-the-state");

        let page = follow(&wrong).await;
        assert_eq!(page.status(), 400);
        assert!(!page.text().await.unwrap().contains("Signed in"));

        let error = task.await.unwrap().unwrap_err();
        assert!(matches!(error, Error::StateMismatch), "{error:?}");
        assert!(storage.load(ACCOUNT).unwrap().is_none());
    })
    .await;
}

fn with_state(url: &str, state: &str) -> String {
    let mut url = reqwest::Url::parse(url).unwrap();
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    {
        let mut query = url.query_pairs_mut();
        query.clear();
        for (name, value) in pairs {
            if name == "state" {
                query.append_pair(&name, state);
            } else {
                query.append_pair(&name, &value);
            }
        }
    }
    url.to_string()
}

#[tokio::test]
async fn a_handle_that_cant_be_resolved_ends_the_sign_in_at_once() {
    with_timeout(async {
        let harness = start().await;
        let storage = Arc::new(MemoryStorage::new());
        // Long enough that only the server's redirect can end it in time.
        let client = Arc::new(
            SignIn::new(&harness.issuer, storage.clone())
                .unwrap()
                .with_callback_timeout(Duration::from_secs(300)),
        );
        let (sender, mut browser) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn({
            let client = client.clone();
            async move {
                client
                    // RFC 6761: `.invalid` never resolves.
                    .sign_in(ACCOUNT, "mistyped.invalid", move |authorize| {
                        sender.send(authorize.clone()).map_err(|_| Error::Browser)
                    })
                    .await
            }
        });
        let authorize: Authorize = browser.recv().await.expect("the client opened a URL");

        // The browser: the server can't start the PDS sign-in and sends it
        // back to the app's loopback with the reason.
        let page = follow(&authorize.url).await;
        assert_eq!(page.status(), 400);

        let error = task.await.unwrap().unwrap_err();
        match &error {
            Error::Refused(reason) => assert!(reason.contains("mistyped.invalid"), "{reason}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(storage.load(ACCOUNT).unwrap().is_none());
    })
    .await;
}
