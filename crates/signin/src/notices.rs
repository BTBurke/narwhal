//! Live updates (`docs/signing-in.md`, "Live updates"): a websocket to the
//! sign-in server's `/notices` endpoint.
//!
//! [`SignIn::notices`] starts a task that keeps the connection open. It pings
//! well within the server's 90-second idle timeout, and after a drop reconnects
//! with jittered exponential backoff. Every connection is authenticated like
//! any other resource request: a fresh DPoP proof over `GET {server}/notices`
//! and the current access token (refreshed first when due, and once more after
//! a 401 at the upgrade). A nonce challenge is retried once with the server's
//! nonce, sharing [`SignIn`]'s nonce and refresh handling.
//!
//! The caller gets a [`Notices`] handle. [`Notices::next`] yields a
//! [`Notice`] until the loop ends; every (re)connect yields
//! [`Notice::Connected`], so the caller knows to catch up from its cursor
//! (notices sent while disconnected are lost); a drop yields
//! [`Notice::Disconnected`] first. [`Notices::stop`] ends the loop,
//! and dropping the handle does the same. A session the server ended
//! ([`Error::SignInAgain`]) is yielded once and ends the loop; other failures
//! are retried silently.
//!
//! Nothing here logs, and no token, proof or key appears in an error or in
//! `Debug` output.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::{Bytes, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tracing::{Instrument, debug, info, info_span, warn};

use atproto_identity::key::KeyData;
use futures_util::{SinkExt, StreamExt};

use crate::client::{SignIn, new_request_id};
use crate::error::{Error, Result};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const DEFAULT_PING: Duration = Duration::from_secs(30);
const DEFAULT_BACKOFF_START: Duration = Duration::from_secs(1);
const DEFAULT_BACKOFF_MAX: Duration = Duration::from_secs(60);
const DEFAULT_RESET_AFTER: Duration = Duration::from_secs(60);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// How a notice connection behaves. The defaults suit the app; tests shorten
/// them so a reconnect does not take real minutes.
#[derive(Clone, Debug)]
pub struct NoticeOptions {
    /// How often to ping. Must stay well under the server's 90-second idle
    /// timeout.
    pub ping_interval: Duration,
    /// The first delay after a drop or failed connect.
    pub backoff_start: Duration,
    /// The longest delay between attempts.
    pub backoff_max: Duration,
    /// A connection open at least this long resets the backoff.
    pub reset_after: Duration,
    /// How long one connect attempt (including a token refresh) may take.
    pub connect_timeout: Duration,
}

impl Default for NoticeOptions {
    fn default() -> NoticeOptions {
        NoticeOptions {
            ping_interval: DEFAULT_PING,
            backoff_start: DEFAULT_BACKOFF_START,
            backoff_max: DEFAULT_BACKOFF_MAX,
            reset_after: DEFAULT_RESET_AFTER,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }
}

/// What the app receives over the live-update websocket.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Notice {
    /// The connection (re)opened. Catch up from the cursor: notices sent while
    /// it was down are lost.
    Connected,
    /// The connection closed. The task will reconnect and yield
    /// [`Notice::Connected`] again when it does.
    Disconnected,
    /// The space is at this revision.
    Space {
        /// The space that changed.
        space: String,
        /// Its revision.
        rev: String,
    },
    /// The space host says the space was deleted. Confirm it with
    /// `authorizeSpaceSync` (a sync does) before dropping anything.
    SpaceDeleted {
        /// The space.
        space: String,
    },
}

/// A running live-update connection.
///
/// [`Notices::next`] yields events from one background task. The task keeps
/// the connection alive and reconnects by itself. Drop the handle (or call
/// [`Notices::stop`]) to end it.
pub struct Notices {
    events: mpsc::UnboundedReceiver<std::result::Result<Notice, Error>>,
    stop: watch::Sender<bool>,
    // Dropping the handle only detaches the task; it sees the stop signal and
    // finishes any in-flight refresh (which must save the rotated token).
    _task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Notices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notices").finish_non_exhaustive()
    }
}

impl Notices {
    /// The next event, or `None` once the loop has stopped.
    ///
    /// A [`Error::SignInAgain`] is yielded once and ends the loop; the app has
    /// to sign in again. Other failures never reach here: the task retries
    /// them.
    pub async fn next(&mut self) -> Option<Result<Notice>> {
        self.events.recv().await
    }

    /// Stop the connection and the reconnect loop.
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Notices {
    fn drop(&mut self) {
        // Signal, don't abort: a refresh in flight must finish saving its
        // rotated token. The task ends on its own once the current attempt
        // returns.
        self.stop();
    }
}

impl SignIn {
    /// Start the live-update websocket (`GET /notices`) with default options.
    ///
    /// The client must be shared behind an [`Arc`]: the task keeps it alive
    /// while the app runs.
    pub fn notices(self: &Arc<Self>) -> Result<Notices> {
        self.notices_with(NoticeOptions::default())
    }

    /// Start the live-update websocket with explicit options.
    ///
    /// Only the configured server is ever contacted: the URL is derived from
    /// it, as [`SignIn::request`] requires.
    pub fn notices_with(self: &Arc<Self>, options: NoticeOptions) -> Result<Notices> {
        let ws_url = self.notices_url()?;
        // The DPoP proof names our public URL with the server's own scheme
        // (`https`, or `http` for an in-process test server), exactly as the
        // server validates it.
        let htu = format!("{}/notices", self.server());

        let (events, receiver) = mpsc::unbounded_channel();
        let (stop, stop_rx) = watch::channel(false);
        let client = Arc::clone(self);
        let task = tokio::spawn(
            run(client, ws_url, htu, options, events, stop_rx).instrument(info_span!("notices")),
        );
        Ok(Notices {
            events: receiver,
            stop,
            _task: task,
        })
    }

    fn notices_url(&self) -> Result<String> {
        let mut url = reqwest::Url::parse(&format!("{}/notices", self.server()))
            .map_err(|_| Error::Config("the server URL is not a URL"))?;
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" => "ws",
            _ => return Err(Error::Config("the server URL must be http or https")),
        };
        url.set_scheme(scheme)
            .map_err(|_| Error::Config("the server URL has no websocket scheme"))?;
        Ok(url.to_string())
    }
}

async fn run(
    client: Arc<SignIn>,
    ws_url: String,
    htu: String,
    options: NoticeOptions,
    events: mpsc::UnboundedSender<std::result::Result<Notice, Error>>,
    mut stop: watch::Receiver<bool>,
) {
    let mut backoff = options.backoff_start.max(Duration::from_millis(1));
    loop {
        if *stop.borrow() {
            debug!("notices stopped");
            return;
        }
        debug!(url = %ws_url, "notices connecting");
        match open(&client, &ws_url, &htu, &options).await {
            Ok(mut socket) => {
                info!("notices connected");
                if events.send(Ok(Notice::Connected)).is_err() {
                    return;
                }
                let connected_at = Instant::now();
                match read_socket(&mut socket, &mut stop, &events, &options).await {
                    ConnectionEnd::Stopped => {
                        close(&mut socket).await;
                        debug!("notices stopped");
                        return;
                    }
                    ConnectionEnd::CallerGone => return,
                    ConnectionEnd::Closed => {
                        info!("notices disconnected");
                        if events.send(Ok(Notice::Disconnected)).is_err() {
                            return;
                        }
                    }
                }
                if connected_at.elapsed() >= options.reset_after {
                    backoff = options.backoff_start.max(Duration::from_millis(1));
                }
            }
            Err(Error::SignInAgain) => {
                // The session is over: not retried, and the caller hears it.
                warn!("notices session ended; sign in again");
                let _ = events.send(Err(Error::SignInAgain));
                return;
            }
            Err(error) => {
                // A network or protocol failure: reconnect after the backoff.
                warn!(error = %error, "notices connection failed");
            }
        }
        let delay = jitter(backoff);
        info!(
            retry_in_ms = delay.as_millis() as u64,
            "notices reconnect scheduled"
        );
        if wait(&mut stop, delay).await {
            return;
        }
        backoff = next_backoff(backoff, options.backoff_max);
    }
}

async fn open(client: &SignIn, ws_url: &str, htu: &str, options: &NoticeOptions) -> Result<Socket> {
    let (mut key, mut token) = client.access().await?;
    let mut nonce = client.nonce();
    let mut nonce_retried = false;
    let mut refreshed = false;
    loop {
        match attempt(client, ws_url, htu, &key, &token, nonce.as_deref(), options).await {
            Ok(socket) => return Ok(socket),
            Err(refusal) => {
                client.remember_nonce(refusal.nonce.as_deref());
                if refusal.is_nonce_challenge() && !nonce_retried {
                    nonce_retried = true;
                    if let Some(fresh) = refusal.nonce.clone() {
                        nonce = Some(fresh);
                    }
                    continue;
                }
                if refusal.status == Some(401) && !refreshed {
                    // The token lapsed or the grant was revoked: refresh once.
                    refreshed = true;
                    nonce_retried = false;
                    let fresh = client.refresh_now().await?;
                    key = fresh.0;
                    token = fresh.1;
                    nonce = client.nonce();
                    continue;
                }
                if refusal.status == Some(401) {
                    // Refreshed, refused again: retrying can't help.
                    return Err(Error::SignInAgain);
                }
                return Err(refusal.into_error());
            }
        }
    }
}

async fn attempt(
    client: &SignIn,
    ws_url: &str,
    htu: &str,
    key: &KeyData,
    token: &str,
    nonce: Option<&str>,
    options: &NoticeOptions,
) -> std::result::Result<Socket, Refusal> {
    let request_id = new_request_id();
    let started = std::time::Instant::now();
    let proof = client
        .proof_for(key, "GET", htu, token, nonce)
        .map_err(Refusal::from_error)?;
    let mut request = ws_url
        .into_client_request()
        .map_err(|_| Refusal::from_error(Error::Config("the notice URL is not a websocket URL")))?;
    let authorization = format!("DPoP {token}");
    request.headers_mut().insert(
        AUTHORIZATION,
        HeaderValue::from_str(&authorization)
            .map_err(|_| Refusal::from_error(Error::Config("the access token is not a header")))?,
    );
    request.headers_mut().insert(
        "dpop",
        HeaderValue::from_str(&proof)
            .map_err(|_| Refusal::from_error(Error::Config("the DPoP proof is not a header")))?,
    );
    request.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&request_id)
            .map_err(|_| Refusal::from_error(Error::Config("the request id is not a header")))?,
    );
    let timeout = options.connect_timeout.max(Duration::from_millis(1));
    match tokio::time::timeout(timeout, connect(request)).await {
        Err(_) => {
            let refusal =
                Refusal::from_error(Error::Network("the notice connection timed out".into()));
            warn!(
                req = %request_id,
                url = %ws_url,
                ms = started.elapsed().as_millis() as u64,
                error = %refusal.reason(),
                "notices upgrade failed"
            );
            Err(refusal)
        }
        Ok(Ok((socket, _))) => {
            debug!(
                req = %request_id,
                url = %ws_url,
                ms = started.elapsed().as_millis() as u64,
                "notices upgrade connected"
            );
            Ok(socket)
        }
        Ok(Err(error)) => {
            let refusal = Refusal::from_wire(error);
            warn!(
                req = %request_id,
                url = %ws_url,
                ms = started.elapsed().as_millis() as u64,
                error = %refusal.reason(),
                "notices upgrade failed"
            );
            Err(refusal)
        }
    }
}

enum ConnectionEnd {
    Stopped,
    Closed,
    CallerGone,
}

async fn read_socket(
    socket: &mut Socket,
    stop: &mut watch::Receiver<bool>,
    events: &mpsc::UnboundedSender<std::result::Result<Notice, Error>>,
    options: &NoticeOptions,
) -> ConnectionEnd {
    let period = options.ping_interval.max(Duration::from_millis(1));
    let mut ping = interval(period);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The first tick is immediate; one has already just connected.
    ping.tick().await;
    loop {
        tokio::select! {
            _ = stop_requested(stop) => return ConnectionEnd::Stopped,
            _ = ping.tick() => {
                // Any frame keeps the server's 90-second idle timer alive.
                debug!("notices ping");
                if socket.send(Message::Ping(Bytes::new())).await.is_err() {
                    warn!("notices ping could not be sent");
                    return ConnectionEnd::Closed;
                }
            }
            incoming = socket.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(notice) = parse_notice(&text) {
                            match &notice {
                                Notice::Space { space, rev } => {
                                    debug!(space = %space, rev = %rev, "notice received");
                                }
                                Notice::SpaceDeleted { space } => {
                                    debug!(space = %space, "space deleted notice received");
                                }
                                _ => {}
                            }
                            if events.send(Ok(notice)).is_err() {
                                return ConnectionEnd::CallerGone;
                            }
                        }
                    }
                    Some(Ok(Message::Pong(_))) => debug!("notices pong"),
                    Some(Ok(Message::Close(frame))) => {
                        debug!(frame = ?frame, "notices closed by the server");
                        return ConnectionEnd::Closed;
                    }
                    Some(Err(error)) => {
                        warn!(error = %error, "notices read failed");
                        return ConnectionEnd::Closed;
                    }
                    None => {
                        info!("notices stream ended");
                        return ConnectionEnd::Closed;
                    }
                    // Pings (answered by tungstenite) and anything else.
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

fn parse_notice(text: &str) -> Option<Notice> {
    #[derive(Deserialize)]
    struct Wire {
        #[serde(rename = "type")]
        kind: String,
        space: Option<String>,
        rev: Option<String>,
    }

    let wire: Wire = serde_json::from_str(text).ok()?;
    match wire.kind.as_str() {
        "space" => Some(Notice::Space {
            space: wire.space?,
            rev: wire.rev?,
        }),
        "spaceDeleted" => Some(Notice::SpaceDeleted { space: wire.space? }),
        _ => None,
    }
}

/// Open the websocket. A `wss` URL needs a process-wide rustls provider, and
/// rustls can't choose one when more than one is compiled in (ring for the
/// app, aws-lc-rs for reqwest): without it the handshake panics. Install ring,
/// as the app does; this is a no-op when a provider is already set.
async fn connect(
    request: tokio_tungstenite::tungstenite::handshake::client::Request,
) -> std::result::Result<
    (
        Socket,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    connect_async(request).await
}

async fn close(socket: &mut Socket) {
    // Best effort: the caller asked to stop, so don't wait on a slow peer.
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
}

/// Wait for the stop signal or `delay`, returning whether to stop.
async fn wait(stop: &mut watch::Receiver<bool>, delay: Duration) -> bool {
    tokio::select! {
        _ = stop_requested(stop) => true,
        _ = sleep(delay) => false,
    }
}

/// Resolve when the caller has asked to stop (or dropped the handle).
async fn stop_requested(stop: &mut watch::Receiver<bool>) -> bool {
    if *stop.borrow() {
        return true;
    }
    stop.changed().await.is_err()
}

fn next_backoff(current: Duration, max: Duration) -> Duration {
    let max = max.max(Duration::from_millis(1));
    let doubled = current.saturating_mul(2);
    doubled.min(max)
}

/// Spread a delay over [0.5, 1.0) of its value, so reconnects don't align.
fn jitter(delay: Duration) -> Duration {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64);
    let mut x = now ^ COUNTER.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed) | 1;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    let fraction = (x % 1000) as f64 / 1000.0;
    delay.mul_f64(0.5 + fraction * 0.5)
}

/// A failed connect attempt: either the server's HTTP answer or a transport
/// failure.
struct Refusal {
    status: Option<u16>,
    nonce: Option<String>,
    challenge: Option<String>,
    code: String,
    error: Option<Error>,
}

impl Refusal {
    fn from_error(error: Error) -> Refusal {
        Refusal {
            status: None,
            nonce: None,
            challenge: None,
            code: String::new(),
            error: Some(error),
        }
    }

    fn from_wire(error: tokio_tungstenite::tungstenite::Error) -> Refusal {
        match error {
            tokio_tungstenite::tungstenite::Error::Http(response) => {
                let status = response.status().as_u16();
                let nonce = header(&response, "DPoP-Nonce");
                let challenge = header(&response, "WWW-Authenticate");
                // Only the server's error code is kept, never its body.
                let code = response
                    .body()
                    .as_ref()
                    .and_then(|body| serde_json::from_slice::<serde_json::Value>(body).ok())
                    .and_then(|body| {
                        body.get("error")
                            .and_then(|error| error.as_str())
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| "http_error".to_owned());
                Refusal {
                    status: Some(status),
                    nonce,
                    challenge,
                    code,
                    error: None,
                }
            }
            other => Refusal::from_error(Error::Network(other.to_string())),
        }
    }

    fn is_nonce_challenge(&self) -> bool {
        matches!(self.status, Some(400 | 401))
            && (self.code == "use_dpop_nonce"
                || self
                    .challenge
                    .as_deref()
                    .is_some_and(|challenge| challenge.contains("use_dpop_nonce")))
    }

    /// A short description for a log line: status and XRPC error name, or the
    /// transport error. Safe to print; never a body or token.
    fn reason(&self) -> String {
        match self.status {
            Some(status) if self.code.is_empty() => format!("HTTP {status}"),
            Some(status) => format!("HTTP {status} {}", self.code),
            None => self
                .error
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "the notice connection failed".to_owned()),
        }
    }

    fn into_error(self) -> Error {
        match self.status {
            Some(status) => Error::OAuth {
                status,
                error: self.code,
            },
            None => self
                .error
                .unwrap_or(Error::Protocol("the notice connection failed")),
        }
    }
}

fn header<B>(
    response: &tokio_tungstenite::tungstenite::http::Response<B>,
    name: &str,
) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_wss_connection_fails_cleanly_without_a_provider_set_by_the_caller() {
        // A listener that is not TLS: the handshake must fail with an error,
        // not panic for want of a rustls provider (as the CLI did).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                drop(stream);
            }
        });
        let request = format!("wss://127.0.0.1:{port}/notices")
            .into_client_request()
            .unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(5), connect(request))
            .await
            .expect("the handshake ended in time");
        assert!(outcome.is_err());
    }

    #[test]
    fn only_known_notices_are_yielded() {
        assert_eq!(
            parse_notice(r#"{"type":"space","space":"at:space/x/y/z","rev":"r"}"#),
            Some(Notice::Space {
                space: "at:space/x/y/z".into(),
                rev: "r".into(),
            })
        );
        assert_eq!(
            parse_notice(r#"{"type":"other","space":"a","rev":"r"}"#),
            None
        );
        assert_eq!(parse_notice(r#"{"type":"space","space":"a"}"#), None);
        assert_eq!(
            parse_notice(r#"{"type":"spaceDeleted","space":"a"}"#),
            Some(Notice::SpaceDeleted { space: "a".into() })
        );
        assert_eq!(parse_notice(r#"{"type":"spaceDeleted"}"#), None);
        assert_eq!(parse_notice("not json"), None);
    }

    #[test]
    fn backoff_doubles_and_is_capped() {
        let start = Duration::from_millis(100);
        let max = Duration::from_millis(350);
        assert_eq!(next_backoff(start, max), Duration::from_millis(200));
        assert_eq!(next_backoff(Duration::from_millis(200), max), max);
        assert_eq!(next_backoff(max, max), max);
    }

    #[test]
    fn jitter_stays_within_the_delay() {
        for _ in 0..100 {
            let delay = Duration::from_secs(10);
            let jittered = jitter(delay);
            assert!(jittered >= delay / 2, "{jittered:?}");
            assert!(jittered <= delay, "{jittered:?}");
        }
    }
}
