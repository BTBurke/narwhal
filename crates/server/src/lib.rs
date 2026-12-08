//! The sign-in server (`docs/signing-in.md`): holds each user's atproto OAuth
//! session with their PDS, hands the app delegation tokens, relays space
//! webhooks and makes writes. Mail is cached only on the device; the app opens
//! every connection.

pub mod config;
pub mod store;

use std::time::Instant;

use axum::Router;
use axum::extract::{Request, State};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

pub use config::Config;
pub use store::Store;

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub store: Store,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .layer(middleware::from_fn(log_request))
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "oauth": state.config.public_url.is_some(),
    }))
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
