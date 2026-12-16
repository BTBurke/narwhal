//! Live updates (`docs/signing-in.md`, "Live updates"): a space host calls our
//! `notifySpaceUpdate` webhook, and we pass "space X is at revision R" to the
//! user's app instances over a websocket.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep};

use crate::AppState;
use crate::xrpc_error;

/// A connection that neither sends a message nor pings for this long is gone.
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);

/// The open websocket connections, grouped by the signed-in user's did.
#[derive(Clone, Default)]
pub struct Notices {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    next_id: u64,
    connections: HashMap<u64, Connection>,
}

struct Connection {
    did: String,
    sender: mpsc::UnboundedSender<String>,
}

impl Notices {
    pub fn new() -> Notices {
        Notices::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn register(&self, did: &str) -> (u64, mpsc::UnboundedReceiver<String>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        let mut inner = self.lock();
        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.connections.insert(
            id,
            Connection {
                did: did.to_owned(),
                sender,
            },
        );
        (id, receiver)
    }

    fn remove(&self, id: u64) {
        self.lock().connections.remove(&id);
    }

    /// Send one notice to every open connection of `did`; nobody connected
    /// means it is dropped. A closed receiver is taken out on the way.
    fn send(&self, did: &str, notice: &str) {
        let mut inner = self.lock();
        inner.connections.retain(|_, connection| {
            connection.did != did || connection.sender.send(notice.to_owned()).is_ok()
        });
    }

    /// How many open connections `did` has. For tests and diagnostics.
    pub fn connection_count(&self, did: &str) -> usize {
        self.lock()
            .connections
            .values()
            .filter(|connection| connection.did == did)
            .count()
    }
}

/// `POST /xrpc/com.atproto.space.notifySpaceUpdate`. The token is in the body
/// (`notifySpaceUpdate` input), never a header or the URL.
pub(crate) async fn notify_space_update(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Response {
    let Some(token) = body.get("token").and_then(|value| value.as_str()) else {
        return xrpc_error(
            StatusCode::UNAUTHORIZED,
            "InvalidToken",
            "a notify token is required",
        );
    };
    let target = match state.store.notify_target(token) {
        Ok(target) => target,
        Err(error) => {
            tracing::error!(error = %format!("{error:#}"), "notify token lookup");
            return xrpc_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalServerError",
                "could not look up the notify token",
            );
        }
    };
    let Some((did, space)) = target else {
        return xrpc_error(
            StatusCode::UNAUTHORIZED,
            "InvalidToken",
            "unknown notify token",
        );
    };
    let Some(body_space) = body.get("space").and_then(|value| value.as_str()) else {
        return xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "a space is required",
        );
    };
    if body_space != space {
        return xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "the token is for another space",
        );
    }
    let update = body.get("update");
    let kind = update
        .and_then(|update| update.get("$type"))
        .and_then(|value| value.as_str());
    if kind == Some(REGISTRATION_EXPIRED)
        && let Some(registrar) = &state.registrar
    {
        registrar.wake(&did, &space);
    }
    let rev = update
        .and_then(|update| update.get("spaceRev"))
        .and_then(|value| value.as_str());
    let notice = match (kind, rev) {
        // No revision: the lexicon says to confirm with authorizeSpaceSync
        // before dropping anything, which is what a device's next sync does.
        (Some(SPACE_DELETED), _) => Notice {
            kind: "spaceDeleted",
            space: &space,
            rev: None,
        },
        (_, Some(rev)) => Notice {
            kind: "space",
            space: &space,
            rev: Some(rev),
        },
        (Some(REPO_WRITE | REPO_REMOVED | REGISTRATION_EXPIRED), None) => {
            return xrpc_error(
                StatusCode::BAD_REQUEST,
                "InvalidRequest",
                "the update has no space revision",
            );
        }
        // The union is open: a kind this build doesn't know is accepted and
        // ignored, so the host doesn't count it as a failed delivery.
        _ => return StatusCode::OK.into_response(),
    };
    let notice = serde_json::to_string(&notice).expect("a notice of strings serializes");
    state.notices.send(&did, &notice);
    StatusCode::OK.into_response()
}

const REPO_WRITE: &str = "com.atproto.space.defs#repoWrite";
const REPO_REMOVED: &str = "com.atproto.space.defs#repoRemoved";
const SPACE_DELETED: &str = "com.atproto.space.notifySpaceUpdate#spaceDeleted";
const REGISTRATION_EXPIRED: &str = "com.atproto.space.notifySpaceUpdate#registrationExpired";

/// `POST /xrpc/com.atproto.space.confirmRegistration`. The space host calls
/// this once on the endpoint we gave `authorizeSpaceSync`, before storing a
/// new registration. Echo its challenge only when the token is one we issued
/// for that space.
pub(crate) async fn confirm_registration(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Response {
    let (Some(space), Some(token), Some(challenge)) = (
        body.get("space").and_then(|value| value.as_str()),
        body.get("token").and_then(|value| value.as_str()),
        body.get("challenge").and_then(|value| value.as_str()),
    ) else {
        return xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "space, token and challenge are required",
        );
    };
    let target = match state.store.notify_target(token) {
        Ok(target) => target,
        Err(error) => {
            tracing::error!(error = %format!("{error:#}"), "notify token lookup");
            return xrpc_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalServerError",
                "could not look up the notify token",
            );
        }
    };
    match target {
        Some((_, token_space)) if token_space == space => {
            axum::Json(serde_json::json!({ "challenge": challenge })).into_response()
        }
        Some(_) => xrpc_error(
            StatusCode::BAD_REQUEST,
            "InvalidRequest",
            "the token is for another space",
        ),
        None => xrpc_error(
            StatusCode::UNAUTHORIZED,
            "InvalidToken",
            "unknown notify token",
        ),
    }
}

#[derive(Serialize)]
struct Notice<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    space: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    rev: Option<&'a str>,
}

/// `GET /notices`: an app instance keeps this open while it runs.
pub(crate) async fn notices_socket(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Response> {
    let authz = crate::authz(&state).map_err(IntoResponse::into_response)?;
    let grant = authz
        .authenticate(&headers, "GET", "/notices")
        .await
        .map_err(IntoResponse::into_response)?;
    Ok(upgrade.on_upgrade(move |socket| serve_socket(state.notices.clone(), socket, grant.did)))
}

async fn serve_socket(notices: Notices, mut socket: WebSocket, did: String) {
    let (id, mut receiver) = notices.register(&did);
    let mut idle = Box::pin(sleep(IDLE_TIMEOUT));
    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => idle.as_mut().reset(Instant::now() + IDLE_TIMEOUT),
                }
            }
            notice = receiver.recv() => {
                match notice {
                    Some(notice) => {
                        if socket.send(Message::Text(notice.into())).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            _ = &mut idle => break,
        }
    }
    notices.remove(id);
}
