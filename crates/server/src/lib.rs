//! The sign-in server (`docs/signing-in.md`): holds each user's atproto OAuth
//! session with their PDS, hands the app delegation tokens, relays space
//! webhooks and makes writes. Mail is cached only on the device; the app opens
//! every connection.

pub mod authz;
pub mod config;
pub mod keys;
pub mod notices;
pub mod register;
pub mod store;
pub mod upstream;

use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::extract::{Form, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;

pub use authz::Authz;
pub use config::Config;
pub use register::Registrar;
pub use store::Store;
pub use upstream::Upstream;

/// The cookie that ties a PDS callback to the browser that began the sign-in.
/// `__Host-`: the browser keeps it for this origin only, Secure, path `/`.
pub const BINDING_COOKIE: &str = "__Host-mail-signin";

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub store: Store,
    /// Our client side with each user's PDS; present when the server has a
    /// public URL (and so an OAuth client id).
    pub upstream: Option<Arc<Upstream>>,
    /// The app's authorization server; present with `upstream`.
    pub authz: Option<Arc<Authz>>,
    /// The app's live-update websockets, by did.
    pub notices: notices::Notices,
    /// Registers our `notifySpaceUpdate` webhook with each user's space
    /// authority; present with `public_url`.
    pub registrar: Option<Registrar>,
}

impl AppState {
    pub fn new(config: Config, store: Store) -> anyhow::Result<AppState> {
        let upstream = match &config.public_url {
            Some(url) => Some(Arc::new(Upstream::new(url, &config.dns, store.clone())?)),
            None => None,
        };
        let authz = config
            .public_url
            .as_ref()
            .map(|url| Arc::new(Authz::new(url, store.clone())));
        let registrar = match (&config.public_url, &upstream) {
            (Some(url), Some(upstream)) => {
                Some(Registrar::new(url.clone(), store.clone(), upstream.clone()))
            }
            _ => None,
        };
        Ok(AppState {
            config,
            store,
            upstream,
            authz,
            notices: notices::Notices::new(),
            registrar,
        })
    }
}

pub fn router(state: AppState) -> Router {
    let mut router = Router::new()
        .route("/health", get(health))
        // Our client side with the user's PDS.
        .route("/oauth-client-metadata.json", get(client_metadata))
        .route("/oauth/jwks.json", get(jwks))
        .route("/oauth/callback", get(callback))
        // The app's authorization server.
        .route(
            "/.well-known/oauth-authorization-server",
            get(authz_metadata),
        )
        .route("/oauth/par", post(par))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        // Resource routes for the app.
        .route("/notices", get(notices::notices_socket))
        .route("/xrpc/com.atproto.server.getSession", get(get_session))
        .route(
            "/xrpc/com.atproto.space.getDelegationToken",
            get(get_delegation_token),
        )
        .route(
            "/xrpc/com.atproto.space.notifySpaceUpdate",
            post(notices::notify_space_update),
        )
        .route(
            "/xrpc/com.atproto.space.confirmRegistration",
            post(notices::confirm_registration),
        );
    if state.config.dev {
        router = router
            .route("/dev/login", get(dev_login))
            .route("/dev/sessions/{id}/delegation", get(dev_delegation));
    }
    router
        .layer(middleware::from_fn_with_state(state.clone(), dpop_nonce))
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

fn oauth_off() -> Refused {
    Refused(
        StatusCode::NOT_FOUND,
        "OAuth is off: MAIL_SERVER_PUBLIC_URL is unset".into(),
    )
}

fn upstream(state: &AppState) -> Result<&Upstream, Refused> {
    state.upstream.as_deref().ok_or_else(oauth_off)
}

fn authz(state: &AppState) -> Result<&Authz, Refused> {
    state.authz.as_deref().ok_or_else(oauth_off)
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

/// The PDS sends the browser back here. The binding cookie must be the one
/// set when this browser began the sign-in.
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
    let (session, app_request) = upstream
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
    // Register this account's webhook off the response path: a failure is
    // logged and retried, never a failed sign-in.
    if let Some(registrar) = &state.registrar {
        registrar.schedule(session.clone());
    }
    if let Some(request) = app_request {
        // The app's sign-in: hand it a one-time code on its loopback URI.
        let url = authz(&state)?
            .issue_code(&request, &session)
            .await
            .map_err(|e| Refused(StatusCode::BAD_REQUEST, e.description))?;
        return Ok((clear_binding_cookie(), Redirect::to(&url)).into_response());
    }
    // A sign-in started from /dev/login: say who signed in.
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Signed in</title>\
         <p>Signed in as <code>{}</code>.<p>Session <code>{}</code>",
        html_escape(&session.did),
        html_escape(&session.id)
    );
    Ok((clear_binding_cookie(), Html(page)).into_response())
}

async fn authz_metadata(State(state): State<AppState>) -> Result<Response, Refused> {
    Ok(axum::Json(authz(&state)?.metadata()).into_response())
}

async fn par(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<authz::ParForm>,
) -> Result<Response, Response> {
    let authz = authz(&state).map_err(IntoResponse::into_response)?;
    let body = authz
        .push(&headers, form)
        .await
        .map_err(IntoResponse::into_response)?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(body),
    )
        .into_response())
}

#[derive(Deserialize)]
struct AuthorizeQuery {
    client_id: String,
    request_uri: String,
}

/// The browser arrives from the app: start the user's PDS sign-in, carrying
/// the app's request, bound to this browser by cookie.
async fn authorize(
    State(state): State<AppState>,
    Query(query): Query<AuthorizeQuery>,
) -> Result<Response, Refused> {
    let pending = authz(&state)?
        .pending(&query.client_id, &query.request_uri)
        .await
        .map_err(|e| Refused(StatusCode::BAD_REQUEST, e.description))?;
    let Some(handle) = pending.login_hint else {
        return Err(Refused(
            StatusCode::BAD_REQUEST,
            "the app must send the account's handle as login_hint".into(),
        ));
    };
    let begun = upstream(&state)?
        .begin(&handle, Some(&pending.id))
        .await
        .map_err(|e| {
            tracing::warn!(error = %format!("{e:#}"), "sign-in not started");
            Refused(
                StatusCode::BAD_REQUEST,
                format!("can't start the sign-in: {e:#}"),
            )
        })?;
    Ok((
        [(header::SET_COOKIE, binding_cookie(&begun.binding))],
        Redirect::to(&begun.authorization_url),
    )
        .into_response())
}

async fn token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<authz::TokenForm>,
) -> Result<Response, Response> {
    let authz = authz(&state).map_err(IntoResponse::into_response)?;
    let body = authz
        .token(&headers, form)
        .await
        .map_err(IntoResponse::into_response)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], axum::Json(body)).into_response())
}

#[derive(Deserialize)]
struct RevokeForm {
    token: String,
}

async fn revoke(
    State(state): State<AppState>,
    Form(form): Form<RevokeForm>,
) -> Result<Response, Response> {
    let authz = authz(&state).map_err(IntoResponse::into_response)?;
    authz
        .revoke(&form.token)
        .await
        .map_err(IntoResponse::into_response)?;
    Ok(StatusCode::OK.into_response())
}

/// Who the app is signed in as.
async fn get_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let authz = authz(&state).map_err(IntoResponse::into_response)?;
    let grant = authz
        .authenticate(&headers, "GET", "/xrpc/com.atproto.server.getSession")
        .await
        .map_err(IntoResponse::into_response)?;
    Ok(axum::Json(serde_json::json!({ "did": grant.did })).into_response())
}

#[derive(Deserialize)]
struct DelegationQuery {
    space: String,
}

/// A delegation token for the signed-in user's mailbox, from their PDS with
/// this device's session. The app exchanges it with the space host for its
/// own space credential (`authorizeSpaceSync`) and reads the mailbox
/// directly; neither its key nor the mail comes through here.
async fn get_delegation_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<DelegationQuery>,
) -> Result<Response, Response> {
    let authz = authz(&state).map_err(IntoResponse::into_response)?;
    let grant = authz
        .authenticate(
            &headers,
            "GET",
            "/xrpc/com.atproto.space.getDelegationToken",
        )
        .await
        .map_err(IntoResponse::into_response)?;
    let mailbox = register::mailbox_space(&grant.did);
    if query.space != mailbox {
        return Err(xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "only the signed-in account's mailbox space",
        ));
    }
    let upstream = upstream(&state).map_err(IntoResponse::into_response)?;
    let reply = upstream
        .xrpc_get(
            &grant.session_id,
            "com.atproto.space.getDelegationToken",
            &[("space", &mailbox)],
        )
        .await
        .map_err(|e| {
            tracing::warn!(error = %format!("{e:#}"), "delegation token");
            xrpc_error(
                StatusCode::BAD_GATEWAY,
                "UpstreamFailure",
                "the PDS didn't issue a delegation token",
            )
        })?;
    let Some(token) = reply["token"].as_str() else {
        return Err(xrpc_error(
            StatusCode::BAD_GATEWAY,
            "UpstreamFailure",
            "the PDS answered without a token",
        ));
    };
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(serde_json::json!({ "token": token })),
    )
        .into_response())
}

/// An XRPC error body (`{"error", "message"}`).
fn xrpc_error(status: StatusCode, error: &str, message: &str) -> Response {
    (
        status,
        axum::Json(serde_json::json!({ "error": error, "message": message })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct LoginQuery {
    handle: String,
}

async fn dev_login(
    State(state): State<AppState>,
    Query(query): Query<LoginQuery>,
) -> Result<Response, Refused> {
    let begun = upstream(&state)?
        .begin(&query.handle, None)
        .await
        .map_err(|e| {
            tracing::warn!(error = %format!("{e:#}"), "sign-in not started");
            Refused(
                StatusCode::BAD_REQUEST,
                format!("can't start the sign-in: {e:#}"),
            )
        })?;
    Ok((
        [(header::SET_COOKIE, binding_cookie(&begun.binding))],
        Redirect::to(&begun.authorization_url),
    )
        .into_response())
}

async fn dev_delegation(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, Refused> {
    let upstream = upstream(&state)?;
    let bad_gateway = |e: anyhow::Error| Refused(StatusCode::BAD_GATEWAY, format!("{e:#}"));
    let session = upstream
        .session(&id)
        .await
        .map_err(bad_gateway)?
        .ok_or_else(|| Refused(StatusCode::NOT_FOUND, "no such session".into()))?;
    let mailbox = register::mailbox_space(&session.did);
    let reply = upstream
        .xrpc_get(
            &id,
            "com.atproto.space.getDelegationToken",
            &[("space", &mailbox)],
        )
        .await
        .map_err(bad_gateway)?;
    // The token's header and claims, not the token: enough to check it.
    let token = reply["token"].as_str().unwrap_or_default();
    let part = |i: usize| -> serde_json::Value {
        use base64::Engine as _;
        token
            .split('.')
            .nth(i)
            .and_then(|p| {
                base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(p)
                    .ok()
            })
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(serde_json::Value::Null)
    };
    Ok(axum::Json(serde_json::json!({
        "did": session.did,
        "granted_scope": session.scope,
        "space": mailbox,
        "header": part(0),
        "claims": part(1),
    }))
    .into_response())
}

fn binding_cookie(binding: &str) -> String {
    format!("{BINDING_COOKIE}={binding}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=600")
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

/// Every response carries the current DPoP nonce, so the app never needs a
/// round trip just to learn it.
async fn dpop_nonce(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if let Some(authz) = &state.authz
        && let Ok(value) = HeaderValue::from_str(&authz.nonce())
    {
        response.headers_mut().entry("DPoP-Nonce").or_insert(value);
    }
    response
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
