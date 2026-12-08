//! The sign-in server (`docs/signing-in.md`): holds each user's atproto OAuth
//! session with their PDS, hands the app delegation tokens, relays space
//! webhooks and makes writes. Mail is cached only on the device; the app opens
//! every connection.

pub mod config;
pub mod keys;
pub mod store;
pub mod upstream;

use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use serde::Deserialize;

pub use config::Config;
pub use store::Store;
pub use upstream::Upstream;

/// The cookie that ties a PDS callback to the browser that began the sign-in.
/// `__Host-`: the browser keeps it for this origin only, Secure, path `/`.
pub const BINDING_COOKIE: &str = "__Host-mail-signin";

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub store: Store,
    /// Present when the server has a public URL (and so an OAuth client id).
    pub upstream: Option<Arc<Upstream>>,
}

impl AppState {
    pub fn new(config: Config, store: Store) -> anyhow::Result<AppState> {
        let upstream = match &config.public_url {
            Some(url) => Some(Arc::new(Upstream::new(url, &config.dns, store.clone())?)),
            None => None,
        };
        Ok(AppState {
            config,
            store,
            upstream,
        })
    }
}

pub fn router(state: AppState) -> Router {
    let mut router = Router::new()
        .route("/health", get(health))
        .route("/oauth-client-metadata.json", get(client_metadata))
        .route("/oauth/jwks.json", get(jwks))
        .route("/oauth/callback", get(callback));
    if state.config.dev {
        router = router
            .route("/dev/login", get(dev_login))
            .route("/dev/sessions/{id}/spaces", get(dev_spaces));
    }
    router
        .layer(middleware::from_fn(log_request))
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "oauth": state.upstream.is_some(),
    }))
}

/// A refusal with a message safe to show: no tokens, codes or upstream bodies.
struct Refused(StatusCode, String);

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

fn upstream(state: &AppState) -> Result<&Upstream, Refused> {
    state.upstream.as_deref().ok_or_else(|| {
        Refused(
            StatusCode::NOT_FOUND,
            "OAuth is off: MAIL_SERVER_PUBLIC_URL is unset".into(),
        )
    })
}

async fn client_metadata(State(state): State<AppState>) -> Result<Response, Refused> {
    let metadata = upstream(&state)?.client_metadata();
    Ok((
        [(header::CACHE_CONTROL, "public, max-age=300")],
        axum::Json(metadata),
    )
        .into_response())
}

async fn jwks(State(state): State<AppState>) -> Result<Response, Refused> {
    let jwks = upstream(&state)?
        .jwks()
        .map_err(|e| Refused(StatusCode::INTERNAL_SERVER_ERROR, format!("jwks: {e}")))?;
    Ok((
        [(header::CACHE_CONTROL, "public, max-age=300")],
        axum::Json(jwks),
    )
        .into_response())
}

#[derive(Deserialize)]
struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    iss: Option<String>,
    error: Option<String>,
}

async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Result<Response, Refused> {
    let upstream = upstream(&state)?;
    if let Some(error) = query.error {
        return Err(Refused(
            StatusCode::BAD_REQUEST,
            format!("the PDS refused the sign-in: {error}"),
        ));
    }
    let (Some(oauth_state), Some(code)) = (query.state, query.code) else {
        return Err(Refused(
            StatusCode::BAD_REQUEST,
            "callback without state and code".into(),
        ));
    };
    let binding = cookie(&headers, BINDING_COOKIE);
    let session = upstream
        .finish(
            &oauth_state,
            binding.as_deref(),
            &code,
            query.iss.as_deref(),
        )
        .await
        .map_err(|e| {
            tracing::warn!(error = %format!("{e:#}"), "sign-in callback refused");
            Refused(StatusCode::BAD_REQUEST, format!("sign-in failed: {e}"))
        })?;
    // Until the app signs in through us (issue 3), say who signed in.
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Signed in</title>\
         <p>Signed in as <code>{}</code>.<p>Session <code>{}</code>",
        html_escape(&session.did),
        html_escape(&session.id)
    );
    Ok((clear_binding_cookie(), Html(page)).into_response())
}

#[derive(Deserialize)]
struct LoginQuery {
    handle: String,
}

async fn dev_login(
    State(state): State<AppState>,
    Query(query): Query<LoginQuery>,
) -> Result<Response, Refused> {
    let begun = upstream(&state)?.begin(&query.handle).await.map_err(|e| {
        tracing::warn!(error = %format!("{e:#}"), "sign-in not started");
        Refused(
            StatusCode::BAD_REQUEST,
            format!("can't start the sign-in: {e:#}"),
        )
    })?;
    let cookie = format!(
        "{BINDING_COOKIE}={}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=600",
        begun.binding
    );
    Ok((
        [(header::SET_COOKIE, cookie)],
        Redirect::to(&begun.authorization_url),
    )
        .into_response())
}

async fn dev_spaces(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, Refused> {
    let spaces = upstream(&state)?
        .xrpc_get(&id, "com.atproto.space.listSpaces", &[])
        .await
        .map_err(|e| Refused(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(axum::Json(spaces).into_response())
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_owned())
}

fn clear_binding_cookie() -> [(header::HeaderName, String); 1] {
    [(
        header::SET_COOKIE,
        format!("{BINDING_COOKIE}=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0"),
    )]
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// One line per request: method, path, status, time. Never the query string
/// or headers, which carry codes, tokens and DPoP proofs.
async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let started = Instant::now();
    let response = next.run(request).await;
    tracing::info!(
        %method,
        path,
        status = response.status().as_u16(),
        ms = started.elapsed().as_millis() as u64,
        "request"
    );
    response
}
