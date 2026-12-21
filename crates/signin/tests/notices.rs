//! The live-update client against a stand-in relay (the Durable Object in
//! `cloudflare/clients/src/notices.js`, which its own tests cover): the
//! socket is signed with the install key, pings are answered, a watch is
//! taken before the webhook is given out, notices come through, and after a
//! drop it reconnects and tells the relay its tokens again.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use atproto_identity::key::{KeyType, generate_key};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use signin::{InstallRecord, MemoryStorage, Notice, NoticeOptions, SignIn, Storage, Vault};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

const HOST: &str = "client-abcdabcdabcd.narwhal.at";
const SPACE: &str = "at:space/did:plc:someone/email.atmos.mailbox/primary";

/// An open socket on the relay: what to send it, and its task.
type Open = (mpsc::UnboundedSender<String>, tokio::task::JoinHandle<()>);

#[derive(Default)]
struct Seen {
    authorizations: Vec<String>,
    watches: Vec<(String, String)>,
    pings: usize,
}

/// A relay that answers like the Durable Object: `ping` → `pong`, a watch →
/// `watching`. `push` sends a frame to every open socket; `drop_all` cuts them.
struct Relay {
    addr: SocketAddr,
    seen: Arc<Mutex<Seen>>,
    sockets: Arc<Mutex<Vec<Open>>>,
    accept: tokio::task::JoinHandle<()>,
}

impl Relay {
    async fn start() -> Relay {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let (seen_in, sockets_in) = (Arc::clone(&seen), Arc::clone(&sockets));
        let accept = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let seen = Arc::clone(&seen_in);
                let header_seen = Arc::clone(&seen_in);
                let callback = move |request: &Request, response: Response| {
                    let auth = request
                        .headers()
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned();
                    header_seen.lock().unwrap().authorizations.push(auth);
                    Ok(response)
                };
                let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, callback).await
                else {
                    continue;
                };
                let (push, mut pushed) = mpsc::unbounded_channel::<String>();
                let task = tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            frame = pushed.recv() => match frame {
                                Some(frame) => { let _ = socket.send(Message::text(frame)).await; }
                                None => break,
                            },
                            incoming = socket.next() => match incoming {
                                Some(Ok(Message::Text(text))) if text.as_str() == "ping" => {
                                    seen.lock().unwrap().pings += 1;
                                    let _ = socket.send(Message::text("pong")).await;
                                }
                                Some(Ok(Message::Text(text))) => {
                                    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                                    if value["type"] == "watch" {
                                        let space = value["space"].as_str().unwrap().to_owned();
                                        let token = value["token"].as_str().unwrap().to_owned();
                                        seen.lock().unwrap().watches.push((space.clone(), token));
                                        let reply = serde_json::json!({"type": "watching", "space": space});
                                        let _ = socket.send(Message::text(reply.to_string())).await;
                                    }
                                }
                                Some(Ok(_)) => {}
                                _ => break,
                            },
                        }
                    }
                });
                sockets_in.lock().unwrap().push((push, task));
            }
        });
        Relay {
            addr,
            seen,
            sockets,
            accept,
        }
    }

    fn push(&self, frame: serde_json::Value) {
        for (push, _) in self.sockets.lock().unwrap().iter() {
            let _ = push.send(frame.to_string());
        }
    }

    fn drop_all(&self) {
        for (_, task) in self.sockets.lock().unwrap().drain(..) {
            task.abort();
        }
    }

    fn stop(&self) {
        self.accept.abort();
        self.drop_all();
    }
}

fn registered() -> Arc<SignIn> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let key = generate_key(KeyType::P256Private).unwrap();
    let storage = MemoryStorage::new();
    storage
        .save(&Vault {
            install: Some(InstallRecord {
                domain: "narwhal.at".into(),
                key: key.to_string(),
                hostname: Some(HOST.into()),
            }),
            accounts: Default::default(),
        })
        .unwrap();
    Arc::new(SignIn::new("narwhal.at", Arc::new(storage)).unwrap())
}

fn options(relay: &Relay) -> NoticeOptions {
    NoticeOptions {
        ping_interval: Duration::from_millis(100),
        silence: Duration::from_secs(5),
        backoff_start: Duration::from_millis(20),
        backoff_max: Duration::from_millis(100),
        reset_after: Duration::from_secs(60),
        connect_timeout: Duration::from_secs(5),
        watch_timeout: Duration::from_millis(500),
        url: Some(format!("ws://{}/notices", relay.addr)),
    }
}

async fn next(notices: &mut signin::Notices) -> Notice {
    tokio::time::timeout(Duration::from_secs(5), notices.next())
        .await
        .expect("a notice in time")
        .expect("the connection is running")
        .expect("no error")
}

fn claims(authorization: &str) -> serde_json::Value {
    let token = authorization
        .strip_prefix("Bearer ")
        .expect("a bearer token");
    let payload = token.split('.').nth(1).unwrap();
    serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn the_socket_carries_watches_and_notices_and_comes_back() {
    let relay = Relay::start().await;
    let client = registered();
    let mut notices = client.notices_with(options(&relay)).unwrap();
    assert_eq!(next(&mut notices).await, Notice::Connected);

    // Signed by the install key, for the install's own URL.
    let auth = relay.seen.lock().unwrap().authorizations[0].clone();
    let claims = claims(&auth);
    assert_eq!(claims["aud"], format!("https://{HOST}/notices"));
    assert_eq!(claims["htm"], "GET");

    // The webhook is given out only once the relay has the token.
    let watcher = notices.watcher().expect("a relay connection has a watcher");
    let (endpoint, token) = watcher.notify(SPACE).await.expect("the relay took it");
    assert_eq!(endpoint, format!("https://{HOST}"));
    assert_eq!(
        relay.seen.lock().unwrap().watches,
        vec![(SPACE.to_owned(), token.clone())]
    );
    // The same token for the same space, every time.
    assert_eq!(watcher.notify(SPACE).await.unwrap().1, token);

    relay.push(serde_json::json!({"type": "space", "space": SPACE, "rev": "3mabc22"}));
    assert_eq!(
        next(&mut notices).await,
        Notice::Space {
            space: SPACE.into(),
            rev: "3mabc22".into()
        }
    );
    relay
        .push(serde_json::json!({"type": "registrationExpired", "space": SPACE, "rev": "3mabc23"}));
    assert_eq!(
        next(&mut notices).await,
        Notice::RegistrationExpired {
            space: SPACE.into()
        }
    );

    // Pings go out and are answered.
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(relay.seen.lock().unwrap().pings >= 1);

    // A drop: it says so, comes back, and tells the relay its token again.
    relay.drop_all();
    assert_eq!(next(&mut notices).await, Notice::Disconnected);
    assert_eq!(next(&mut notices).await, Notice::Connected);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let watches = relay.seen.lock().unwrap().watches.clone();
    assert_eq!(watches.last(), Some(&(SPACE.to_owned(), token.clone())));

    // With the relay gone, no webhook: the worker registers none and polls.
    relay.stop();
    assert_eq!(next(&mut notices).await, Notice::Disconnected);
    let started = std::time::Instant::now();
    assert_eq!(watcher.notify(SPACE).await, None);
    assert!(started.elapsed() < Duration::from_secs(2));

    notices.stop();
}

#[tokio::test]
async fn an_unregistered_install_has_a_quiet_connection() {
    let client = Arc::new(SignIn::new("narwhal.at", Arc::new(MemoryStorage::new())).unwrap());
    let mut notices = client.notices().unwrap();
    assert!(notices.watcher().is_none());
    let waited = tokio::time::timeout(Duration::from_millis(100), notices.next()).await;
    assert!(waited.is_err(), "a quiet connection yields nothing");
}
