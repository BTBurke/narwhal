//! The sign-in flow and the authenticated request helper.
//!
//! See the crate docs. Every request to the authorization server carries a
//! DPoP proof; the latest `DPoP-Nonce` is kept and used on the next request,
//! and a `use_dpop_nonce` answer is retried exactly once with the nonce it
//! carries.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use atproto_identity::key::{KeyData, KeyType, generate_key, identify_key};
use atproto_oauth::dpop::{auth_dpop, dpop_with_nonce, request_dpop};
use atproto_oauth::pkce;
use bytes::Bytes;
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tracing::{Instrument, debug, info, warn};

use crate::clock::{Clock, SystemClock};
use crate::error::{Error, Result};
use crate::storage::{Record, Storage};

/// The only client the server accepts (`authz::APP_CLIENT_ID`).
pub const CLIENT_ID: &str = "atmosphere-mail-desktop";

/// Refresh this long before the access token expires, so a request that leaves
/// as the old token lapses still has the new one.
pub const REFRESH_SKEW_SECS: i64 = 60;

const SCOPE: &str = "atproto";
const DEFAULT_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Longer than the server gives the PDS (`UPLOAD_TIMEOUT` there), plus the
/// way here on a slow connection.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CALLBACK_BYTES: usize = 16 * 1024;

const SUCCESS_PAGE: &str = "Signed in. You can close this window and return to Atmosphere Mail.\n";
const FAILURE_PAGE: &str = "Sign-in failed. You can close this window and try again.\n";

/// What to open in the browser, and where the browser will come back.
///
/// `url` is `/oauth/authorize?request_uri=...&client_id=...` at the sign-in
/// server; `redirect_uri` is this sign-in's loopback callback. Both are handed
/// to the opener and are not secrets (the one-time code is not in either).
#[derive(Clone)]
pub struct Authorize {
    /// The URL to open in the system browser.
    pub url: String,
    /// The loopback URI the browser will be redirected back to.
    pub redirect_uri: String,
}

/// Who the client is signed in as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    /// The account's DID.
    pub did: String,
    /// The sign-in server.
    pub server: String,
}

/// The client of the sign-in server.
///
/// One `SignIn` manages one account at a time: `sign_in` (or `restore`) puts
/// its [`Record`] in memory, and `request`/refresh keep it current.
pub struct SignIn {
    server: String,
    storage: Arc<dyn Storage>,
    http: reqwest::Client,
    clock: Arc<dyn Clock>,
    callback_timeout: Duration,
    /// `(server, nonce)`; the latest `DPoP-Nonce` seen from the server.
    nonce: Mutex<Option<String>>,
    account: Mutex<Option<Account>>,
    /// Serialises refreshes so a rotated refresh token is never sent twice.
    refresh_lock: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
struct Account {
    storage_key: String,
    key: KeyData,
    record: Record,
}

/// An answer from the server, body included so a nonce challenge can be read.
struct Wire {
    status: StatusCode,
    nonce: Option<String>,
    challenge: Option<String>,
    body: Vec<u8>,
}

/// The part of a response the app needs: a status and a JSON body.
pub struct Response {
    status: StatusCode,
    body: Vec<u8>,
}

impl std::fmt::Debug for Response {
    /// Deliberately doesn't print the body: it can carry a delegation token.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status.as_u16())
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl Response {
    /// The HTTP status.
    pub fn status(&self) -> u16 {
        self.status.as_u16()
    }

    /// Whether the status is 2xx.
    pub fn is_success(&self) -> bool {
        self.status.is_success()
    }

    /// The raw body.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Parse the body as JSON.
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(|_| Error::Protocol("the answer was not JSON"))
    }
}

impl SignIn {
    /// A client of `server` (`https://mail.example.com`), storing sessions
    /// through `storage` and deciding expiry by the system clock.
    pub fn new(server: impl Into<String>, storage: Arc<dyn Storage>) -> Result<SignIn> {
        let server = normalize_server(&server.into())?;
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("atmosphere-mail/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| Error::Config("could not build the HTTP client"))?;
        Ok(SignIn {
            server,
            storage,
            http,
            clock: Arc::new(SystemClock),
            callback_timeout: DEFAULT_CALLBACK_TIMEOUT,
            nonce: Mutex::new(None),
            account: Mutex::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// Use `clock` for access-token expiry (tests set a [`ManualClock`]).
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> SignIn {
        self.clock = clock;
        self
    }

    /// How long the loopback listener waits for the browser.
    pub fn with_callback_timeout(mut self, timeout: Duration) -> SignIn {
        self.callback_timeout = timeout;
        self
    }

    /// The server this client talks to (no trailing slash).
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Sign `handle`'s account in.
    ///
    /// Pushes the authorization request, hands the URL to `open` (the app
    /// opens the system browser; a test follows the redirect itself), waits
    /// for the loopback callback, then redeems the code. On success the record
    /// is saved under `account` and this client uses it.
    pub async fn sign_in<F>(&self, account: &str, handle: &str, open: F) -> Result<SignedIn>
    where
        F: FnOnce(&Authorize) -> Result<()>,
    {
        let span = tracing::info_span!("sign_in", handle = %handle);
        self.sign_in_inner(account, handle, open)
            .instrument(span)
            .await
    }

    async fn sign_in_inner<F>(&self, account: &str, handle: &str, open: F) -> Result<SignedIn>
    where
        F: FnOnce(&Authorize) -> Result<()>,
    {
        debug!("sign-in started");
        if account.is_empty() {
            return Err(Error::Config("the account name is empty"));
        }
        if handle.is_empty() {
            return Err(Error::Config("the handle is empty"));
        }

        let key = generate_key(KeyType::P256Private)
            .map_err(|_| Error::Config("could not make a DPoP key"))?;
        let (verifier, challenge) = pkce::generate();
        // The callback's `state`: a second random value, not the verifier.
        let (state, _) = pkce::generate();

        // A fresh loopback port for this sign-in: the server accepts any port
        // on 127.0.0.1 or [::1] (RFC 8252).
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|error| Error::Network(format!("could not listen on loopback: {error}")))?;
        let port = listener
            .local_addr()
            .map_err(|error| Error::Network(format!("could not read the loopback port: {error}")))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");

        let form = [
            ("client_id", CLIENT_ID),
            ("response_type", "code"),
            ("redirect_uri", redirect_uri.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("scope", SCOPE),
            ("state", state.as_str()),
            ("login_hint", handle),
        ];
        let wire = self
            .send_form(&format!("{}/oauth/par", self.server), &form, &key, None)
            .await?;
        let pushed = self.success_json(&wire)?;
        let request_uri = pushed["request_uri"]
            .as_str()
            .ok_or(Error::Protocol("the pushed request has no request_uri"))?
            .to_owned();

        let authorize = Authorize {
            url: self.authorize_url(&request_uri)?,
            redirect_uri: redirect_uri.clone(),
        };
        debug!("authorization request pushed");
        open(&authorize)?;
        debug!("sign-in browser opened");

        let callback = self.await_callback(&listener, &state).await?;
        info!("sign-in callback received");

        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", CLIENT_ID),
            ("code", callback.code.as_str()),
            ("code_verifier", verifier.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
        ];
        let wire = self
            .send_form(&format!("{}/oauth/token", self.server), &form, &key, None)
            .await?;
        let tokens = self.parse_tokens(&wire, false)?;
        let did = tokens
            .sub
            .ok_or(Error::Protocol("the token answer has no subject"))?;

        let record = Record {
            server: self.server.clone(),
            did: did.clone(),
            dpop_key: key.to_string(),
            access_token: tokens.access_token,
            access_expires_at: self.clock.now() + tokens.expires_in,
            refresh_token: tokens.refresh_token,
        };
        self.storage.save(account, &record)?;
        *lock(&self.account) = Some(Account {
            storage_key: account.to_owned(),
            key,
            record: record.clone(),
        });
        debug!(did = %did, "signed in");

        Ok(SignedIn {
            did,
            server: self.server.clone(),
        })
    }

    /// Use the record stored under `account`, if there is one for this server.
    ///
    /// Returns `None` when the record is missing or belongs to another server;
    /// a malformed record is an error.
    pub fn restore(&self, account: &str) -> Result<Option<SignedIn>> {
        let Some(record) = self.storage.load(account)? else {
            return Ok(None);
        };
        if record.server != self.server {
            return Ok(None);
        }
        let key = identify_key(&record.dpop_key)
            .map_err(|_| Error::Corrupt("the stored DPoP key is unreadable"))?;
        if !matches!(
            key.key_type(),
            KeyType::P256Private | KeyType::K256Private | KeyType::Ed25519Private
        ) {
            return Err(Error::BadKey);
        }
        let signed = SignedIn {
            did: record.did.clone(),
            server: record.server.clone(),
        };
        *lock(&self.account) = Some(Account {
            storage_key: account.to_owned(),
            key,
            record,
        });
        Ok(Some(signed))
    }

    /// Forget `account`'s record and, if it is the current one, the session.
    pub fn sign_out(&self, account: &str) -> Result<()> {
        self.storage.delete(account)?;
        let mut current = lock(&self.account);
        if current
            .as_ref()
            .is_some_and(|signed_in| signed_in.storage_key == account)
        {
            *current = None;
        }
        Ok(())
    }

    /// Make an authenticated request: `Authorization: DPoP <access>` and a
    /// proof over `method` and `url`.
    ///
    /// The access token is refreshed first when it is due. A nonce challenge
    /// is retried once. `url` must be on the configured server, so the access
    /// token is never sent elsewhere.
    pub async fn request(&self, method: &str, url: &str) -> Result<Response> {
        self.send(method, url, None, REQUEST_TIMEOUT).await
    }

    /// Like [`SignIn::request`], with a JSON body sent as
    /// `Content-Type: application/json`. The same proof, refresh and
    /// nonce-retry rules apply; the proof covers the method and URL, as DPoP
    /// asks.
    pub async fn request_json(
        &self,
        method: &str,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<Response> {
        let body =
            serde_json::to_vec(body).map_err(|_| Error::Config("the request body is not JSON"))?;
        self.send(
            method,
            url,
            Some(("application/json", body.into())),
            REQUEST_TIMEOUT,
        )
        .await
    }

    /// POST `bytes` as `content_type`, with time for a large upload. A small
    /// request goes first, so the upload carries a current DPoP nonce: a
    /// challenge would otherwise mean sending it twice, or a connection the
    /// server closes while we are still sending.
    pub async fn upload(
        &self,
        url: &str,
        content_type: &'static str,
        bytes: Vec<u8>,
    ) -> Result<Response> {
        let session = format!("{}/xrpc/com.atproto.server.getSession", self.server);
        self.request("GET", &session).await?;
        let body = Some((content_type, bytes.into()));
        self.send("POST", url, body, UPLOAD_TIMEOUT).await
    }

    async fn send(
        &self,
        method: &str,
        url: &str,
        body: Option<(&'static str, Bytes)>,
        timeout: Duration,
    ) -> Result<Response> {
        let method = Method::from_bytes(method.as_bytes())
            .map_err(|_| Error::Config("not an HTTP method"))?;
        if !self.on_server(url) {
            return Err(Error::WrongServer);
        }
        let (key, token) = self.access().await?;
        let url = url.to_owned();
        let log_url = url.clone();
        let make = {
            let http = self.http.clone();
            let key = key.clone();
            let token = token.clone();
            let method = method.clone();
            let body = body.clone();
            move |nonce: Option<String>, request_id: String| {
                let http = http.clone();
                let key = key.clone();
                let token = token.clone();
                let method = method.clone();
                let url = url.clone();
                let body = body.clone();
                async move {
                    let proof = proof(&key, method.as_str(), &url, Some(&token), nonce.as_deref())?;
                    let mut request = http
                        .request(method, &url)
                        .timeout(timeout)
                        .header("Authorization", format!("DPoP {token}"))
                        .header("X-Request-Id", request_id)
                        .header("DPoP", proof);
                    if let Some((kind, body)) = body {
                        request = request.header("Content-Type", kind).body(body);
                    }
                    let response = request.send().await.map_err(network_error)?;
                    read_wire(response).await
                }
            }
        };
        let wire = self
            .retry_with_nonce(method.as_str(), log_url.as_str(), make)
            .await?;
        Ok(Response {
            status: wire.status,
            body: wire.body,
        })
    }

    /// The access token, refreshed first when it is due.
    pub(crate) async fn access(&self) -> Result<(KeyData, String)> {
        if let Some(found) = self.fresh_access() {
            return Ok(found);
        }
        // One refresher at a time: two requests must not send the same
        // refresh token (the second would end the grant).
        let _guard = self.refresh_lock.lock().await;
        if let Some(found) = self.fresh_access() {
            return Ok(found);
        }
        self.refresh().await
    }

    /// Refresh even though the access token looks current: the server has
    /// just refused it (a 401 at a resource request).
    pub(crate) async fn refresh_now(&self) -> Result<(KeyData, String)> {
        let _guard = self.refresh_lock.lock().await;
        self.refresh().await
    }

    fn fresh_access(&self) -> Option<(KeyData, String)> {
        let account = lock(&self.account);
        let account = account.as_ref()?;
        if self.clock.now().saturating_add(REFRESH_SKEW_SECS) < account.record.access_expires_at {
            Some((account.key.clone(), account.record.access_token.clone()))
        } else {
            None
        }
    }

    /// Redeem the refresh token, save the rotated one, then use the new access
    /// token. Nothing here reports a token.
    async fn refresh(&self) -> Result<(KeyData, String)> {
        let account = lock(&self.account).clone().ok_or(Error::NotSignedIn)?;
        debug!(did = %account.record.did, "token refresh due");
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", CLIENT_ID),
            ("refresh_token", account.record.refresh_token.as_str()),
        ];
        let wire = match self
            .send_form(
                &format!("{}/oauth/token", self.server),
                &form,
                &account.key,
                None,
            )
            .await
        {
            Ok(wire) => wire,
            Err(Error::SignInAgain) => {
                warn!(did = %account.record.did, "token refresh refused; sign in again");
                return Err(Error::SignInAgain);
            }
            Err(error) => {
                warn!(did = %account.record.did, error = %error, "token refresh failed");
                return Err(error);
            }
        };
        let status = wire.status.as_u16();
        let tokens = match self.parse_tokens(&wire, true) {
            Ok(tokens) => tokens,
            Err(Error::SignInAgain) => {
                warn!(status, "token refresh refused; sign in again");
                return Err(Error::SignInAgain);
            }
            Err(error) => {
                warn!(status, error = %error, "token refresh failed");
                return Err(error);
            }
        };
        if let Some(sub) = &tokens.sub
            && sub != &account.record.did
        {
            return Err(Error::Protocol("the refresh was for another account"));
        }

        let record = Record {
            access_token: tokens.access_token,
            access_expires_at: self.clock.now() + tokens.expires_in,
            refresh_token: tokens.refresh_token,
            ..account.record
        };
        // Save before the new access token is used: if this fails, the old
        // refresh token is already spent on the server, so report it rather
        // than pretend the session is healthy.
        self.storage.save(&account.storage_key, &record)?;
        let access = record.access_token.clone();
        *lock(&self.account) = Some(Account {
            storage_key: account.storage_key,
            key: account.key.clone(),
            record,
        });
        debug!(status, "token refreshed");
        Ok((account.key, access))
    }

    fn authorize_url(&self, request_uri: &str) -> Result<String> {
        let mut url = Url::parse(&format!("{}/oauth/authorize", self.server))
            .map_err(|_| Error::Config("the server URL is not a URL"))?;
        url.query_pairs_mut()
            .append_pair("request_uri", request_uri)
            .append_pair("client_id", CLIENT_ID);
        Ok(url.to_string())
    }

    fn on_server(&self, url: &str) -> bool {
        let (Ok(target), Ok(base)) = (Url::parse(url), Url::parse(&self.server)) else {
            return false;
        };
        target.scheme() == base.scheme()
            && target.host_str() == base.host_str()
            && target.port_or_known_default() == base.port_or_known_default()
            && target.username().is_empty()
    }

    /// POST a form with a DPoP proof, retrying once on a nonce challenge.
    async fn send_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        key: &KeyData,
        access: Option<&str>,
    ) -> Result<Wire> {
        let make = {
            let http = self.http.clone();
            let url = url.to_owned();
            let form: Vec<(String, String)> = form
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            let key = key.clone();
            let access = access.map(str::to_owned);
            move |nonce: Option<String>, request_id: String| {
                let http = http.clone();
                let url = url.clone();
                let form = form.clone();
                let key = key.clone();
                let access = access.clone();
                async move {
                    let proof = proof(&key, "POST", &url, access.as_deref(), nonce.as_deref())?;
                    let mut request = http
                        .post(&url)
                        .header("X-Request-Id", request_id)
                        .header("DPoP", proof);
                    if let Some(token) = &access {
                        request = request.header("Authorization", format!("DPoP {token}"));
                    }
                    let response = request.form(&form).send().await.map_err(network_error)?;
                    read_wire(response).await
                }
            }
        };
        self.retry_with_nonce("POST", url, make).await
    }

    /// One request, then one retry if the server asked for its nonce.
    async fn retry_with_nonce<F, Fut>(&self, method: &str, url: &str, make: F) -> Result<Wire>
    where
        F: Fn(Option<String>, String) -> Fut,
        Fut: Future<Output = Result<Wire>>,
    {
        let path = path_only(url);
        let cached = self.nonce();
        let request_id = new_request_id();
        let started = Instant::now();
        let wire = match make(cached, request_id.clone()).await {
            Ok(wire) => wire,
            Err(error) => {
                warn!(
                    req = %request_id,
                    method,
                    path = %path,
                    ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "request failed"
                );
                return Err(error);
            }
        };
        self.remember_nonce(wire.nonce.as_deref());
        debug!(
            req = %request_id,
            method,
            path = %path,
            status = wire.status.as_u16(),
            ms = started.elapsed().as_millis() as u64,
            nonce_retry = false,
            "request"
        );
        if !wire.status.is_success() && !wire.is_nonce_error() {
            warn!(
                req = %request_id,
                method,
                path = %path,
                status = wire.status.as_u16(),
                ms = started.elapsed().as_millis() as u64,
                "request refused"
            );
        }
        if !wire.is_nonce_error() {
            return Ok(wire);
        }
        let Some(fresh) = wire.nonce.clone() else {
            return Ok(wire);
        };
        let request_id = new_request_id();
        let started = Instant::now();
        let retry = match make(Some(fresh), request_id.clone()).await {
            Ok(wire) => wire,
            Err(error) => {
                warn!(
                    req = %request_id,
                    method,
                    path = %path,
                    ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "request failed"
                );
                return Err(error);
            }
        };
        self.remember_nonce(retry.nonce.as_deref());
        debug!(
            req = %request_id,
            method,
            path = %path,
            status = retry.status.as_u16(),
            ms = started.elapsed().as_millis() as u64,
            nonce_retry = true,
            "request"
        );
        if !retry.status.is_success() && !retry.is_nonce_error() {
            warn!(
                req = %request_id,
                method,
                path = %path,
                status = retry.status.as_u16(),
                ms = started.elapsed().as_millis() as u64,
                "request refused"
            );
        }
        Ok(retry)
    }

    /// The latest `DPoP-Nonce` the server sent.
    pub(crate) fn nonce(&self) -> Option<String> {
        lock(&self.nonce).clone()
    }

    /// Remember a `DPoP-Nonce` from a response, if it carried one.
    pub(crate) fn remember_nonce(&self, nonce: Option<&str>) {
        if let Some(nonce) = nonce {
            *lock(&self.nonce) = Some(nonce.to_owned());
        }
    }

    /// A DPoP proof for an authenticated request, shared by [`SignIn::request`]
    /// and the live-update websocket.
    pub(crate) fn proof_for(
        &self,
        key: &KeyData,
        method: &str,
        url: &str,
        token: &str,
        nonce: Option<&str>,
    ) -> Result<String> {
        proof(key, method, url, Some(token), nonce)
    }

    fn success_json(&self, wire: &Wire) -> Result<serde_json::Value> {
        if !wire.status.is_success() {
            return Err(self.oauth_error(wire));
        }
        serde_json::from_slice(&wire.body)
            .map_err(|_| Error::Protocol("the server's answer was not JSON"))
    }

    fn parse_tokens(&self, wire: &Wire, refreshing: bool) -> Result<Tokens> {
        if !wire.status.is_success() {
            let error = self.oauth_error(wire);
            return Err(match (error, refreshing) {
                // The grant is over: retrying with this token can't help, and
                // the server has already revoked it if it was reused.
                (Error::OAuth { error, .. }, true) if error == "invalid_grant" => {
                    Error::SignInAgain
                }
                (error, _) => error,
            });
        }
        serde_json::from_slice(&wire.body)
            .map_err(|_| Error::Protocol("the token answer was not JSON"))
    }

    fn oauth_error(&self, wire: &Wire) -> Error {
        let error = serde_json::from_slice::<serde_json::Value>(&wire.body)
            .ok()
            .and_then(|body| {
                body.get("error")
                    .and_then(|error| error.as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "unknown_error".to_owned());
        Error::OAuth {
            status: wire.status.as_u16(),
            error,
        }
    }

    /// Accept the one loopback request the browser makes, answer it with a
    /// plain page, and check its `state`.
    async fn await_callback(
        &self,
        listener: &TcpListener,
        expected_state: &str,
    ) -> Result<Callback> {
        let wait = self.callback(listener, expected_state);
        match tokio::time::timeout(self.callback_timeout, wait).await {
            Ok(result) => result,
            Err(_) => Err(Error::Timeout),
        }
    }

    async fn callback(&self, listener: &TcpListener, expected_state: &str) -> Result<Callback> {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| Error::Callback("the loopback listener failed"))?;
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            if buffer.len() > MAX_CALLBACK_BYTES {
                break;
            }
            let read = stream
                .read(&mut chunk)
                .await
                .map_err(|_| Error::Callback("the callback could not be read"))?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }

        let request = String::from_utf8_lossy(&buffer);
        let target = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .ok_or(Error::Callback("the callback was not an HTTP request"))?;
        let url = Url::parse(&format!("http://127.0.0.1{target}"))
            .map_err(|_| Error::Callback("the callback URL was malformed"))?;

        let mut code = None;
        let mut state = None;
        let mut error = None;
        let mut description = None;
        for (name, value) in url.query_pairs() {
            match name.as_ref() {
                "code" => code = Some(value.into_owned()),
                "state" => state = Some(value.into_owned()),
                "error" => error = Some(value.into_owned()),
                "error_description" => description = Some(value.into_owned()),
                _ => {}
            }
        }

        let path_ok = url.path() == "/callback";
        let state_ok = path_ok && error.is_none() && state.as_deref() == Some(expected_state);
        let ok = state_ok && code.is_some();
        let page = if ok { SUCCESS_PAGE } else { FAILURE_PAGE };
        let status = if ok { "200 OK" } else { "400 Bad Request" };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;

        if !path_ok {
            return Err(Error::Callback("the callback was not on /callback"));
        }
        if let Some(error) = error {
            // Only an error for this sign-in ends it.
            if state.as_deref() != Some(expected_state) {
                return Err(Error::StateMismatch);
            }
            return Err(Error::Refused(description.unwrap_or(error)));
        }
        if !state_ok {
            return Err(Error::StateMismatch);
        }
        let code = code.ok_or(Error::Callback("the callback had no code"))?;
        Ok(Callback { code })
    }
}

struct Callback {
    code: String,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
    #[serde(default)]
    sub: Option<String>,
}

impl Wire {
    fn is_nonce_error(&self) -> bool {
        if !matches!(self.status.as_u16(), 400 | 401) {
            return false;
        }
        let error = serde_json::from_slice::<serde_json::Value>(&self.body)
            .ok()
            .and_then(|body| {
                body.get("error")
                    .and_then(|error| error.as_str())
                    .map(str::to_owned)
            });
        error.as_deref() == Some("use_dpop_nonce")
            || self
                .challenge
                .as_deref()
                .is_some_and(|challenge| challenge.contains("use_dpop_nonce"))
    }
}

fn proof(
    key: &KeyData,
    method: &str,
    url: &str,
    access: Option<&str>,
    nonce: Option<&str>,
) -> Result<String> {
    let minted = match (access, nonce) {
        (Some(token), Some(nonce)) => dpop_with_nonce(key, method, url, Some(token), nonce),
        (Some(token), None) => request_dpop(key, method, url, token),
        (None, Some(nonce)) => dpop_with_nonce(key, method, url, None, nonce),
        (None, None) => auth_dpop(key, method, url),
    };
    minted
        .map(|(jwt, _, _)| jwt)
        .map_err(|_| Error::Config("could not mint a DPoP proof"))
}

async fn read_wire(response: reqwest::Response) -> Result<Wire> {
    let status = response.status();
    let nonce = header(&response, "DPoP-Nonce");
    let challenge = header(&response, "WWW-Authenticate");
    let body = response.bytes().await.map_err(network_error)?.to_vec();
    Ok(Wire {
        status,
        nonce,
        challenge,
        body,
    })
}

fn header(response: &reqwest::Response, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn network_error(error: reqwest::Error) -> Error {
    Error::Network(error.to_string())
}

fn normalize_server(server: &str) -> Result<String> {
    let url = Url::parse(server).map_err(|_| Error::Config("the server URL is not a URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::Config("the server URL must be http or https"));
    }
    if url.host_str().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
    {
        return Err(Error::Config(
            "the server URL must be an origin with no path",
        ));
    }
    Ok(server.trim_end_matches('/').to_owned())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The path of a URL, never its query string (requests carry codes and tokens
/// in query parameters on some endpoints).
fn path_only(url: &str) -> String {
    if let Ok(parsed) = Url::parse(url) {
        return parsed.path().to_owned();
    }
    url.split(['?', '#']).next().unwrap_or(url).to_owned()
}

/// A short random correlation id for one request to our server. It goes in
/// `X-Request-Id` and in the debug line; the server logs the same value.
pub(crate) fn new_request_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64);
    let mut x = now ^ COUNTER.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed) | 1;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    format!("{:012x}", x & 0xffff_ffff_ffff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::storage::MemoryStorage;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn client() -> SignIn {
        SignIn::new("https://mail.example.com", Arc::new(MemoryStorage::new()))
            .unwrap()
            .with_clock(Arc::new(ManualClock::new(0)))
    }

    #[tokio::test]
    async fn nonce_retry_is_one_round() {
        let client = client();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let wire = client
            .retry_with_nonce(
                "POST",
                "https://mail.example.com/oauth/token",
                move |nonce: Option<String>, _req: String| {
                    let counter = counter.clone();
                    async move {
                        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                            assert!(nonce.is_none());
                            Ok(Wire {
                                status: StatusCode::BAD_REQUEST,
                                nonce: Some("first".into()),
                                challenge: None,
                                body: br#"{"error":"use_dpop_nonce"}"#.to_vec(),
                            })
                        } else {
                            assert_eq!(nonce.as_deref(), Some("first"));
                            Ok(Wire {
                                status: StatusCode::OK,
                                nonce: Some("second".into()),
                                challenge: None,
                                body: b"{}".to_vec(),
                            })
                        }
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(wire.status, StatusCode::OK);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(client.nonce().as_deref(), Some("second"));
    }

    #[tokio::test]
    async fn a_second_challenge_is_not_retried_again() {
        let client = client();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let wire = client
            .retry_with_nonce(
                "POST",
                "https://mail.example.com/oauth/token",
                move |_nonce: Option<String>, _req: String| {
                    let counter = counter.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        Ok(Wire {
                            status: StatusCode::BAD_REQUEST,
                            nonce: Some("another".into()),
                            challenge: None,
                            body: br#"{"error":"use_dpop_nonce"}"#.to_vec(),
                        })
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(wire.status, StatusCode::BAD_REQUEST);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn server_urls_are_origins() {
        assert_eq!(
            normalize_server("https://mail.example.com/").unwrap(),
            "https://mail.example.com"
        );
        for bad in [
            "mail.example.com",
            "https://mail.example.com/path",
            "https://mail.example.com?x=1",
            "ftp://mail.example.com",
            "https://user@mail.example.com",
        ] {
            assert!(normalize_server(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tokens_only_go_to_the_configured_server() {
        let client = client();
        assert!(client.on_server("https://mail.example.com/xrpc/one?x=1"));
        for bad in [
            "https://elsewhere.example/xrpc/one",
            "http://mail.example.com/xrpc/one",
            "https://mail.example.com:8443/xrpc/one",
        ] {
            assert!(!client.on_server(bad), "{bad}");
        }
    }
}
