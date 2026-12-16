//! Live updates against the real server, in process: the client keeps its
//! `/notices` websocket open, a `notifySpaceUpdate` POST becomes a notice, a
//! dropped connection reconnects, a revoked session ends the loop, and stopping
//! ends it too.
//!
//! The sign-in plays the browser the way `sign_in.rs` does. A TCP relay stands
//! in for the network in the reconnect test so the test can cut the websocket
//! without touching the server. In that case the server's public URL is the
//! relay, so DPoP proofs and the client's URL agree (the relay only forwards).

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use narwhal_server::authz::APP_CLIENT_ID;
use narwhal_server::upstream::{SessionInfo, now};
use narwhal_server::{AppState, Config, Store, router};
use signin::{
    Authorize, Error, ManualClock, MemoryStorage, Notice, NoticeOptions, SignIn, Storage,
};
use tokio::net::{TcpListener, TcpStream};

const DID: &str = "did:plc:testuser";
const ACCOUNT: &str = "someone.example";
const HANDLE: &str = "someone.example";
const START: i64 = 1_000_000;
const SPACE: &str = "at:space/did:plc:testuser/email.atmos.mailbox/primary";

struct Harness {
    issuer: String,
    addr: SocketAddr,
    state: AppState,
    relay: Option<Relay>,
    _server: tokio::task::JoinHandle<()>,
}

async fn start(through_relay: bool) -> Harness {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay = if through_relay {
        Some(Relay::start(addr).await)
    } else {
        None
    };
    // The server's public URL is what it validates DPoP proofs against. With a
    // relay, the public URL is the relay and the listener is what it forwards
    // to; otherwise they are the same.
    let issuer = match &relay {
        Some(relay) => format!("http://{}", relay.addr),
        None => format!("http://{addr}"),
    };
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: Some(issuer.clone()),
        data_dir: PathBuf::new(),
        dev: false,
        dns: vec![],
    };
    let state = AppState::new(config, Store::in_memory([11; 32]).unwrap()).unwrap();
    let app = router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Harness {
        issuer,
        addr,
        state,
        relay,
        _server: server,
    }
}

impl Harness {
    fn relay(&self) -> &Relay {
        self.relay.as_ref().expect("the harness has a relay")
    }
}

/// A TCP relay that can cut every live connection, to simulate a dropped
/// socket without stopping the server.
struct Relay {
    addr: SocketAddr,
    connections: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Relay {
    async fn start(target: SocketAddr) -> Relay {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connections: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> =
            Arc::new(Mutex::new(Vec::new()));
        let live = Arc::clone(&connections);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut inbound, _)) = listener.accept().await else {
                    break;
                };
                let live = Arc::clone(&live);
                let handle = tokio::spawn(async move {
                    if let Ok(mut outbound) = TcpStream::connect(target).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
                live.lock().unwrap().push(handle);
            }
        });
        Relay {
            addr,
            connections,
            task,
        }
    }

    fn drop_connections(&self) {
        for connection in self.connections.lock().unwrap().drain(..) {
            connection.abort();
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.drop_connections();
        self.task.abort();
    }
}

fn options() -> NoticeOptions {
    NoticeOptions {
        ping_interval: Duration::from_millis(100),
        backoff_start: Duration::from_millis(10),
        backoff_max: Duration::from_millis(50),
        reset_after: Duration::from_secs(10),
        connect_timeout: Duration::from_secs(2),
    }
}

/// A full sign-in through the harness's public URL, returning the client.
async fn sign_in(harness: &Harness) -> (Arc<SignIn>, signin::Record) {
    let storage = Arc::new(MemoryStorage::new());
    let clock = Arc::new(ManualClock::new(START));
    let client = Arc::new(
        SignIn::new(&harness.issuer, storage.clone())
            .unwrap()
            .with_clock(clock)
            .with_callback_timeout(Duration::from_secs(5)),
    );
    let (sender, mut browser) = tokio::sync::mpsc::unbounded_channel();
    let signing = Arc::clone(&client);
    let task = tokio::spawn(async move {
        signing
            .sign_in(ACCOUNT, HANDLE, move |authorize| {
                sender.send(authorize.clone()).map_err(|_| Error::Browser)
            })
            .await
    });
    let authorize = browser.recv().await.expect("the client opened a URL");
    let code_url = issue_code(harness, &authorize).await;
    let page = follow(&code_url).await;
    assert_eq!(page.status(), 200);
    assert!(page.text().await.unwrap().contains("Signed in"));
    let signed = task.await.unwrap().unwrap();
    assert_eq!(signed.did, DID);
    let record = storage.load(ACCOUNT).unwrap().unwrap();
    (client, record)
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
    let session = SessionInfo {
        id: format!("session-{}", pending.id),
        did: DID.into(),
        pds: "https://pds.example".into(),
        scope: "atproto".into(),
    };
    let stored = session.clone();
    harness
        .state
        .store
        .with_db(move |db| {
            db.execute(
                "INSERT INTO upstream_sessions (id, did, pds, issuer, scope, secrets, access_expires_at, created_at, refreshed_at)
                 VALUES (?1, ?2, ?3, 'https://pds.example', 'atproto', x'00', ?4, ?4, ?4)",
                rusqlite::params![stored.id, stored.did, stored.pds, now()],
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

async fn wait_connections(state: &AppState, did: &str, want: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while state.notices.connection_count(did) != want {
        assert!(
            tokio::time::Instant::now() < deadline,
            "connections for {did} did not reach {want}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn update(space: &str, token: &str, rev: &str) -> serde_json::Value {
    serde_json::json!({
        "space": space,
        "token": token,
        "update": {
            "$type": "com.atproto.space.defs#repoWrite",
            "repo": DID,
            "repoRev": "3kaaaaaaaaaa2",
            "data": {"$bytes": ""},
            "spaceRev": rev,
        }
    })
}

async fn notify(addr: SocketAddr, body: &serde_json::Value) -> u16 {
    reqwest::Client::new()
        .post(format!(
            "http://{addr}/xrpc/com.atproto.space.notifySpaceUpdate"
        ))
        .json(body)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn with_timeout<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(20), future)
        .await
        .expect("the test timed out")
}

#[tokio::test]
async fn a_notice_arrives_over_the_socket() {
    with_timeout(async {
        let harness = start(false).await;
        let token = harness.state.store.add_notify_token(DID, SPACE).unwrap();
        let (client, _) = sign_in(&harness).await;

        let mut notices = client.notices_with(options()).unwrap();
        assert_eq!(
            notices.next().await.unwrap().unwrap(),
            Notice::Connected,
            "the first event says to catch up"
        );
        wait_connections(&harness.state, DID, 1).await;

        assert_eq!(
            notify(harness.addr, &update(SPACE, &token, "rev-1")).await,
            200
        );
        match notices.next().await.unwrap().unwrap() {
            Notice::Space { space, rev } => {
                assert_eq!(space, SPACE);
                assert_eq!(rev, "rev-1");
            }
            other => panic!("expected a space notice, got {other:?}"),
        }
        notices.stop();
    })
    .await;
}

#[tokio::test]
async fn a_dropped_connection_reconnects_and_says_so() {
    with_timeout(async {
        let harness = start(true).await;
        let (client, _) = sign_in(&harness).await;

        let mut notices = client.notices_with(options()).unwrap();
        assert_eq!(notices.next().await.unwrap().unwrap(), Notice::Connected);
        wait_connections(&harness.state, DID, 1).await;

        harness.relay().drop_connections();

        assert_eq!(
            notices.next().await.unwrap().unwrap(),
            Notice::Disconnected,
            "a drop says so before reconnecting"
        );
        assert_eq!(
            notices.next().await.unwrap().unwrap(),
            Notice::Connected,
            "a reconnect emits connected again, so the caller catches up"
        );
        notices.stop();
    })
    .await;
}

#[tokio::test]
async fn a_revoked_session_ends_with_sign_in_again() {
    with_timeout(async {
        let harness = start(false).await;
        let (client, record) = sign_in(&harness).await;

        let reply = reqwest::Client::new()
            .post(format!("{}/oauth/revoke", harness.issuer))
            .form(&[("token", record.refresh_token.as_str())])
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);

        let mut notices = client.notices_with(options()).unwrap();
        let error = notices
            .next()
            .await
            .expect("the loop ended with an event")
            .expect_err("the session is over");
        assert!(matches!(error, Error::SignInAgain), "{error:?}");
        assert!(!format!("{error:?}").contains(&record.refresh_token));
        assert!(!format!("{error}").contains(&record.refresh_token));
        assert!(notices.next().await.is_none(), "the loop has ended");
    })
    .await;
}

#[tokio::test]
async fn stop_ends_the_loop() {
    with_timeout(async {
        let harness = start(false).await;
        let (client, _) = sign_in(&harness).await;

        let mut notices = client.notices_with(options()).unwrap();
        assert_eq!(notices.next().await.unwrap().unwrap(), Notice::Connected);
        notices.stop();
        assert!(notices.next().await.is_none(), "stop closes the events");
    })
    .await;
}
