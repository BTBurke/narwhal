//! Live updates (`docs/signing-in.md`, "Live updates"): a websocket to the
//! install's own Durable Object, `wss://<install host>/notices`.
//!
//! [`SignIn::notices`] starts a task that keeps the connection open, signed
//! with the install key (no OAuth session: the relay holds none). It sends
//! `ping` every 30 seconds, which the relay answers without waking, and treats
//! a socket that has said nothing for three pings as gone. After a drop it
//! reconnects with jittered exponential backoff, so a deploy that closes
//! every socket doesn't bring them all back at once.
//!
//! The caller gets a [`Notices`] handle. [`Notices::next`] yields a
//! [`Notice`] until the loop ends; every (re)connect yields
//! [`Notice::Connected`], so the caller knows to catch up from its cursor
//! (notices sent while disconnected are lost); a drop yields
//! [`Notice::Disconnected`] first. [`Notices::stop`] ends the loop, and
//! dropping the handle does the same.
//!
//! [`Notices::watcher`] is how the sync worker registers the webhook: before
//! each `authorizeSpaceSync` it asks [`Watcher::notify`] for the endpoint and
//! the token to give, which tells the relay about the token first (the space
//! host confirms it with the relay before storing the registration). With no
//! connection it answers `None`, and the worker registers no webhook and
//! polls.
//!
//! No token or key appears in a log line, an error or `Debug` output.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tracing::{Instrument, debug, info, info_span, warn};

use crate::client::SignIn;
use crate::error::{Error, Result};
use crate::install;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Events = mpsc::UnboundedSender<std::result::Result<Notice, Error>>;

/// How a notice connection behaves. The defaults suit the app; tests shorten
/// them so a reconnect doesn't take real minutes.
#[derive(Clone, Debug)]
pub struct NoticeOptions {
    /// How often to send `ping`. Well under Cloudflare's 100-second idle
    /// timeout and a home router's NAT timeout.
    pub ping_interval: Duration,
    /// A socket silent this long (no pong, no notice) is taken for dead.
    pub silence: Duration,
    /// The first delay after a drop or failed connect.
    pub backoff_start: Duration,
    /// The longest delay between attempts.
    pub backoff_max: Duration,
    /// A connection open at least this long resets the backoff.
    pub reset_after: Duration,
    /// How long one connect attempt may take.
    pub connect_timeout: Duration,
    /// How long [`Watcher::notify`] waits for the relay to take a token.
    pub watch_timeout: Duration,
    /// Connect here instead of `wss://<install host>/notices` (tests). The
    /// signed request still names the install's own URL.
    pub url: Option<String>,
}

impl Default for NoticeOptions {
    fn default() -> NoticeOptions {
        NoticeOptions {
            ping_interval: Duration::from_secs(30),
            silence: Duration::from_secs(95),
            backoff_start: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            reset_after: Duration::from_secs(60),
            connect_timeout: Duration::from_secs(30),
            watch_timeout: Duration::from_secs(5),
            url: None,
        }
    }
}

/// What the app receives over the live-update connection.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Notice {
    /// The connection (re)opened. Catch up from the cursor: notices sent while
    /// it was down are lost.
    Connected,
    /// The connection closed; [`Notice::Connected`] follows when it reopens.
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
    /// The space host dropped the webhook registration: register again (a
    /// fresh `authorizeSpaceSync` does).
    RegistrationExpired {
        /// The space.
        space: String,
    },
}

/// What a [`Watcher`] asks of the connection task.
struct Watch {
    space: String,
    token: String,
    taken: oneshot::Sender<bool>,
}

/// Registers webhook tokens with the relay. Cheap to clone.
#[derive(Clone)]
pub struct Watcher {
    /// `https://<install host>`: the `notify.endpoint` the space host calls.
    endpoint: String,
    /// One token per space for as long as the app runs, so a reconnect can
    /// tell the relay again.
    tokens: Arc<Mutex<HashMap<String, String>>>,
    watches: mpsc::UnboundedSender<Watch>,
    timeout: Duration,
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watcher")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl Watcher {
    /// The webhook to give `authorizeSpaceSync` for `space`, as
    /// `(endpoint, token)`, once the relay holds the token; `None` while the
    /// connection is down (register no webhook, and poll).
    pub async fn notify(&self, space: &str) -> Option<(String, String)> {
        let token = {
            let mut tokens = self
                .tokens
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            tokens
                .entry(space.to_owned())
                .or_insert_with(atproto_oauth::workflow::generate_state)
                .clone()
        };
        let (taken, answer) = oneshot::channel();
        self.watches
            .send(Watch {
                space: space.to_owned(),
                token: token.clone(),
                taken,
            })
            .ok()?;
        match tokio::time::timeout(self.timeout, answer).await {
            Ok(Ok(true)) => Some((self.endpoint.clone(), token)),
            _ => {
                debug!(space = %space, "the relay didn't take the token; no webhook this time");
                None
            }
        }
    }

    fn known(&self) -> Vec<(String, String)> {
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(space, token)| (space.clone(), token.clone()))
            .collect()
    }
}

/// A running live-update connection.
pub struct Notices {
    events: mpsc::UnboundedReceiver<std::result::Result<Notice, Error>>,
    stop: watch::Sender<bool>,
    watcher: Option<Watcher>,
    // Held so a quiet connection's `next` waits instead of ending.
    _quiet: Option<Events>,
}

impl std::fmt::Debug for Notices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notices").finish_non_exhaustive()
    }
}

/// Feeds a [`Notices`] made by [`Notices::manual`].
pub type NoticeSender = Events;

impl Notices {
    /// A connection fed by hand, with no relay and no watcher: for tests of
    /// what the worker does with a notice.
    pub fn manual() -> (NoticeSender, Notices) {
        let (sender, events) = mpsc::unbounded_channel();
        let (stop, _) = watch::channel(false);
        let notices = Notices {
            events,
            stop,
            watcher: None,
            _quiet: Some(sender.clone()),
        };
        (sender, notices)
    }

    /// A connection fed by hand whose relay takes every token, giving out
    /// `endpoint` as the webhook: for tests of the worker's registrations.
    pub fn manual_relay(endpoint: &str) -> (NoticeSender, Notices) {
        let (sender, mut notices) = Notices::manual();
        let (watches, mut taken) = mpsc::unbounded_channel::<Watch>();
        tokio::spawn(async move {
            while let Some(watch) = taken.recv().await {
                let _ = watch.taken.send(true);
            }
        });
        notices.watcher = Some(Watcher {
            endpoint: endpoint.to_owned(),
            tokens: Arc::new(Mutex::new(HashMap::new())),
            watches,
            timeout: Duration::from_secs(5),
        });
        (sender, notices)
    }

    /// A connection that never yields: this install has no hostname yet.
    fn quiet() -> Notices {
        let (sender, notices) = Notices::manual();
        drop(sender);
        notices
    }

    /// The next event, or `None` once the loop has stopped.
    pub async fn next(&mut self) -> Option<Result<Notice>> {
        self.events.recv().await
    }

    /// Registers webhook tokens with the relay; `None` with no relay.
    pub fn watcher(&self) -> Option<Watcher> {
        self.watcher.clone()
    }

    /// Stop the connection and the reconnect loop.
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Notices {
    fn drop(&mut self) {
        self.stop();
    }
}

impl SignIn {
    /// Start the live-update connection with default options.
    pub fn notices(self: &Arc<Self>) -> Result<Notices> {
        self.notices_with(NoticeOptions::default())
    }

    /// Start the live-update connection with explicit options. Without a
    /// registered install it is a quiet one, and the worker polls.
    pub fn notices_with(self: &Arc<Self>, options: NoticeOptions) -> Result<Notices> {
        let Some(hostname) = self.install_host() else {
            info!("no install yet; no live updates");
            return Ok(Notices::quiet());
        };
        let url = options
            .url
            .clone()
            .unwrap_or_else(|| format!("wss://{hostname}/notices"));
        let (events, receiver) = mpsc::unbounded_channel();
        let (stop, stop_rx) = watch::channel(false);
        let (watches, watch_rx) = mpsc::unbounded_channel();
        let watcher = Watcher {
            endpoint: format!("https://{hostname}"),
            tokens: Arc::new(Mutex::new(HashMap::new())),
            watches,
            timeout: options.watch_timeout,
        };
        let task = Task {
            client: Arc::clone(self),
            hostname,
            url,
            options,
            events,
            watches: watch_rx,
            watcher: watcher.clone(),
        };
        tokio::spawn(task.run(stop_rx).instrument(info_span!("notices")));
        Ok(Notices {
            events: receiver,
            stop,
            watcher: Some(watcher),
            _quiet: None,
        })
    }
}

struct Task {
    client: Arc<SignIn>,
    hostname: String,
    url: String,
    options: NoticeOptions,
    events: Events,
    watches: mpsc::UnboundedReceiver<Watch>,
    watcher: Watcher,
}

enum ConnectionEnd {
    Stopped,
    Closed,
    CallerGone,
}

impl Task {
    async fn run(mut self, mut stop: watch::Receiver<bool>) {
        let start = self.options.backoff_start.max(Duration::from_millis(1));
        let mut backoff = start;
        loop {
            if *stop.borrow() {
                return;
            }
            match self.open().await {
                Ok(mut socket) => {
                    info!(install = %self.hostname, "notices connected");
                    if self.events.send(Ok(Notice::Connected)).is_err() {
                        return;
                    }
                    let connected_at = Instant::now();
                    match self.serve(&mut socket, &mut stop).await {
                        ConnectionEnd::Stopped => {
                            close(&mut socket).await;
                            return;
                        }
                        ConnectionEnd::CallerGone => return,
                        ConnectionEnd::Closed => {
                            info!("notices disconnected");
                            if self.events.send(Ok(Notice::Disconnected)).is_err() {
                                return;
                            }
                        }
                    }
                    if connected_at.elapsed() >= self.options.reset_after {
                        backoff = start;
                    }
                }
                Err(reason) => warn!(reason = %reason, "notices connection failed"),
            }
            let delay = jitter(backoff);
            info!(
                retry_in_ms = delay.as_millis() as u64,
                "notices reconnect scheduled"
            );
            // Watches that come in while down are answered at once: no relay,
            // no webhook.
            let wait = sleep(delay);
            tokio::pin!(wait);
            loop {
                tokio::select! {
                    _ = stop_requested(&mut stop) => return,
                    () = &mut wait => break,
                    watch = self.watches.recv() => match watch {
                        Some(watch) => { let _ = watch.taken.send(false); }
                        None => return,
                    },
                }
            }
            backoff = next_backoff(backoff, self.options.backoff_max);
        }
    }

    /// Connect, signed with the install key. A failure is a short safe reason.
    async fn open(&self) -> std::result::Result<Socket, String> {
        let (key, hostname) = self
            .client
            .install_identity()
            .map_err(|error| error.to_string())?
            .ok_or("this computer isn't registered any more")?;
        if hostname != self.hostname {
            return Err("the install changed".to_owned());
        }
        let token = install::notices_request(&key, &hostname, self.client.now())
            .map_err(|error| error.to_string())?;
        let mut request = self
            .url
            .as_str()
            .into_client_request()
            .map_err(|_| "the notice URL is not a websocket URL")?;
        request.headers_mut().insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| "the token is not a header")?,
        );
        let started = std::time::Instant::now();
        let timeout = self.options.connect_timeout.max(Duration::from_millis(1));
        match tokio::time::timeout(timeout, connect(request)).await {
            Err(_) => Err("the connection timed out".to_owned()),
            Ok(Ok((socket, response))) => {
                debug!(
                    ms = started.elapsed().as_millis() as u64,
                    ray = %ray(response.headers()),
                    "notices upgrade connected"
                );
                Ok(socket)
            }
            Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response))) => {
                // The status and the ray only: never the body.
                Err(format!(
                    "HTTP {} (ray {})",
                    response.status().as_u16(),
                    ray(response.headers())
                ))
            }
            Ok(Err(error)) => Err(error.to_string()),
        }
    }

    async fn serve(
        &mut self,
        socket: &mut Socket,
        stop: &mut watch::Receiver<bool>,
    ) -> ConnectionEnd {
        // The relay keeps tokens over a reconnect, but tell it again: one kept
        // past its lifetime would have gone.
        for (space, token) in self.watcher.known() {
            if send_watch(socket, &space, &token).await.is_err() {
                return ConnectionEnd::Closed;
            }
        }
        let mut waiting: HashMap<String, Vec<oneshot::Sender<bool>>> = HashMap::new();
        let period = self.options.ping_interval.max(Duration::from_millis(1));
        let mut ping = interval(period);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        ping.tick().await;
        let mut heard = Instant::now();
        let end = loop {
            tokio::select! {
                () = stop_requested(stop) => break ConnectionEnd::Stopped,
                _ = ping.tick() => {
                    if heard.elapsed() >= self.options.silence {
                        warn!("notices went silent");
                        break ConnectionEnd::Closed;
                    }
                    if socket.send(Message::text("ping")).await.is_err() {
                        break ConnectionEnd::Closed;
                    }
                }
                watch = self.watches.recv() => {
                    let Some(watch) = watch else { break ConnectionEnd::CallerGone };
                    if send_watch(socket, &watch.space, &watch.token).await.is_err() {
                        let _ = watch.taken.send(false);
                        break ConnectionEnd::Closed;
                    }
                    waiting.entry(watch.space).or_default().push(watch.taken);
                }
                incoming = socket.next() => {
                    heard = Instant::now();
                    match incoming {
                        Some(Ok(Message::Text(text))) => match parse(&text) {
                            Some(Wire::Watching(space)) => {
                                for taken in waiting.remove(&space).unwrap_or_default() {
                                    let _ = taken.send(true);
                                }
                            }
                            Some(Wire::Notice(notice)) => {
                                debug!(notice = ?notice, "notice received");
                                if self.events.send(Ok(notice)).is_err() {
                                    break ConnectionEnd::CallerGone;
                                }
                            }
                            Some(Wire::Pong) => {}
                            None => debug!("an unknown frame from the relay"),
                        },
                        Some(Ok(Message::Close(_))) | None => break ConnectionEnd::Closed,
                        Some(Err(error)) => {
                            warn!(error = %error, "notices read failed");
                            break ConnectionEnd::Closed;
                        }
                        Some(Ok(_)) => {}
                    }
                }
            }
        };
        for taken in waiting.into_values().flatten() {
            let _ = taken.send(false);
        }
        end
    }
}

async fn send_watch(socket: &mut Socket, space: &str, token: &str) -> std::result::Result<(), ()> {
    let frame = serde_json::json!({ "type": "watch", "space": space, "token": token });
    socket
        .send(Message::text(frame.to_string()))
        .await
        .map_err(|_| ())
}

/// A frame from the relay.
#[derive(Debug, PartialEq, Eq)]
enum Wire {
    Pong,
    Watching(String),
    Notice(Notice),
}

fn parse(text: &str) -> Option<Wire> {
    #[derive(Deserialize)]
    struct Frame {
        #[serde(rename = "type")]
        kind: String,
        space: Option<String>,
        rev: Option<String>,
    }

    if text == "pong" {
        return Some(Wire::Pong);
    }
    let frame: Frame = serde_json::from_str(text).ok()?;
    let space = frame.space?;
    Some(match frame.kind.as_str() {
        "watching" => Wire::Watching(space),
        "space" => Wire::Notice(Notice::Space {
            space,
            rev: frame.rev?,
        }),
        "spaceDeleted" => Wire::Notice(Notice::SpaceDeleted { space }),
        "registrationExpired" => Wire::Notice(Notice::RegistrationExpired { space }),
        _ => return None,
    })
}

fn ray(headers: &tokio_tungstenite::tungstenite::http::HeaderMap) -> String {
    headers
        .get("cf-ray")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("-")
        .chars()
        .take(64)
        .collect()
}

/// Open the websocket. A `wss` URL needs a process-wide rustls provider, and
/// rustls can't choose one when more than one is compiled in: install ring,
/// as the app does (a no-op when one is already set).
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

/// Resolve when the caller has asked to stop (or dropped the handle).
async fn stop_requested(stop: &mut watch::Receiver<bool>) {
    while !*stop.borrow_and_update() {
        if stop.changed().await.is_err() {
            return;
        }
    }
}

fn next_backoff(current: Duration, max: Duration) -> Duration {
    current
        .saturating_mul(2)
        .min(max.max(Duration::from_millis(1)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_wss_connection_fails_cleanly_without_a_provider_set_by_the_caller() {
        // A listener that is not TLS: the handshake must fail with an error,
        // not panic for want of a rustls provider.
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
    fn frames_from_the_relay_are_read() {
        assert_eq!(parse("pong"), Some(Wire::Pong));
        assert_eq!(
            parse(r#"{"type":"watching","space":"at:space/x"}"#),
            Some(Wire::Watching("at:space/x".into()))
        );
        assert_eq!(
            parse(r#"{"type":"space","space":"at:space/x","rev":"r"}"#),
            Some(Wire::Notice(Notice::Space {
                space: "at:space/x".into(),
                rev: "r".into(),
            }))
        );
        assert_eq!(
            parse(r#"{"type":"spaceDeleted","space":"a"}"#),
            Some(Wire::Notice(Notice::SpaceDeleted { space: "a".into() }))
        );
        assert_eq!(
            parse(r#"{"type":"registrationExpired","space":"a","rev":"r"}"#),
            Some(Wire::Notice(Notice::RegistrationExpired {
                space: "a".into()
            }))
        );
        assert_eq!(parse(r#"{"type":"space","space":"a"}"#), None);
        assert_eq!(parse(r#"{"type":"other","space":"a"}"#), None);
        assert_eq!(parse("not json"), None);
    }

    #[test]
    fn backoff_doubles_and_is_capped() {
        let max = Duration::from_millis(350);
        assert_eq!(
            next_backoff(Duration::from_millis(100), max),
            Duration::from_millis(200)
        );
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
