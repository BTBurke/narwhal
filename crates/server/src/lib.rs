//! The sign-in server (`docs/signing-in.md`): holds each user's atproto OAuth
//! session with their PDS, hands the app delegation tokens, relays space
//! webhooks and makes writes. Mail is cached only on the device; the app opens
//! every connection.

pub mod authz;
pub mod config;
pub mod keys;
pub mod notices;
pub mod register;
pub mod reports;
pub mod store;
pub mod upstream;

use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Form, Path, Query, Request, State};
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
            "/xrpc/com.atproto.space.applyWrites",
            post(apply_writes).layer(DefaultBodyLimit::max(MAX_WRITE_BODY)),
        )
        .route("/xrpc/com.atproto.repo.uploadBlob", post(upload_blob))
        .route(
            "/reports",
            post(reports::post_report).layer(DefaultBodyLimit::max(reports::MAX_REPORT_BODY)),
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
            .route("/dev/sessions/{id}/delegation", get(dev_delegation))
            .route("/dev/sessions/{id}/probe", get(dev_probe));
    }
    router
        .layer(middleware::from_fn_with_state(state.clone(), dpop_nonce))
        .layer(middleware::from_fn(log_request))
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "ok": true,
        // A deployed build names itself (scripts/deploy-alpha.sh).
        "version": option_env!("NARWHAL_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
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
    let Some(handle) = pending.login_hint.clone() else {
        return Err(Refused(
            StatusCode::BAD_REQUEST,
            "the app must send the account's handle as login_hint".into(),
        ));
    };
    let begun = match upstream(&state)?.begin(&handle, Some(&pending.id)).await {
        Ok(begun) => begun,
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "sign-in not started");
            // Tell the app at once (RFC 6749 4.1.2.1) instead of leaving it
            // waiting on its loopback: a mistyped handle lands here.
            return Ok(Redirect::to(&app_error(
                &pending,
                "invalid_request",
                &format!("can't start the sign-in for {handle}: {e:#}"),
            ))
            .into_response());
        }
    };
    Ok((
        [(header::SET_COOKIE, binding_cookie(&begun.binding))],
        Redirect::to(&begun.authorization_url),
    )
        .into_response())
}

/// The app's loopback with an OAuth error, its `state` echoed.
fn app_error(pending: &authz::PendingRequest, error: &str, description: &str) -> String {
    let mut url = match url::Url::parse(&pending.redirect_uri) {
        Ok(url) => url,
        // Checked at PAR; unreachable in practice.
        Err(_) => return pending.redirect_uri.clone(),
    };
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("error", error);
        query.append_pair("error_description", description);
        if let Some(state) = &pending.state {
            query.append_pair("state", state);
        }
    }
    url.into()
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

/// The most a write may be: one batch of small records, never a body.
const MAX_WRITE_BODY: usize = 1024 * 1024;

/// Relay one `applyWrites` batch to the signed-in account's PDS with this
/// device's session. The body is forwarded byte for byte; only the space and
/// repo are checked here, and neither the batch nor the answer is logged or
/// stored (`AGENTS.md`, "Secrets and logs").
async fn apply_writes(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let authz = authz(&state).map_err(IntoResponse::into_response)?;
    let grant = authz
        .authenticate(&headers, "POST", "/xrpc/com.atproto.space.applyWrites")
        .await
        .map_err(IntoResponse::into_response)?;
    let input: serde_json::Value = serde_json::from_slice(&body).map_err(|_| {
        xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "the body is not JSON",
        )
    })?;
    let mailbox = register::mailbox_space(&grant.did);
    if input["space"].as_str() != Some(mailbox.as_str())
        || input["repo"].as_str() != Some(grant.did.as_str())
    {
        return Err(xrpc_error(
            StatusCode::FORBIDDEN,
            "Forbidden",
            "only the signed-in account's mailbox space and repo",
        ));
    }
    let upstream = upstream(&state).map_err(IntoResponse::into_response)?;
    let reply = upstream
        .xrpc_post(&grant.session_id, "com.atproto.space.applyWrites", &body)
        .await
        .map_err(|e| {
            tracing::warn!(error = %format!("{e:#}"), "applyWrites");
            xrpc_error(
                StatusCode::BAD_GATEWAY,
                "UpstreamFailure",
                "the PDS did not answer the write",
            )
        })?;
    Ok(relayed(&grant.session_id, "applyWrites", body.len(), reply))
}

/// The most a message may be: comail's own limit for one.
const MAX_MESSAGE: usize = 10 * 1024 * 1024;
const MESSAGE_TYPE: &str = "message/rfc822";

/// Relay an outgoing message's bytes to the signed-in account's PDS, which
/// keeps them once a `message` record names them (`docs/comail.md`,
/// "Sending"). Nothing of it is logged or stored. The device is checked
/// before the body is read, so only a signed-in one can make us hold it.
async fn upload_blob(
    State(state): State<AppState>,
    request: Request,
) -> Result<Response, Response> {
    let authz = authz(&state).map_err(IntoResponse::into_response)?;
    let grant = authz
        .authenticate(
            request.headers(),
            "POST",
            "/xrpc/com.atproto.repo.uploadBlob",
        )
        .await
        .map_err(IntoResponse::into_response)?;
    let kind = request.headers().get(header::CONTENT_TYPE);
    if kind.is_none_or(|kind| kind.as_bytes() != MESSAGE_TYPE.as_bytes()) {
        return Err(xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidMimeType",
            "only message/rfc822 blobs",
        ));
    }
    let body = axum::body::to_bytes(request.into_body(), MAX_MESSAGE)
        .await
        .map_err(|_| {
            xrpc_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "BlobTooLarge",
                "the message is too large, or did not arrive whole",
            )
        })?;
    let sent = body.len();
    let upstream = upstream(&state).map_err(IntoResponse::into_response)?;
    let reply = upstream
        .upload_blob(&grant.session_id, MESSAGE_TYPE, body)
        .await
        .map_err(|e| {
            tracing::warn!(error = %format!("{e:#}"), "uploadBlob");
            xrpc_error(
                StatusCode::BAD_GATEWAY,
                "UpstreamFailure",
                "the PDS did not answer the upload",
            )
        })?;
    Ok(relayed(&grant.session_id, "uploadBlob", sent, reply))
}

/// The PDS's answer to a relayed request, as it sent it, with a log line.
fn relayed(
    session_id: &str,
    method: &'static str,
    sent: usize,
    reply: upstream::Reply,
) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::BAD_GATEWAY);
    // What went and came back, never what it says: sizes, a short hash of the
    // upstream session (to tell devices apart without logging its id), the
    // status, header names and the XRPC error code (a fixed name).
    let session = {
        use sha2::Digest as _;
        hex::encode(&sha2::Sha256::digest(session_id.as_bytes())[..3])
    };
    tracing::info!(
        session = %session,
        sent,
        status = reply.status,
        content_type = %reply.content_type,
        bytes = reply.body.len(),
        code = reply.error_code().as_deref().unwrap_or("-"),
        headers = %reply.headers,
        request = %reply.sent,
        method,
        "upstream"
    );
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        reply.body,
    )
        .into_response()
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

/// Development only: read the session's mailbox space as a syncer does
/// (`docs/local-store.md`, "Syncing") and report what the host does: whether
/// it answers commit MAC requests, whether `listRepoOps` inlines values and
/// in what shape, and the error for a `since` it doesn't know. The answer is
/// booleans, counts and error codes only; the archive and the op pages (real
/// mail records) go to `{data_dir}/probe/`, which never leaves this machine.
/// The delegation token and credential stay in this process.
async fn dev_probe(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, Refused> {
    let upstream = upstream(&state)?;
    let failed = |e: anyhow::Error| Refused(StatusCode::BAD_GATEWAY, format!("{e:#}"));
    let session = upstream
        .session(&id)
        .await
        .map_err(failed)?
        .ok_or_else(|| Refused(StatusCode::NOT_FOUND, "no such session".into()))?;
    let did = session.did.clone();
    let space = register::mailbox_space(&did);
    let out = state.config.data_dir.join("probe");
    std::fs::create_dir_all(&out).map_err(|e| failed(e.into()))?;

    let http = upstream.http();
    let host = url::Url::parse(&session.pds).map_err(|e| failed(e.into()))?;
    let document_url = match did.strip_prefix("did:web:") {
        Some(domain) => format!("https://{domain}/.well-known/did.json"),
        None => format!("https://plc.directory/{did}"),
    };
    let document: serde_json::Value = http
        .get(&document_url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| failed(e.without_url().into()))?
        .json()
        .await
        .map_err(|e| failed(e.into()))?;
    let kem = spaces::kem_key(&document).map_err(failed)?;

    let client = spaces::Client::new(http);
    let token = upstream
        .xrpc_get(
            &id,
            "com.atproto.space.getDelegationToken",
            &[("space", &space)],
        )
        .await
        .map_err(failed)?;
    let token = token["token"].as_str().unwrap_or_default().to_owned();
    let credential = client
        .authorize(
            &host,
            spaces::Authorize {
                space: &space,
                delegation_token: &token,
                notify: None,
            },
        )
        .await
        .map_err(failed)?;
    let credential_secs = credential
        .expires_at()
        .duration_since(jiff::Timestamp::now())
        .as_secs();

    // Full-state recovery: the archive and its commit MAC.
    let archive = client
        .get_repo(&credential, &host, &did, &kem)
        .await
        .map_err(failed)?;
    std::fs::write(out.join("repo.star"), &archive.star).map_err(|e| failed(e.into()))?;
    let mac_headers_present = archive.verify.response.signature.is_some();
    let verified =
        atproto_space::sync::verify_repo_star_full(archive.star.as_slice(), &archive.verify).await;
    let repo_mac = match &verified {
        Ok(_) => "verified".to_owned(),
        Err(e) => e.to_string(),
    };
    let (repo_rev, repo_records) =
        match atproto_space::sync::read_repo_star_full(archive.star.as_slice()).await {
            Ok(repo) => (repo.commit.rev, repo.records.len()),
            Err(e) => (format!("unreadable: {e}"), 0),
        };

    // Incremental sync from the start of the op log, every page.
    let mut pages = Vec::new();
    let mut cursor: Option<String> = None;
    let (mut ops, mut with_value, mut values_checked) = (0, 0, 0);
    let mut value_errors = Vec::new();
    let mut last_page_mac = String::new();
    let listing_error = loop {
        let page = match client
            .list_repo_ops(&credential, &host, &did, None, cursor.as_deref(), &kem)
            .await
        {
            Ok(page) => page,
            Err(e) => break Some(format!("{e:#}")),
        };
        for op in &page.ops {
            ops += 1;
            if op.value.is_some() {
                with_value += 1;
                match op.checked_value() {
                    Ok(_) => values_checked += 1,
                    Err(e) if value_errors.len() < 3 => value_errors.push(format!("{e:#}")),
                    Err(_) => {}
                }
            }
        }
        pages.push(serde_json::json!({
            "ops": page.ops.iter().map(|op| serde_json::json!({
                "op": op.op, "value": op.value,
            })).collect::<Vec<_>>(),
            "cursor": page.cursor,
            "commit": page.commit,
        }));
        match page.cursor.clone() {
            Some(next) if pages.len() < 200 => cursor = Some(next),
            _ => {
                last_page_mac = match page.verify_commit(&space, &did) {
                    Ok(()) => "verified".into(),
                    Err(e) => format!("{e:#}"),
                };
                break None;
            }
        }
    };
    std::fs::write(
        out.join("ops.json"),
        serde_json::to_vec_pretty(&pages).unwrap_or_default(),
    )
    .map_err(|e| failed(e.into()))?;

    // A since the host can't know: a well-formed TID far in the past.
    let unknown_since = match client
        .list_repo_ops(&credential, &host, &did, Some("2222222222222"), None, &kem)
        .await
    {
        Ok(page) => format!("accepted: {} ops", page.ops.len()),
        Err(e) => format!("{e:#}"),
    };

    Ok(axum::Json(serde_json::json!({
        "did": did,
        "credential_lifetime_secs": credential_secs,
        "repo": {
            "rev": repo_rev,
            "records": repo_records,
            "mac_headers_present": mac_headers_present,
            "mac": repo_mac,
        },
        "ops": {
            "pages": pages.len(),
            "ops": ops,
            "with_value": with_value,
            "values_matching_cid": values_checked,
            "value_errors": value_errors,
            "listing_error": listing_error,
            "last_page_mac": last_page_mac,
        },
        "unknown_since": unknown_since,
        "saved_to": out.display().to_string(),
    }))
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

/// One line per request: method, path, status, time, and the client's
/// `X-Request-Id` (so a client log line and this one can be matched). Never
/// the query string or other headers, which carry codes, tokens and DPoP
/// proofs.
async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let req = request_id(request.headers());
    let started = Instant::now();
    let response = next.run(request).await;
    tracing::info!(
        %method,
        path,
        status = response.status().as_u16(),
        ms = started.elapsed().as_millis() as u64,
        req = req.as_deref().unwrap_or("-"),
        "request"
    );
    response
}

/// The client's request id: up to 64 letters, digits, `-` or `_`; anything
/// else is not logged.
fn request_id(headers: &HeaderMap) -> Option<String> {
    let value = headers.get("X-Request-Id")?.to_str().ok()?;
    (!value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    .then(|| value.to_owned())
}

#[cfg(test)]
mod request_id_tests {
    use super::*;

    fn with(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("X-Request-Id", HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn only_a_short_plain_request_id_is_logged() {
        assert_eq!(
            request_id(&with("a1b2c3d4e5f6")).as_deref(),
            Some("a1b2c3d4e5f6")
        );
        assert_eq!(request_id(&with("op-12_x")).as_deref(), Some("op-12_x"));
        assert_eq!(request_id(&with("has space")), None);
        assert_eq!(request_id(&with("a=b")), None);
        assert_eq!(request_id(&with(&"x".repeat(65))), None);
        assert_eq!(request_id(&HeaderMap::new()), None);
    }
}
