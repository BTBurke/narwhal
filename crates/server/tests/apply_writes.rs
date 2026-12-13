//! `POST /xrpc/com.atproto.space.applyWrites`: the device-authenticated proxy
//! to the user's PDS (`docs/signing-in.md`, "Reading a space"; `docs/comail.md`,
//! "Writing").

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use atproto_identity::key::{KeyType, generate_key, to_public};
use atproto_oauth::dpop::dpop_with_nonce;
use atproto_oauth::jwk::{generate as generate_jwk, thumbprint};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use http_body_util::BodyExt as _;
use narwhal_server::keys::Sealer;
use narwhal_server::upstream::{now, sha256_hex};
use narwhal_server::{AppState, Config, Store, router};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const ISSUER: &str = "https://mail.example.com";
const DID: &str = "did:plc:testuser";
const SESSION: &str = "session-1";
const ACCESS: &str = "device-access-token";

fn state() -> AppState {
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: Some(ISSUER.into()),
        data_dir: PathBuf::new(),
        dev: false,
        dns: vec![],
    };
    AppState::new(config, Store::in_memory([11; 32]).unwrap()).unwrap()
}

// --- a mock PDS -----------------------------------------------------------

#[derive(Clone, Default)]
struct MockPds(Arc<Mutex<PdsState>>);

#[derive(Default)]
struct PdsState {
    /// Each received body, with whether it carried a DPoP authorization.
    requests: Vec<(Vec<u8>, bool)>,
    status: u16,
    body: String,
}

impl MockPds {
    fn answer(&self, status: u16, body: &str) {
        let mut state = self.0.lock().unwrap();
        state.status = status;
        state.body = body.to_owned();
    }

    fn requests(&self) -> Vec<(Vec<u8>, bool)> {
        self.0.lock().unwrap().requests.clone()
    }
}

async fn pds_apply_writes(
    axum::extract::State(pds): axum::extract::State<MockPds>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let authorized = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("DPoP "));
    let (status, answer) = {
        let mut state = pds.0.lock().unwrap();
        state.requests.push((body.to_vec(), authorized));
        let status = if state.status == 0 { 200 } else { state.status };
        (status, state.body.clone())
    };
    (
        StatusCode::from_u16(status).unwrap(),
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        answer,
    )
        .into_response()
}

// --- a signed-in device with an upstream session --------------------------

/// Store a session, a grant and an access token bound to `key`, so the route
/// authenticates the way it does after a real sign-in.
async fn signed_in(state: &AppState, pds: &str, key: &atproto_identity::key::KeyData) {
    let jwk = generate_jwk(&to_public(key).unwrap()).unwrap();
    let jkt = thumbprint(&jwk).unwrap();
    let secrets = json!({
        "dpop_key": key.to_string(),
        "access_token": ACCESS,
        "refresh_token": "refresh",
    });
    let sealed = Sealer::new(state.store.secret())
        .seal(
            &format!("upstream-session:{SESSION}"),
            &serde_json::to_vec(&secrets).unwrap(),
        )
        .unwrap();
    let hash = sha256_hex(ACCESS);
    let expires = now() + 3600;
    let pds = pds.to_owned();
    state
        .store
        .with_db(move |db| {
            db.execute(
                "INSERT INTO upstream_sessions (id, did, pds, issuer, scope, secrets, access_expires_at, created_at, refreshed_at)
                 VALUES (?1, ?2, ?3, 'https://pds.example', 'atproto', ?4, ?5, ?5, ?5)",
                rusqlite::params![SESSION, DID, pds, sealed, expires],
            )?;
            db.execute(
                "INSERT INTO grants (id, did, session_id, dpop_jkt, scope, created_at, last_used_at)
                 VALUES ('grant-1', ?1, ?2, ?3, 'atproto', ?4, ?4)",
                rusqlite::params![DID, SESSION, jkt, now()],
            )?;
            db.execute(
                "INSERT INTO grant_tokens (hash, grant_id, kind, expires_at)
                 VALUES (?1, 'grant-1', 'access', ?2)",
                rusqlite::params![hash, expires],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

fn proof(state: &AppState, key: &atproto_identity::key::KeyData) -> String {
    let nonce = state.authz.as_ref().unwrap().nonce();
    dpop_with_nonce(
        key,
        "POST",
        &format!("{ISSUER}/xrpc/com.atproto.space.applyWrites"),
        Some(ACCESS),
        &nonce,
    )
    .unwrap()
    .0
}

async fn post_writes(
    state: &AppState,
    key: Option<&atproto_identity::key::KeyData>,
    body: &[u8],
) -> (StatusCode, Vec<u8>) {
    let mut request = Request::post("/xrpc/com.atproto.space.applyWrites")
        .header("content-type", "application/json");
    if let Some(key) = key {
        request = request
            .header("authorization", format!("DPoP {ACCESS}"))
            .header("dpop", proof(state, key));
    }
    let response = router(state.clone())
        .oneshot(request.body(Body::from(body.to_vec())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, body)
}

fn mailbox_body() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "space": comail::mailbox_space(DID),
        "repo": DID,
        "validate": false,
        "writes": [{
            "$type": "com.atproto.space.applyWrites#create",
            "collection": "email.atmos.messageStateRevision",
            "rkey": "state-test",
            "value": { "some": "record" },
        }],
    }))
    .unwrap()
}

async fn mock_pds() -> (String, MockPds) {
    let pds = MockPds::default();
    let app = Router::new()
        .route(
            "/xrpc/com.atproto.space.applyWrites",
            post(pds_apply_writes),
        )
        .with_state(pds.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), pds)
}

// --- tests ----------------------------------------------------------------

#[tokio::test]
async fn a_batch_is_forwarded_unchanged() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (pds, mock) = mock_pds().await;
    signed_in(&state, &pds, &key).await;
    mock.answer(200, r#"{"ok":true}"#);

    let body = mailbox_body();
    let (status, answer) = post_writes(&state, Some(&key), &body).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&answer)
    );
    assert_eq!(answer, br#"{"ok":true}"#);

    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, body, "the body is forwarded byte for byte");
    assert!(requests[0].1, "the PDS saw the DPoP-bound token");
}

#[tokio::test]
async fn another_space_or_repo_is_refused() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (pds, mock) = mock_pds().await;
    signed_in(&state, &pds, &key).await;
    mock.answer(200, "{}");

    let mut wrong_space: Value = serde_json::from_slice(&mailbox_body()).unwrap();
    wrong_space["space"] = json!("at:space/did:plc:someone/email.atmos.mailbox/primary");
    let (status, answer) = post_writes(
        &state,
        Some(&key),
        &serde_json::to_vec(&wrong_space).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let error: Value = serde_json::from_slice(&answer).unwrap();
    assert_eq!(error["error"], "Forbidden");

    let mut wrong_repo: Value = serde_json::from_slice(&mailbox_body()).unwrap();
    wrong_repo["repo"] = json!("did:plc:someone");
    let (status, _) = post_writes(
        &state,
        Some(&key),
        &serde_json::to_vec(&wrong_repo).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    assert!(mock.requests().is_empty(), "nothing reached the PDS");
}

#[tokio::test]
async fn a_pds_400_is_relayed_as_a_400() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (pds, mock) = mock_pds().await;
    signed_in(&state, &pds, &key).await;
    mock.answer(400, r#"{"error":"InvalidRequest"}"#);

    let (status, answer) = post_writes(&state, Some(&key), &mailbox_body()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer, br#"{"error":"InvalidRequest"}"#);
}

#[tokio::test]
async fn no_device_auth_is_refused() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (pds, mock) = mock_pds().await;
    signed_in(&state, &pds, &key).await;

    let (status, _) = post_writes(&state, None, &mailbox_body()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(mock.requests().is_empty(), "nothing reached the PDS");
}

#[tokio::test]
async fn a_body_over_one_mib_is_refused() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (pds, mock) = mock_pds().await;
    signed_in(&state, &pds, &key).await;

    let big = vec![b' '; 1024 * 1024 + 1];
    let (status, _) = post_writes(&state, Some(&key), &big).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(mock.requests().is_empty(), "nothing reached the PDS");
}
