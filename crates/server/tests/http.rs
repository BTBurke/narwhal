use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt as _;
use narwhal_server::upstream::{now, sha256_hex};
use narwhal_server::{AppState, BINDING_COOKIE, Config, Store, router};
use tower::ServiceExt as _;

fn state(dev: bool) -> AppState {
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: Some("https://mail.example.com".into()),
        data_dir: PathBuf::new(),
        dev,
        dns: vec![],
    };
    AppState::new(config, Store::in_memory([7; 32]).unwrap()).unwrap()
}

async fn get(state: &AppState, uri: &str, cookie: Option<&str>) -> (StatusCode, String) {
    let mut request = Request::get(uri);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let response = router(state.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn health() {
    let (status, body) = get(&state(false), "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["oauth"], true);
}

#[tokio::test]
async fn unknown_route_is_404() {
    let (status, _) = get(&state(false), "/nope?code=secret", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn client_metadata_names_this_server() {
    let (status, body) = get(&state(false), "/oauth-client-metadata.json", None).await;
    assert_eq!(status, StatusCode::OK);
    let m: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        m["client_id"],
        "https://mail.example.com/oauth-client-metadata.json"
    );
    assert_eq!(
        m["redirect_uris"][0],
        "https://mail.example.com/oauth/callback"
    );
    assert_eq!(m["jwks_uri"], "https://mail.example.com/oauth/jwks.json");
    assert_eq!(m["token_endpoint_auth_method"], "private_key_jwt");
    assert_eq!(m["dpop_bound_access_tokens"], true);
    assert!(m["scope"].as_str().unwrap().starts_with("atproto "));
}

#[tokio::test]
async fn jwks_has_only_the_public_key() {
    let (status, body) = get(&state(false), "/oauth/jwks.json", None).await;
    assert_eq!(status, StatusCode::OK);
    let jwks: serde_json::Value = serde_json::from_str(&body).unwrap();
    let key = &jwks["keys"][0];
    assert_eq!(key["kty"], "EC");
    assert_eq!(key["crv"], "P-256");
    assert!(key["x"].is_string() && key["y"].is_string());
    assert!(key.get("d").is_none(), "private part must not be published");
    // The PDS finds the key by the `kid` of our client assertions, which
    // atproto-oauth sets to the signing key's did:key.
    assert!(
        key["kid"].as_str().unwrap().starts_with("did:key:z"),
        "{key}"
    );
    assert_eq!(key["alg"], "ES256");
    assert_eq!(key["use"], "sig");
    // Stable for a given secret.
    let (_, again) = get(&state(false), "/oauth/jwks.json", None).await;
    assert_eq!(body, again);
}

/// A begun sign-in as `begin` stores it, without the network.
async fn stored_request(state: &AppState, oauth_state: &str, binding: &str) {
    let (oauth_state, binding_hash) = (oauth_state.to_owned(), sha256_hex(binding));
    state
        .store
        .with_db(move |db| {
            db.execute(
                "INSERT INTO oauth_requests (state, binding_hash, did, pds, issuer, secrets, expires_at)
                 VALUES (?1, ?2, 'did:plc:x', 'https://pds.example', 'https://pds.example', x'00', ?3)",
                rusqlite::params![oauth_state, binding_hash, now() + 600],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn callback_from_another_browser_is_refused_and_burns_the_request() {
    let state = state(false);
    stored_request(&state, "s1", "binding-1").await;
    // No cookie: another browser (a sign-in link sent to someone else).
    let (status, body) = get(
        &state,
        "/oauth/callback?state=s1&code=c&iss=https://pds.example",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("another browser"), "{body}");
    // The request is gone: even the right browser can't use it now.
    let cookie = format!("{BINDING_COOKIE}=binding-1");
    let (status, body) = get(
        &state,
        "/oauth/callback?state=s1&code=c&iss=https://pds.example",
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("unknown or already used"), "{body}");
}

#[tokio::test]
async fn callback_with_the_wrong_cookie_is_refused() {
    let state = state(false);
    stored_request(&state, "s2", "binding-2").await;
    let cookie = format!("{BINDING_COOKIE}=someone-else");
    let (status, body) = get(
        &state,
        "/oauth/callback?state=s2&code=c&iss=https://pds.example",
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("another browser"), "{body}");
}

#[tokio::test]
async fn callback_reports_a_refusal_from_the_pds() {
    let (status, body) = get(&state(false), "/oauth/callback?error=access_denied", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("access_denied"));
}

#[tokio::test]
async fn dev_routes_only_when_enabled() {
    let (status, _) = get(&state(false), "/dev/login?handle=a.example", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Routed: the 404 is the handler's own, for an unknown session.
    let (status, body) = get(&state(true), "/dev/sessions/x/delegation", None).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::NOT_FOUND, "no such session")
    );
}
