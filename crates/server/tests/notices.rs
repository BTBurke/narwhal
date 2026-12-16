//! Live updates end to end: an authenticated app keeps a websocket open, a
//! space host posts `notifySpaceUpdate`, and only that user's sockets get the
//! notice. The router runs on a real local listener because a websocket needs
//! one.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use atproto_identity::key::{KeyData, KeyType, generate_key};
use atproto_oauth::dpop::dpop_with_nonce;
use atproto_oauth::reqwest::{Client, Url};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use futures_util::StreamExt as _;
use http_body_util::BodyExt as _;
use narwhal_server::upstream::{SessionInfo, now};
use narwhal_server::{AppState, Config, Store, router};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tower::ServiceExt as _;

const ISSUER: &str = "https://mail.example.com";
const REDIRECT: &str = "http://127.0.0.1:53682/callback";
const DID: &str = "did:plc:testuser";
const OTHER: &str = "did:plc:other";
const SPACE: &str = "at:space/did:plc:testuser/email.atmos.mailbox/primary";

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn state() -> AppState {
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: Some(ISSUER.into()),
        data_dir: PathBuf::new(),
        dev: false,
        dns: vec![],
    };
    AppState::new(config, Store::in_memory([9; 32]).unwrap()).unwrap()
}

fn form(pairs: &[(&str, &str)]) -> String {
    Url::parse_with_params("x:", pairs)
        .unwrap()
        .query()
        .unwrap_or("")
        .to_owned()
}

struct Reply {
    status: StatusCode,
    body: serde_json::Value,
}

async fn send(state: &AppState, request: Request<Body>) -> Reply {
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::String(
        String::from_utf8_lossy(&bytes).into(),
    ));
    Reply { status, body }
}

fn proof(state: &AppState, key: &KeyData, method: &str, path: &str, token: Option<&str>) -> String {
    let nonce = state.authz.as_ref().unwrap().nonce();
    dpop_with_nonce(key, method, &format!("{ISSUER}{path}"), token, &nonce)
        .unwrap()
        .0
}

async fn post(state: &AppState, path: &str, key: &KeyData, body: String) -> Reply {
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("DPoP", proof(state, key, "POST", path, None))
        .body(Body::from(body))
        .unwrap();
    send(state, request).await
}

/// Signed in as `did`: an access token, and the key it is bound to.
async fn signed_in(state: &AppState, did: &str) -> (KeyData, String) {
    let key = generate_key(KeyType::P256Private).unwrap();
    let (verifier, challenge) = atproto_oauth::pkce::generate();

    let pushed = post(
        state,
        "/oauth/par",
        &key,
        form(&[
            ("client_id", "atmosphere-mail-desktop"),
            ("response_type", "code"),
            ("redirect_uri", REDIRECT),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("scope", "atproto"),
            ("state", "app-state"),
            ("login_hint", "someone.example"),
        ]),
    )
    .await;
    assert_eq!(pushed.status, StatusCode::CREATED, "{}", pushed.body);
    let request_uri = pushed.body["request_uri"].as_str().unwrap().to_owned();
    let authz = state.authz.as_ref().unwrap();
    let pending = authz
        .pending("atmosphere-mail-desktop", &request_uri)
        .await
        .unwrap();

    let session = SessionInfo {
        id: format!("session-{}", pending.id),
        did: did.into(),
        pds: "https://pds.example".into(),
        scope: "atproto".into(),
    };
    let stored = session.clone();
    state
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
    let url = Url::parse(&authz.issue_code(&pending.id, &session).await.unwrap()).unwrap();
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();

    let tokens = post(
        state,
        "/oauth/token",
        &key,
        form(&[
            ("grant_type", "authorization_code"),
            ("client_id", "atmosphere-mail-desktop"),
            ("code", &query["code"]),
            ("code_verifier", &verifier),
            ("redirect_uri", REDIRECT),
        ]),
    )
    .await;
    assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
    (
        key,
        tokens.body["access_token"].as_str().unwrap().to_owned(),
    )
}

async fn listen(state: AppState) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, router(state)).await.unwrap();
    });
    (addr, server)
}

async fn connect(state: &AppState, addr: SocketAddr, key: &KeyData, access: &str) -> Socket {
    let mut request = format!("ws://{addr}/notices")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        header::AUTHORIZATION,
        format!("DPoP {access}").parse().unwrap(),
    );
    request.headers_mut().insert(
        "dpop",
        proof(state, key, "GET", "/notices", Some(access))
            .parse()
            .unwrap(),
    );
    let (socket, response) = connect_async(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    socket
}

async fn wait_connections(state: &AppState, did: &str, want: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while state.notices.connection_count(did) != want {
        assert!(
            tokio::time::Instant::now() < deadline,
            "connections for {did} did not reach {want}"
        );
        sleep(Duration::from_millis(5)).await;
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

async fn notify(addr: SocketAddr, body: &serde_json::Value) -> (u16, serde_json::Value) {
    let response = Client::new()
        .post(format!(
            "http://{addr}/xrpc/com.atproto.space.notifySpaceUpdate"
        ))
        .json(body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    (
        status,
        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
    )
}

async fn next_text(socket: &mut Socket) -> String {
    let message = timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("a notice arrived")
        .expect("the socket is open")
        .expect("the socket did not error");
    match message {
        WsMessage::Text(text) => text.to_string(),
        other => panic!("expected a text notice, got {other:?}"),
    }
}

#[tokio::test]
async fn a_notice_reaches_only_the_tokens_did() {
    let state = state();
    let token = state.store.add_notify_token(DID, SPACE).unwrap();
    let (addr, server) = listen(state.clone()).await;

    let (key, access) = signed_in(&state, DID).await;
    let (other_key, other_access) = signed_in(&state, OTHER).await;
    let mut socket = connect(&state, addr, &key, &access).await;
    let mut other = connect(&state, addr, &other_key, &other_access).await;
    wait_connections(&state, DID, 1).await;
    wait_connections(&state, OTHER, 1).await;

    let (status, _) = notify(addr, &update(SPACE, &token, "rev-1")).await;
    assert_eq!(status, 200);
    let notice: serde_json::Value = serde_json::from_str(&next_text(&mut socket).await).unwrap();
    assert_eq!(
        notice,
        serde_json::json!({"type": "space", "space": SPACE, "rev": "rev-1"})
    );
    assert!(
        timeout(Duration::from_millis(300), other.next())
            .await
            .is_err(),
        "another did's socket must not get the notice"
    );

    socket.close(None).await.unwrap();
    server.abort();
}

#[tokio::test]
async fn an_unknown_or_missing_token_is_refused() {
    let state = state();
    let (addr, server) = listen(state.clone()).await;

    let (status, body) = notify(addr, &update(SPACE, "not-a-token", "rev-1")).await;
    assert_eq!(status, 401);
    assert!(body["error"].is_string(), "{body}");

    let (status, body) = notify(
        addr,
        &serde_json::json!({
            "space": SPACE,
            "update": {"spaceRev": "rev-1"},
        }),
    )
    .await;
    assert_eq!(status, 401);
    assert!(body["error"].is_string(), "{body}");

    server.abort();
}

#[tokio::test]
async fn a_space_mismatch_is_refused() {
    let state = state();
    let token = state.store.add_notify_token(DID, SPACE).unwrap();
    let (addr, server) = listen(state.clone()).await;

    let (status, body) = notify(
        addr,
        &update(
            "at:space/did:plc:other/email.atmos.mailbox/primary",
            &token,
            "rev-1",
        ),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"], "InvalidRequest");

    server.abort();
}

#[tokio::test]
async fn no_connected_device_is_still_ok() {
    let state = state();
    let token = state.store.add_notify_token(DID, SPACE).unwrap();
    let (addr, server) = listen(state.clone()).await;

    let (status, _) = notify(addr, &update(SPACE, &token, "rev-1")).await;
    assert_eq!(status, 200);

    server.abort();
}

#[tokio::test]
async fn a_closed_connection_leaves_the_registry() {
    let state = state();
    let (addr, server) = listen(state.clone()).await;
    let (key, access) = signed_in(&state, DID).await;
    let mut socket = connect(&state, addr, &key, &access).await;
    wait_connections(&state, DID, 1).await;

    socket.close(None).await.unwrap();
    wait_connections(&state, DID, 0).await;

    server.abort();
}

#[tokio::test]
async fn a_deleted_space_is_answered_and_passed_on_without_a_revision() {
    let state = state();
    let token = state.store.add_notify_token(DID, SPACE).unwrap();
    let (addr, server) = listen(state.clone()).await;
    let (key, access) = signed_in(&state, DID).await;
    let mut socket = connect(&state, addr, &key, &access).await;
    wait_connections(&state, DID, 1).await;

    let (status, body) = notify(
        addr,
        &serde_json::json!({
            "space": SPACE,
            "token": token,
            "update": {"$type": "com.atproto.space.notifySpaceUpdate#spaceDeleted"},
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let notice: serde_json::Value = serde_json::from_str(&next_text(&mut socket).await).unwrap();
    assert_eq!(
        notice,
        serde_json::json!({"type": "spaceDeleted", "space": SPACE})
    );

    socket.close(None).await.unwrap();
    server.abort();
}

#[tokio::test]
async fn a_write_without_a_revision_is_refused_and_an_unknown_kind_ignored() {
    let state = state();
    let token = state.store.add_notify_token(DID, SPACE).unwrap();
    let (addr, server) = listen(state.clone()).await;

    let mut write = update(SPACE, &token, "rev-1");
    write["update"].as_object_mut().unwrap().remove("spaceRev");
    let (status, body) = notify(addr, &write).await;
    assert_eq!(status, 400);
    assert_eq!(body["error"], "InvalidRequest");

    let (status, body) = notify(
        addr,
        &serde_json::json!({
            "space": SPACE,
            "token": token,
            "update": {"$type": "com.atproto.space.notifySpaceUpdate#somethingNew"},
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    server.abort();
}
