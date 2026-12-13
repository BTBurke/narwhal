//! The app signing in to our server, end to end except the PDS step, which
//! is simulated by an upstream session and `Authz::issue_code` (what the real
//! callback does after the PDS sign-in succeeds).

use std::path::PathBuf;

use atproto_identity::key::{KeyData, KeyType, generate_key};
use atproto_oauth::dpop::dpop_with_nonce;
use atproto_oauth::reqwest::Url;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt as _;
use narwhal_server::upstream::{SessionInfo, now};
use narwhal_server::{AppState, Config, Store, router};
use tower::ServiceExt as _;

const ISSUER: &str = "https://mail.example.com";
const REDIRECT: &str = "http://127.0.0.1:53682/callback";
const DID: &str = "did:plc:testuser";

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
    nonce: Option<String>,
}

async fn send(state: &AppState, request: Request<Body>) -> Reply {
    let response = router(state.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let nonce = response
        .headers()
        .get("DPoP-Nonce")
        .map(|v| v.to_str().unwrap().to_owned());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::String(
        String::from_utf8_lossy(&bytes).into(),
    ));
    Reply {
        status,
        body,
        nonce,
    }
}

fn proof(state: &AppState, key: &KeyData, method: &str, path: &str, token: Option<&str>) -> String {
    let nonce = state.authz.as_ref().unwrap().nonce();
    dpop_with_nonce(key, method, &format!("{ISSUER}{path}"), token, &nonce)
        .unwrap()
        .0
}

async fn post(state: &AppState, path: &str, key: Option<&KeyData>, body: String) -> Reply {
    let mut request =
        Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(key) = key {
        request = request.header("DPoP", proof(state, key, "POST", path, None));
    }
    send(state, request.body(Body::from(body)).unwrap()).await
}

/// A PKCE verifier and its S256 challenge.
fn pkce() -> (String, String) {
    atproto_oauth::pkce::generate()
}

async fn push(state: &AppState, key: &KeyData, challenge: &str) -> Reply {
    post(
        state,
        "/oauth/par",
        Some(key),
        form(&[
            ("client_id", "atmosphere-mail-desktop"),
            ("response_type", "code"),
            ("redirect_uri", REDIRECT),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
            ("scope", "atproto"),
            ("state", "app-state"),
            ("login_hint", "someone.example"),
        ]),
    )
    .await
}

/// Push, then act out the PDS sign-in: returns the code the app receives.
async fn code_for(state: &AppState, key: &KeyData, challenge: &str) -> String {
    let reply = push(state, key, challenge).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let request_uri = reply.body["request_uri"].as_str().unwrap().to_owned();
    let authz = state.authz.as_ref().unwrap();
    let pending = authz
        .pending("atmosphere-mail-desktop", &request_uri)
        .await
        .unwrap();
    assert_eq!(pending.login_hint.as_deref(), Some("someone.example"));

    let session = SessionInfo {
        id: format!("session-{}", pending.id),
        did: DID.into(),
        pds: "https://pds.example".into(),
        scope: "atproto".into(),
    };
    let s = session.clone();
    state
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
    let url = Url::parse(&authz.issue_code(&pending.id, &session).await.unwrap()).unwrap();
    assert_eq!(&url.as_str()[..REDIRECT.len()], REDIRECT);
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["iss"], ISSUER);
    assert_eq!(query["state"], "app-state");
    query["code"].clone()
}

async fn redeem(state: &AppState, key: &KeyData, code: &str, verifier: &str) -> Reply {
    post(
        state,
        "/oauth/token",
        Some(key),
        form(&[
            ("grant_type", "authorization_code"),
            ("client_id", "atmosphere-mail-desktop"),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", REDIRECT),
        ]),
    )
    .await
}

async fn refresh(state: &AppState, key: &KeyData, token: &str) -> Reply {
    post(
        state,
        "/oauth/token",
        Some(key),
        form(&[
            ("grant_type", "refresh_token"),
            ("client_id", "atmosphere-mail-desktop"),
            ("refresh_token", token),
        ]),
    )
    .await
}

async fn who_am_i(state: &AppState, key: &KeyData, access: &str) -> Reply {
    let path = "/xrpc/com.atproto.server.getSession";
    let request = Request::get(path)
        .header("Authorization", format!("DPoP {access}"))
        .header("DPoP", proof(state, key, "GET", path, Some(access)))
        .body(Body::empty())
        .unwrap();
    send(state, request).await
}

#[tokio::test]
async fn metadata_describes_this_server() {
    let state = state();
    let reply = send(
        &state,
        Request::get("/.well-known/oauth-authorization-server")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["issuer"], ISSUER);
    assert_eq!(reply.body["require_pushed_authorization_requests"], true);
    assert_eq!(
        reply.body["token_endpoint"],
        format!("{ISSUER}/oauth/token")
    );
    assert!(reply.nonce.is_some(), "every response carries a DPoP nonce");
}

#[tokio::test]
async fn full_sign_in_then_refresh() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (verifier, challenge) = pkce();
    let code = code_for(&state, &key, &challenge).await;

    let tokens = redeem(&state, &key, &code, &verifier).await;
    assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
    assert_eq!(tokens.body["token_type"], "DPoP");
    assert_eq!(tokens.body["sub"], DID);
    let access = tokens.body["access_token"].as_str().unwrap();
    let refresh_token = tokens.body["refresh_token"].as_str().unwrap();

    let me = who_am_i(&state, &key, access).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    assert_eq!(me.body["did"], DID);

    // The code is gone after one use.
    let again = redeem(&state, &key, &code, &verifier).await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    assert_eq!(again.body["error"], "invalid_grant");

    // Refresh rotates.
    let renewed = refresh(&state, &key, refresh_token).await;
    assert_eq!(renewed.status, StatusCode::OK, "{}", renewed.body);
    let new_access = renewed.body["access_token"].as_str().unwrap().to_owned();
    assert_ne!(renewed.body["refresh_token"], tokens.body["refresh_token"]);
    assert_eq!(
        who_am_i(&state, &key, &new_access).await.status,
        StatusCode::OK
    );

    // The old refresh token coming back means it leaked: the grant ends.
    let replay = refresh(&state, &key, refresh_token).await;
    assert_eq!(replay.body["error"], "invalid_grant");
    let after = who_am_i(&state, &key, &new_access).await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn code_needs_the_verifier_and_the_pushing_key() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (verifier, challenge) = pkce();

    let code = code_for(&state, &key, &challenge).await;
    let wrong = redeem(
        &state,
        &key,
        &code,
        "not-the-verifier-not-the-verifier-not-the-verifier",
    )
    .await;
    assert_eq!(wrong.body["error"], "invalid_grant");

    let code = code_for(&state, &key, &challenge).await;
    let other_key = generate_key(KeyType::P256Private).unwrap();
    let stolen = redeem(&state, &other_key, &code, &verifier).await;
    assert_eq!(stolen.body["error"], "invalid_dpop_proof");
}

#[tokio::test]
async fn tokens_are_bound_to_the_key() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (verifier, challenge) = pkce();
    let code = code_for(&state, &key, &challenge).await;
    let tokens = redeem(&state, &key, &code, &verifier).await;
    let access = tokens.body["access_token"].as_str().unwrap();
    let other_key = generate_key(KeyType::P256Private).unwrap();
    let reply = who_am_i(&state, &other_key, access).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let refresh_token = tokens.body["refresh_token"].as_str().unwrap();
    assert_eq!(
        refresh(&state, &other_key, refresh_token).await.body["error"],
        "invalid_dpop_proof"
    );
}

#[tokio::test]
async fn proofs_need_the_nonce_and_are_single_use() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (_, challenge) = pkce();
    let body = form(&[
        ("client_id", "atmosphere-mail-desktop"),
        ("response_type", "code"),
        ("redirect_uri", REDIRECT),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("login_hint", "someone.example"),
    ]);
    // No nonce: told which one to use.
    let (no_nonce, _, _) =
        atproto_oauth::dpop::auth_dpop(&key, "POST", &format!("{ISSUER}/oauth/par")).unwrap();
    let request = Request::post("/oauth/par")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("DPoP", no_nonce)
        .body(Body::from(body.clone()))
        .unwrap();
    let reply = send(&state, request).await;
    assert_eq!(reply.body["error"], "use_dpop_nonce");
    assert_eq!(
        reply.nonce.as_deref(),
        Some(state.authz.as_ref().unwrap().nonce().as_str())
    );

    // The same proof twice: the second is a replay.
    let proof = proof(&state, &key, "POST", "/oauth/par", None);
    let make = || {
        Request::post("/oauth/par")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("DPoP", proof.clone())
            .body(Body::from(body.clone()))
            .unwrap()
    };
    assert_eq!(send(&state, make()).await.status, StatusCode::CREATED);
    assert_eq!(
        send(&state, make()).await.body["error"],
        "invalid_dpop_proof"
    );
}

#[tokio::test]
async fn only_our_app_and_loopback_redirects() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (_, challenge) = pkce();
    let push_with = |client: &'static str, redirect: &'static str| {
        let state = state.clone();
        let key = key.clone();
        let challenge = challenge.clone();
        async move {
            post(
                &state,
                "/oauth/par",
                Some(&key),
                form(&[
                    ("client_id", client),
                    ("response_type", "code"),
                    ("redirect_uri", redirect),
                    ("code_challenge", &challenge),
                    ("code_challenge_method", "S256"),
                ]),
            )
            .await
        }
    };
    assert_eq!(
        push_with("someone-else", REDIRECT).await.body["error"],
        "invalid_client"
    );
    assert_eq!(
        push_with("atmosphere-mail-desktop", "https://evil.example/callback")
            .await
            .body["error"],
        "invalid_request"
    );
    assert_eq!(
        push_with("atmosphere-mail-desktop", "http://localhost:1/callback")
            .await
            .body["error"],
        "invalid_request"
    );
}

#[tokio::test]
async fn authorize_needs_a_live_request_with_a_handle() {
    let state = state();
    let unknown = send(
        &state,
        Request::get("/oauth/authorize?client_id=atmosphere-mail-desktop&request_uri=urn:ietf:params:oauth:request_uri:nope")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);

    let key = generate_key(KeyType::P256Private).unwrap();
    let (_, challenge) = pkce();
    let reply = post(
        &state,
        "/oauth/par",
        Some(&key),
        form(&[
            ("client_id", "atmosphere-mail-desktop"),
            ("response_type", "code"),
            ("redirect_uri", REDIRECT),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]),
    )
    .await;
    let uri = reply.body["request_uri"].as_str().unwrap();
    let no_hint = send(
        &state,
        Request::get(format!(
            "/oauth/authorize?{}",
            form(&[
                ("client_id", "atmosphere-mail-desktop"),
                ("request_uri", uri)
            ])
        ))
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(no_hint.status, StatusCode::BAD_REQUEST);
    assert!(no_hint.body.as_str().unwrap().contains("login_hint"));
}

#[tokio::test]
async fn a_handle_that_cant_be_resolved_goes_back_to_the_app() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (_, challenge) = pkce();
    let reply = post(
        &state,
        "/oauth/par",
        Some(&key),
        form(&[
            ("client_id", "atmosphere-mail-desktop"),
            ("response_type", "code"),
            ("redirect_uri", REDIRECT),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", "app-state"),
            // RFC 6761: `.invalid` never resolves.
            ("login_hint", "mistyped.invalid"),
        ]),
    )
    .await;
    let uri = reply.body["request_uri"].as_str().unwrap();
    let request = Request::get(format!(
        "/oauth/authorize?{}",
        form(&[
            ("client_id", "atmosphere-mail-desktop"),
            ("request_uri", uri)
        ])
    ))
    .body(Body::empty())
    .unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        router(state.clone()).oneshot(request),
    )
    .await
    .expect("authorize answers")
    .unwrap();

    // Not an error page the app never sees: a redirect to its loopback.
    assert!(response.status().is_redirection(), "{}", response.status());
    let location = response.headers()["location"].to_str().unwrap();
    let url = url::Url::parse(location).unwrap();
    assert_eq!(
        format!(
            "{}://{}{}",
            url.scheme(),
            url.host_str().unwrap(),
            url.path()
        ),
        "http://127.0.0.1/callback"
    );
    assert_eq!(url.port(), Some(53682));
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["error"], "invalid_request");
    assert_eq!(query["state"], "app-state");
    assert!(query["error_description"].contains("mistyped.invalid"));
}

async fn delegation(state: &AppState, key: &KeyData, access: &str, space: &str) -> Reply {
    let path = "/xrpc/com.atproto.space.getDelegationToken";
    let request = Request::get(format!("{path}?{}", form(&[("space", space)])))
        .header("Authorization", format!("DPoP {access}"))
        .header("DPoP", proof(state, key, "GET", path, Some(access)))
        .body(Body::empty())
        .unwrap();
    send(state, request).await
}

#[tokio::test]
async fn delegation_tokens_only_for_the_users_own_mailbox() {
    let state = state();
    let key = generate_key(KeyType::P256Private).unwrap();
    let (verifier, challenge) = pkce();
    let code = code_for(&state, &key, &challenge).await;
    let tokens = redeem(&state, &key, &code, &verifier).await;
    let access = tokens.body["access_token"].as_str().unwrap();

    // Signed out: refused before anything else.
    let path = "/xrpc/com.atproto.space.getDelegationToken";
    let anonymous = send(
        &state,
        Request::get(format!("{path}?space=x"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

    // Someone else's space, or another of the user's: refused here.
    let other = delegation(
        &state,
        &key,
        access,
        "at:space/did:plc:other/email.atmos.mailbox/primary",
    )
    .await;
    assert_eq!(other.status, StatusCode::BAD_REQUEST);
    assert_eq!(other.body["error"], "InvalidRequest");
    let calendar = delegation(
        &state,
        &key,
        access,
        &format!("at:space/{DID}/email.atmos.calendar/primary"),
    )
    .await;
    assert_eq!(calendar.status, StatusCode::BAD_REQUEST);

    // The user's mailbox goes to their PDS (here a fake session that can't
    // be used, so the upstream call fails and says so without detail).
    let own = delegation(
        &state,
        &key,
        access,
        &format!("at:space/{DID}/email.atmos.mailbox/primary"),
    )
    .await;
    assert_eq!(own.status, StatusCode::BAD_GATEWAY);
    assert_eq!(own.body["error"], "UpstreamFailure");
}
