//! The sign-in flow, refresh, sign-out, and requests to the user's PDS.
//!
//! See the crate docs. Requests to the PDS carry a DPoP proof; the latest
//! `DPoP-Nonce` of each origin is kept and used on the next request to it,
//! and a `use_dpop_nonce` answer is retried exactly once with the nonce it
//! carries. The authorization server's own nonces are `atproto-oauth`'s
//! business.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use atproto_identity::egress::public_resolver;
use atproto_identity::key::{KeyData, KeyType, generate_key, identify_key, to_public};
use atproto_identity::model::Document;
use atproto_identity::redirect::validated_policy;
use atproto_identity::resolve::{
    HickoryDnsResolver, InnerIdentityResolver, SharedIdentityResolver,
};
use atproto_identity::traits::IdentityResolver as _;
use atproto_oauth::dpop::{dpop_with_nonce, request_dpop};
use atproto_oauth::errors::OAuthClientError;
use atproto_oauth::resources::{AuthorizationServer, oauth_authorization_server, pds_resources};
use atproto_oauth::workflow::{
    OAuthClient, OAuthRequest, OAuthRequestState, TokenResponse, TokenTypeHint, generate_state,
    oauth_complete, oauth_init, oauth_refresh, oauth_revoke,
};
use bytes::Bytes;
use reqwest::{Method, StatusCode, Url};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tracing::{Instrument, debug, info, warn};

use crate::clock::{Clock, SystemClock};
use crate::error::{Error, Result};
use crate::install;
use crate::storage::{InstallRecord, Session, Storage, Summary, Vault};

/// Refresh this long before the access token expires, so a request that leaves
/// as the old token lapses still has the new one.
pub const REFRESH_SKEW_SECS: i64 = 60;

const DEFAULT_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Time for a large message on a slow connection.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_CALLBACK_BYTES: usize = 16 * 1024;
/// How long a begun sign-in's request is good for, at most.
const REQUEST_LIFETIME_SECS: i64 = 600;
/// The wait before trying again once when the authorization server refuses
/// our client assertion: its `iat` may be a fraction of a second ahead of the
/// server's clock (issue 08f6d83), which the next second fixes.
const ASSERTION_RETRY: Duration = Duration::from_millis(1100);

const SUCCESS_PAGE: &str = "Signed in. You can close this window and return to Narwhal.\n";
const FAILURE_PAGE: &str = "Sign-in failed. You can close this window and try again.\n";

/// What we ask each user's PDS for: identity, reading and appending to the
/// comail mailbox space (records and message blobs), and queueing outgoing
/// mail. The install service's metadata lists the same string.
pub fn scope() -> String {
    const COLLECTIONS: [&str; 6] = [
        "email.atmos.message",
        "email.atmos.messageStateRevision",
        "email.atmos.messageStateOperation",
        "email.atmos.folderRevision",
        "email.atmos.folderOperation",
        "email.atmos.submissionIntent",
    ];
    let mut space = String::from("space:email.atmos.mailbox?skey=primary");
    for collection in COLLECTIONS {
        space.push_str("&collection=");
        space.push_str(collection);
    }
    space.push_str("&action=read&action=create");
    format!("atproto blob:message/rfc822 {space}")
}

/// What to open in the browser: the install's `/oauth/start`, which sends it
/// on to the PDS. Not a secret (no code is in it), but it is a sign-in link:
/// it is logged only as the install's hostname.
#[derive(Clone)]
pub struct Authorize {
    /// The URL to open in the system browser.
    pub url: String,
}

/// Where a sign-in has got to, for the app to show while the user waits:
/// everything before the browser opens takes a few seconds of network.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Progress {
    /// Making and registering the install's key: the first sign-in only.
    SettingUp,
    /// Resolving the handle to its DID document and PDS.
    FindingAccount,
    /// Asking the PDS where it signs people in.
    Contacting,
    /// Pushing the request, then opening the browser at the authorization
    /// server, by its host (`bsky.social`, `selfhosted.social`).
    OpeningBrowser {
        /// The authorization server's host.
        host: String,
    },
    /// The browser opened; waiting for the user to approve.
    WaitingForBrowser,
    /// The browser came back; redeeming the code.
    Finishing,
}

/// Who the client is signed in as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    /// The account's DID.
    pub did: String,
    /// Its PDS, where reads and writes go.
    pub pds: String,
}

/// The install's OAuth client: signs accounts in at their PDS, keeps their
/// sessions, and makes requests with them.
///
/// One `SignIn` serves one account at a time: `sign_in` (or `restore`) picks
/// it, and `request`/refresh keep its session current.
pub struct SignIn {
    domain: String,
    storage: Arc<dyn Storage>,
    http: reqwest::Client,
    /// Made on first use, inside the async runtime its DNS resolver needs.
    resolver: std::sync::OnceLock<SharedIdentityResolver>,
    clock: Arc<dyn Clock>,
    callback_timeout: Duration,
    /// The vault, once something needed it: opened lazily so a launch never
    /// brings up a keyring prompt by itself.
    vault: Mutex<Option<Vault>>,
    /// The account in use: its name and what the summary says of it.
    current: Mutex<Option<(String, SignedIn)>>,
    /// The latest `DPoP-Nonce` by origin.
    nonces: Mutex<HashMap<String, String>>,
    /// Serialises refreshes so a rotated refresh token is never sent twice.
    refresh_lock: tokio::sync::Mutex<()>,
    /// An account looked up ahead of a sign-in ([`SignIn::look_up`]).
    looked_up: Mutex<Option<LookedUp>>,
}

/// How long a lookup made ahead of a sign-in is used for.
const LOOKUP_KEPT: Duration = Duration::from_secs(10 * 60);

/// What a sign-in learns before it pushes its request: the account's DID
/// document, its PDS and the PDS's authorization server.
#[derive(Clone)]
struct LookedUp {
    subject: String,
    at: Instant,
    document: Document,
    pds: String,
    server: AuthorizationServer,
}

/// An answer from the PDS, body included so a nonce challenge can be read.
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
    /// A client registering with the install service at `domain`
    /// (`narwhal.at`: registration at `clients.narwhal.at`, the install at
    /// `<label>.narwhal.at`), keeping its secrets through `storage`.
    pub fn new(domain: impl Into<String>, storage: Arc<dyn Storage>) -> Result<SignIn> {
        let domain = normalize_domain(&domain.into())?;
        // Handles, DID documents and PDS metadata all name hosts someone else
        // chose: connect only to public addresses, and check each redirect.
        let http = reqwest::Client::builder()
            .dns_resolver(Arc::new(public_resolver()))
            .redirect(validated_policy())
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("narwhal/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| Error::Config("could not build the HTTP client"))?;
        Ok(SignIn {
            domain,
            storage,
            http,
            resolver: std::sync::OnceLock::new(),
            clock: Arc::new(SystemClock),
            callback_timeout: DEFAULT_CALLBACK_TIMEOUT,
            vault: Mutex::new(None),
            current: Mutex::new(None),
            nonces: Mutex::new(HashMap::new()),
            refresh_lock: tokio::sync::Mutex::new(()),
            looked_up: Mutex::new(None),
        })
    }

    /// Use `clock` for expiry and signed requests (tests set a
    /// [`ManualClock`](crate::ManualClock)).
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> SignIn {
        self.clock = clock;
        self
    }

    /// Use `http` for every request instead of the hardened client, which
    /// connects only to public addresses: for tests against a local PDS.
    pub fn with_http_client(mut self, http: reqwest::Client) -> SignIn {
        self.http = http;
        self
    }

    /// How long the loopback listener waits for the browser.
    pub fn with_callback_timeout(mut self, timeout: Duration) -> SignIn {
        self.callback_timeout = timeout;
        self
    }

    /// The install service's domain.
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// The install's hostname, if it has registered. Never opens the vault.
    pub fn install_host(&self) -> Option<String> {
        if let Some(vault) = lock(&self.vault).as_ref() {
            return vault.install.as_ref().and_then(|i| i.hostname.clone());
        }
        self.summary().ok().flatten().and_then(|s| s.hostname)
    }

    /// The PDS of the account in use.
    pub fn pds(&self) -> Option<String> {
        lock(&self.current)
            .as_ref()
            .map(|(_, signed)| signed.pds.clone())
    }

    fn summary(&self) -> Result<Option<Summary>> {
        self.storage.summary()
    }

    /// Use the session stored under `account`, if there is one, from the
    /// summary alone: no keyring is read until a request needs a token.
    pub fn restore(&self, account: &str) -> Result<Option<SignedIn>> {
        let Some(summary) = self.summary()? else {
            return Ok(None);
        };
        let Some(found) = summary.accounts.get(account) else {
            return Ok(None);
        };
        let signed = SignedIn {
            did: found.did.clone(),
            pds: found.pds.clone(),
        };
        *lock(&self.current) = Some((account.to_owned(), signed.clone()));
        Ok(Some(signed))
    }

    /// The vault, opened once. `None` when nothing is stored.
    fn vault(&self) -> Result<Option<Vault>> {
        if let Some(vault) = lock(&self.vault).clone() {
            return Ok(Some(vault));
        }
        let loaded = self.storage.load()?;
        if let Some(vault) = &loaded {
            *lock(&self.vault) = Some(vault.clone());
        }
        Ok(loaded)
    }

    /// Store `vault`, then use it.
    fn keep(&self, vault: Vault) -> Result<()> {
        self.storage.save(&vault)?;
        *lock(&self.vault) = Some(vault);
        Ok(())
    }

    /// Sign `handle`'s account in.
    ///
    /// Makes and registers the install's key first if this is its first
    /// sign-in, pushes the authorization request to the account's PDS, hands
    /// the install's start URL to `open` (the app opens the system browser),
    /// waits for the loopback callback, then redeems the code. `progress`
    /// hears each step as it starts. On success the session is saved under
    /// `account` and this client uses it.
    pub async fn sign_in<P, F>(
        &self,
        account: &str,
        handle: &str,
        progress: P,
        open: F,
    ) -> Result<SignedIn>
    where
        P: Fn(Progress),
        F: FnOnce(&Authorize) -> Result<()>,
    {
        let span = tracing::info_span!("sign_in", handle = %handle);
        self.sign_in_inner(account, handle, progress, open)
            .instrument(span)
            .await
    }

    async fn sign_in_inner<P, F>(
        &self,
        account: &str,
        handle: &str,
        progress: P,
        open: F,
    ) -> Result<SignedIn>
    where
        P: Fn(Progress),
        F: FnOnce(&Authorize) -> Result<()>,
    {
        let started = Instant::now();
        let ms = || started.elapsed().as_millis() as u64;
        debug!("sign-in started");
        if account.is_empty() {
            return Err(Error::Config("the account name is empty"));
        }
        let handle = handle.trim().trim_start_matches('@');
        if handle.is_empty() {
            return Err(Error::Config("the handle is empty"));
        }

        // The user pressed Sign in: this is where the keyring may ask.
        let mut vault = match lock(&self.vault).clone() {
            Some(vault) => vault,
            None => self.storage.open()?.unwrap_or_default(),
        };
        let client = self.ensure_install(&mut vault, &progress).await?;
        let hostname = client.hostname.clone();
        info!(install = %hostname, ms = ms(), "sign-in begins");

        let ahead = lock(&self.looked_up)
            .take()
            .filter(|found| found.subject == handle && found.at.elapsed() < LOOKUP_KEPT);
        let LookedUp {
            document,
            pds,
            server: authorization_server,
            ..
        } = match ahead {
            Some(found) => {
                info!(ms = ms(), "account looked up ahead");
                found
            }
            None => self.discover(handle, &progress, &ms).await?,
        };
        progress(Progress::OpeningBrowser {
            host: Url::parse(&authorization_server.issuer)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_default(),
        });

        // The service forwards the browser to 127.0.0.1 on this port.
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|error| Error::Network(format!("could not listen on loopback: {error}")))?;
        let port = listener
            .local_addr()
            .map_err(|error| Error::Network(format!("could not read the loopback port: {error}")))?
            .port();

        let dpop_key = generate_key(KeyType::P256Private)
            .map_err(|_| Error::Config("could not make a DPoP key"))?;
        let (pkce_verifier, code_challenge) = atproto_oauth::pkce::generate();
        let request_state = OAuthRequestState {
            state: generate_state(),
            code_challenge,
            scope: scope(),
        };
        let oauth_client = client.oauth();
        let par = retry_assertion(|| {
            oauth_init(
                &self.http,
                &oauth_client,
                &dpop_key,
                Some(handle),
                &authorization_server,
                &request_state,
            )
        })
        .await
        .map_err(|error| oauth_error("par", &error))?;
        info!(ms = ms(), "authorization request pushed");

        let mut authorization_url = Url::parse(&authorization_server.authorization_endpoint)
            .map_err(|_| Error::Protocol("the authorization endpoint is not a URL"))?;
        authorization_url
            .query_pairs_mut()
            .clear()
            .append_pair("client_id", &oauth_client.client_id)
            .append_pair("request_uri", &par.request_uri);
        let now = self.clock.now();
        let start = install::start_url(
            &client.key,
            &hostname,
            authorization_url.as_str(),
            &request_state.state,
            port,
            now,
        )?;
        open(&Authorize { url: start })?;
        info!(ms = ms(), "sign-in browser opened");
        progress(Progress::WaitingForBrowser);

        let callback = self.await_callback(&listener, &request_state.state).await?;
        info!(ms = ms(), "sign-in callback received");
        progress(Progress::Finishing);

        let created = chrono::Utc::now();
        let request = OAuthRequest {
            oauth_state: request_state.state.clone(),
            subject: document.id.clone(),
            issuer: authorization_server.issuer.clone(),
            pkce_verifier,
            signing_public_key: to_public(&client.key)
                .map_err(|_| Error::BadKey)?
                .to_string(),
            dpop_private_key: dpop_key.to_string(),
            created_at: created,
            expires_at: created + chrono::Duration::seconds(REQUEST_LIFETIME_SECS),
        };
        let tokens = retry_assertion(|| {
            oauth_complete(
                &self.http,
                &oauth_client,
                &dpop_key,
                &callback.code,
                &document.id,
                callback.issuer.as_deref(),
                &request,
                &authorization_server,
            )
        })
        .await
        .map_err(|error| oauth_error("token", &error))?;
        let refresh_token = tokens
            .refresh_token
            .clone()
            .ok_or(Error::Protocol("the PDS gave no refresh token"))?;

        let session = Session {
            did: document.id.clone(),
            pds: pds.clone(),
            issuer: authorization_server.issuer.clone(),
            dpop_key: dpop_key.to_string(),
            access_token: tokens.access_token,
            access_expires_at: self.clock.now() + i64::from(tokens.expires_in),
            refresh_token,
        };
        vault.accounts.insert(account.to_owned(), session);
        self.keep(vault)?;
        let signed = SignedIn {
            did: document.id,
            pds,
        };
        *lock(&self.current) = Some((account.to_owned(), signed.clone()));
        info!(did = %signed.did, install = %hostname, "signed in");
        Ok(signed)
    }

    /// The install's key and hostname: made and registered now if this is
    /// the first sign-in, or registered again if the answer was lost. The key
    /// is saved before it is registered, so a second try registers the same
    /// key (the service answers with the same hostname).
    async fn ensure_install(
        &self,
        vault: &mut Vault,
        progress: &impl Fn(Progress),
    ) -> Result<Client> {
        let usable = vault
            .install
            .as_ref()
            .filter(|install| install.domain == self.domain)
            .and_then(|install| identify_key(&install.key).ok().map(|key| (install, key)))
            .filter(|(_, key)| *key.key_type() == KeyType::P256Private);
        let (key, hostname) = match usable {
            Some((install, key)) => (key, install.hostname.clone()),
            None => {
                if vault.install.is_some() {
                    // Another service, or a key we can't use: its sessions
                    // belonged to that client, so they go with it.
                    warn!("the stored install is not usable here; making a new one");
                    vault.accounts.clear();
                }
                progress(Progress::SettingUp);
                let key = generate_key(KeyType::P256Private)
                    .map_err(|_| Error::Config("could not make the install key"))?;
                vault.install = Some(InstallRecord {
                    domain: self.domain.clone(),
                    key: key.to_string(),
                    hostname: None,
                });
                self.keep(vault.clone())?;
                info!("install key made");
                (key, None)
            }
        };
        let hostname = match hostname {
            Some(hostname) => hostname,
            None => {
                progress(Progress::SettingUp);
                let hostname =
                    install::register(&self.http, &key, &self.domain, self.clock.now()).await?;
                if let Some(install) = vault.install.as_mut() {
                    install.hostname = Some(hostname.clone());
                }
                self.keep(vault.clone())?;
                hostname
            }
        };
        Ok(Client { key, hostname })
    }

    /// Look `subject` (a handle or a DID) up ahead of signing it in: its
    /// DID document, PDS and authorization server. A sign-in for the same
    /// subject in the next few minutes starts from this, so the browser
    /// opens after one request instead of five. Touches no stored secret.
    pub async fn look_up(&self, subject: &str) -> Result<()> {
        let subject = subject.trim().trim_start_matches('@');
        let started = Instant::now();
        let ms = || started.elapsed().as_millis() as u64;
        let found = self.discover(subject, &|_| {}, &ms).await?;
        *lock(&self.looked_up) = Some(found);
        Ok(())
    }

    async fn discover(
        &self,
        subject: &str,
        progress: &impl Fn(Progress),
        ms: &impl Fn() -> u64,
    ) -> Result<LookedUp> {
        progress(Progress::FindingAccount);
        let document = self.resolve(subject).await?;
        info!(ms = ms(), "account resolved");
        let pds = document
            .pds_endpoints_validated()
            .first()
            .map(|pds| pds.trim_end_matches('/').to_owned())
            .ok_or(Error::Resolve("the account names no usable PDS"))?;
        progress(Progress::Contacting);
        let (_, server) = pds_resources(&self.http, &pds)
            .await
            .map_err(|error| oauth_error("discover", &error))?;
        info!(ms = ms(), "authorization server found");
        Ok(LookedUp {
            subject: subject.to_owned(),
            at: Instant::now(),
            document,
            pds,
            server,
        })
    }

    async fn resolve(&self, subject: &str) -> Result<Document> {
        let resolver = self.resolver.get_or_init(|| {
            SharedIdentityResolver(Arc::new(InnerIdentityResolver {
                dns_resolver: Arc::new(HickoryDnsResolver::create_resolver(&[])),
                http_client: self.http.clone(),
                plc_hostname: "plc.directory".into(),
            }))
        });
        // For a handle, its DID document must claim it back (`alsoKnownAs`);
        // that reads the document already fetched.
        resolver.resolve_verified(subject).await.map_err(|error| {
            warn!(error = %error, "could not resolve the account");
            Error::Resolve("the handle or DID could not be resolved")
        })
    }

    /// Sign `account` out: revoke its session at the PDS, then forget it. The
    /// session is forgotten even when the PDS can't be reached; the install
    /// stays registered for other accounts.
    pub async fn sign_out(&self, account: &str) -> Result<()> {
        let vault = match lock(&self.vault).clone() {
            Some(vault) => Some(vault),
            None => self.storage.load()?,
        };
        if let Some(mut vault) = vault
            && let Some(session) = vault.accounts.remove(account)
        {
            if let Some(client) = Client::of(&vault) {
                self.revoke(&client, &session).await;
            }
            self.keep(vault)?;
            info!(did = %session.did, "signed out");
        }
        let mut current = lock(&self.current);
        if current.as_ref().is_some_and(|(name, _)| name == account) {
            *current = None;
        }
        Ok(())
    }

    /// Revoke a session's refresh token, which ends its access tokens too.
    /// Best effort: logged, never an error.
    async fn revoke(&self, client: &Client, session: &Session) {
        let result = async {
            let server = oauth_authorization_server(&self.http, &session.issuer)
                .await
                .map_err(|error| oauth_error("discover", &error))?;
            let dpop_key = session_key(session)?;
            oauth_revoke(
                &self.http,
                &client.oauth(),
                &dpop_key,
                &session.refresh_token,
                Some(TokenTypeHint::RefreshToken),
                &server,
            )
            .await
            .map_err(|error| oauth_error("revoke", &error))
        }
        .await;
        match result {
            Ok(()) => info!(did = %session.did, "session revoked at the PDS"),
            Err(error) => warn!(did = %session.did, error = %error, "could not revoke the session"),
        }
    }

    /// "Forget this computer": revoke every session, remove the install from
    /// the service (its key leaves the metadata, ending any session left),
    /// and delete everything stored. The next sign-in makes a new install.
    pub async fn forget_install(&self) -> Result<()> {
        let vault = match lock(&self.vault).clone() {
            Some(vault) => Some(vault),
            None => self.storage.open()?,
        };
        if let Some(vault) = &vault
            && let Some(client) = Client::of(vault)
        {
            for session in vault.accounts.values() {
                self.revoke(&client, session).await;
            }
            install::remove(&self.http, &client.key, &client.hostname, self.clock.now()).await?;
        }
        self.storage.delete()?;
        *lock(&self.vault) = None;
        *lock(&self.current) = None;
        Ok(())
    }

    /// The install key and hostname, once this computer is registered.
    pub(crate) fn install_identity(&self) -> Result<Option<(KeyData, String)>> {
        Ok(self
            .vault()?
            .as_ref()
            .and_then(Client::of)
            .map(|client| (client.key, client.hostname)))
    }

    /// Now, by this client's clock (unix seconds).
    pub(crate) fn now(&self) -> i64 {
        self.clock.now()
    }

    /// Send a report (`docs/reports.md`) to the install service, signed with
    /// the install key: it works signed out, as long as this computer was
    /// registered once. Answers the id it was stored under.
    /// [`Error::NotSignedIn`] when there is no install yet.
    pub async fn send_report(&self, body: Vec<u8>) -> Result<String> {
        let client = self
            .vault()?
            .as_ref()
            .and_then(Client::of)
            .ok_or(Error::NotSignedIn)?;
        install::send_report(
            &self.http,
            &client.key,
            &client.hostname,
            body,
            self.clock.now(),
        )
        .await
    }

    /// Make an authenticated request to the PDS: `Authorization: DPoP
    /// <access>` and a proof over `method` and `url`.
    ///
    /// The access token is refreshed first when it is due. A nonce challenge
    /// is retried once. `url` must be on the session's PDS, so the access
    /// token is never sent elsewhere.
    pub async fn request(&self, method: &str, url: &str) -> Result<Response> {
        self.send(method, url, None, REQUEST_TIMEOUT).await
    }

    /// Like [`SignIn::request`], with a JSON body.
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
    /// challenge would otherwise mean sending it twice.
    pub async fn upload(
        &self,
        url: &str,
        content_type: &'static str,
        bytes: Vec<u8>,
    ) -> Result<Response> {
        let pds = self.pds().ok_or(Error::NotSignedIn)?;
        let session = format!("{pds}/xrpc/com.atproto.server.getSession");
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
        let (key, token, pds) = self.access().await?;
        if !same_origin(url, &pds) {
            return Err(Error::WrongServer);
        }
        let mut wire = self
            .send_once(&method, url, &body, timeout, key, token.clone())
            .await?;
        // An access token the PDS refuses before it expires was revoked (or
        // the PDS forgot it): refresh once. A revoked grant fails the
        // refresh, which is the one error that asks the user to sign in.
        if wire.is_token_refused() {
            info!(path = %path_only(url), "access token refused; refreshing");
            let (key, token) = self.refresh_refused(&token).await?;
            wire = self
                .send_once(&method, url, &body, timeout, key, token)
                .await?;
        }
        Ok(Response {
            status: wire.status,
            body: wire.body,
        })
    }

    async fn send_once(
        &self,
        method: &Method,
        url: &str,
        body: &Option<(&'static str, Bytes)>,
        timeout: Duration,
        key: KeyData,
        token: String,
    ) -> Result<Wire> {
        let method = method.clone();
        let body = body.clone();
        let url = url.to_owned();
        let log_url = url.clone();
        let make = {
            let http = self.http.clone();
            move |nonce: Option<String>, request_id: String| {
                let http = http.clone();
                let key = key.clone();
                let token = token.clone();
                let method = method.clone();
                let url = url.clone();
                let body = body.clone();
                async move {
                    let proof = proof(&key, method.as_str(), &url, &token, nonce.as_deref())?;
                    let mut request = http
                        .request(method, &url)
                        .timeout(timeout)
                        .header("Authorization", format!("DPoP {token}"))
                        .header("DPoP", proof);
                    if let Some((kind, body)) = body {
                        request = request.header("Content-Type", kind).body(body);
                    }
                    let _ = request_id;
                    let response = request.send().await.map_err(network_error)?;
                    read_wire(response).await
                }
            }
        };
        self.retry_with_nonce(&log_url, make).await
    }

    /// Refresh after the PDS refused `used`, unless another request already
    /// did: its token is newer, so use that.
    async fn refresh_refused(&self, used: &str) -> Result<(KeyData, String)> {
        let (name, _) = lock(&self.current).clone().ok_or(Error::NotSignedIn)?;
        let _guard = self.refresh_lock.lock().await;
        let session = self.session(&name)?;
        if session.access_token != used {
            return Ok((session_key(&session)?, session.access_token));
        }
        let (key, token, _) = self.refresh(&name).await?;
        Ok((key, token))
    }

    /// The DPoP key, a current access token and the PDS, refreshed first when
    /// the token is due.
    async fn access(&self) -> Result<(KeyData, String, String)> {
        let (name, _) = lock(&self.current).clone().ok_or(Error::NotSignedIn)?;
        if let Some(found) = self.fresh_access(&name)? {
            return Ok(found);
        }
        // One refresher at a time: two requests must not send the same
        // refresh token (the second would end the grant).
        let _guard = self.refresh_lock.lock().await;
        if let Some(found) = self.fresh_access(&name)? {
            return Ok(found);
        }
        self.refresh(&name).await
    }

    fn fresh_access(&self, name: &str) -> Result<Option<(KeyData, String, String)>> {
        let session = self.session(name)?;
        if self.clock.now().saturating_add(REFRESH_SKEW_SECS) < session.access_expires_at {
            Ok(Some((
                session_key(&session)?,
                session.access_token,
                session.pds,
            )))
        } else {
            Ok(None)
        }
    }

    /// The account's stored session. The summary said it was there, so a
    /// vault without it (the keyring was cleared) needs a new sign-in.
    fn session(&self, name: &str) -> Result<Session> {
        self.vault()?
            .and_then(|vault| vault.accounts.get(name).cloned())
            .ok_or(Error::SignInAgain)
    }

    /// Redeem the refresh token, save the rotated one, then use the new
    /// access token.
    async fn refresh(&self, name: &str) -> Result<(KeyData, String, String)> {
        let vault = self.vault()?.ok_or(Error::SignInAgain)?;
        let session = vault
            .accounts
            .get(name)
            .cloned()
            .ok_or(Error::SignInAgain)?;
        let client = Client::of(&vault).ok_or(Error::SignInAgain)?;
        debug!(did = %session.did, "token refresh due");
        let document = self.resolve(&session.did).await?;
        let dpop_key = session_key(&session)?;
        let oauth_client = client.oauth();
        let tokens: TokenResponse = match retry_assertion(|| {
            oauth_refresh(
                &self.http,
                &oauth_client,
                &dpop_key,
                &session.refresh_token,
                &document,
            )
        })
        .await
        {
            Ok(tokens) => tokens,
            Err(error) if error.is_grant_terminal() => {
                warn!(did = %session.did, error = %refusal(&error), "token refresh refused; sign in again");
                return Err(Error::SignInAgain);
            }
            Err(error) => {
                let error = oauth_error("refresh", &error);
                warn!(did = %session.did, error = %error, "token refresh failed");
                return Err(error);
            }
        };
        if tokens.sub.as_deref().is_some_and(|sub| sub != session.did) {
            return Err(Error::Protocol("the refresh was for another account"));
        }
        let fresh = Session {
            access_token: tokens.access_token,
            access_expires_at: self.clock.now() + i64::from(tokens.expires_in),
            refresh_token: tokens.refresh_token.unwrap_or(session.refresh_token),
            ..session
        };
        let mut vault = vault;
        vault.accounts.insert(name.to_owned(), fresh.clone());
        // Saved before the new access token is used: the old refresh token is
        // already spent, so a failure here must not look like a healthy
        // session.
        self.keep(vault)?;
        info!(did = %fresh.did, "token refreshed");
        Ok((dpop_key, fresh.access_token, fresh.pds))
    }

    /// One request, then one retry if the PDS asked for its nonce.
    async fn retry_with_nonce<F, Fut>(&self, url: &str, make: F) -> Result<Wire>
    where
        F: Fn(Option<String>, String) -> Fut,
        Fut: Future<Output = Result<Wire>>,
    {
        let origin = origin(url);
        let path = path_only(url);
        let mut nonce = lock(&self.nonces).get(&origin).cloned();
        for leg in 1..=2 {
            let request_id = new_request_id();
            let started = Instant::now();
            let wire = match make(nonce.clone(), request_id.clone()).await {
                Ok(wire) => wire,
                Err(error) => {
                    warn!(req = %request_id, path = %path, ms = started.elapsed().as_millis() as u64, error = %error, "request failed");
                    return Err(error);
                }
            };
            if let Some(fresh) = &wire.nonce {
                lock(&self.nonces).insert(origin.clone(), fresh.clone());
            }
            let challenged = wire.is_nonce_error();
            debug!(req = %request_id, path = %path, status = wire.status.as_u16(), ms = started.elapsed().as_millis() as u64, leg, "request");
            if challenged && leg == 1 && wire.nonce.is_some() {
                nonce = wire.nonce.clone();
                continue;
            }
            if !wire.status.is_success() && !challenged {
                warn!(req = %request_id, path = %path, status = wire.status.as_u16(), error = %xrpc_error(&wire.body), "request refused");
            }
            return Ok(wire);
        }
        unreachable!("the loop returns on its second leg")
    }

    /// Accept the browser's request on the loopback port, answer it with a
    /// plain page, and check its `state`.
    async fn await_callback(
        &self,
        listener: &TcpListener,
        expected_state: &str,
    ) -> Result<Callback> {
        let wait = async {
            loop {
                match self.callback(listener, expected_state).await {
                    // A stray request (a favicon, a port scan) isn't the end.
                    Err(Error::Callback(what)) => debug!(what, "loopback request ignored"),
                    other => return other,
                }
            }
        };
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
        let parsed = parse_callback(&request, expected_state);
        let ok = parsed.is_ok();
        let page = if ok { SUCCESS_PAGE } else { FAILURE_PAGE };
        let status = if ok { "200 OK" } else { "400 Bad Request" };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;
        parsed
    }
}

/// What the install signs with, and the name it signs as.
struct Client {
    key: KeyData,
    hostname: String,
}

impl Client {
    fn of(vault: &Vault) -> Option<Client> {
        let install = vault.install.as_ref()?;
        Some(Client {
            key: identify_key(&install.key).ok()?,
            hostname: install.hostname.clone()?,
        })
    }

    fn oauth(&self) -> OAuthClient {
        OAuthClient {
            redirect_uri: format!("https://{}/oauth/callback", self.hostname),
            client_id: format!("https://{}/oauth-client-metadata.json", self.hostname),
            private_signing_key_data: self.key.clone(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Callback {
    code: String,
    issuer: Option<String>,
}

/// The browser's request: `GET /callback?code&state&iss` (or `error`).
fn parse_callback(request: &str, expected_state: &str) -> Result<Callback> {
    let target = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or(Error::Callback("the callback was not an HTTP request"))?;
    let url = Url::parse(&format!("http://127.0.0.1{target}"))
        .map_err(|_| Error::Callback("the callback URL was malformed"))?;
    if url.path() != "/callback" {
        return Err(Error::Callback("the callback was not on /callback"));
    }
    let mut code = None;
    let mut state = None;
    let mut issuer = None;
    let mut error = None;
    let mut description = None;
    for (name, value) in url.query_pairs() {
        match name.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => state = Some(value.into_owned()),
            "iss" => issuer = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            "error_description" => description = Some(value.into_owned()),
            _ => {}
        }
    }
    if state.as_deref() != Some(expected_state) {
        return Err(Error::StateMismatch);
    }
    if let Some(error) = error {
        return Err(Error::Refused(description.unwrap_or(error)));
    }
    let code = code.ok_or(Error::Callback("the callback had no code"))?;
    Ok(Callback { code, issuer })
}

/// Run `attempt`, and once more after a second if the authorization server
/// refused our client assertion: the likeliest cause is its `iat` landing a
/// fraction of a second in the server's future.
async fn retry_assertion<T, F, Fut>(attempt: F) -> std::result::Result<T, OAuthClientError>
where
    F: Fn() -> Fut,
    Fut: Future<Output = std::result::Result<T, OAuthClientError>>,
{
    match attempt().await {
        Err(OAuthClientError::ServerRefused {
            error: Some(error),
            status,
            ..
        }) if error == "invalid_client" => {
            warn!(status, "client assertion refused; trying again in a second");
            tokio::time::sleep(ASSERTION_RETRY).await;
            attempt().await
        }
        other => other,
    }
}

/// An `atproto-oauth` failure as one of ours: the status and error name of a
/// refusal, never its description (it can quote what we sent).
fn oauth_error(step: &'static str, error: &OAuthClientError) -> Error {
    match error {
        OAuthClientError::ServerRefused { status, error, .. } => {
            let name = error.as_deref().unwrap_or("unknown_error");
            warn!(step, status, error = %safe_name(name), "authorization server refused");
            Error::OAuth {
                status: *status,
                error: safe_name(name),
            }
        }
        other => {
            warn!(step, error = %other, "authorization request failed");
            Error::Network(format!("{step} failed"))
        }
    }
}

fn refusal(error: &OAuthClientError) -> String {
    match error {
        OAuthClientError::ServerRefused { status, error, .. } => {
            format!("{status} {}", safe_name(error.as_deref().unwrap_or("")))
        }
        _ => "failed".into(),
    }
}

/// An error name, kept only if it looks like one.
fn safe_name(name: &str) -> String {
    if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        name.chars().take(64).collect()
    } else {
        "unknown_error".into()
    }
}

/// The XRPC `error` name of a refusal, for logs.
fn xrpc_error(body: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|body| body["error"].as_str().map(safe_name))
        .unwrap_or_else(|| "-".into())
}

fn session_key(session: &Session) -> Result<KeyData> {
    let key = identify_key(&session.dpop_key)
        .map_err(|_| Error::Corrupt("a stored DPoP key is unreadable"))?;
    if *key.key_type() != KeyType::P256Private {
        return Err(Error::BadKey);
    }
    Ok(key)
}

impl Wire {
    /// A 401 that refuses the access token itself (`invalid_token` in the
    /// DPoP challenge, or XRPC's `InvalidToken`/`ExpiredToken`), as opposed
    /// to a nonce challenge or a refusal of what was asked.
    fn is_token_refused(&self) -> bool {
        if self.status != StatusCode::UNAUTHORIZED || self.is_nonce_error() {
            return false;
        }
        let error = serde_json::from_slice::<serde_json::Value>(&self.body)
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_owned));
        matches!(
            error.as_deref(),
            Some("InvalidToken" | "ExpiredToken" | "invalid_token")
        ) || self
            .challenge
            .as_deref()
            .is_some_and(|challenge| challenge.contains("invalid_token"))
    }

    fn is_nonce_error(&self) -> bool {
        if !matches!(self.status.as_u16(), 400 | 401) {
            return false;
        }
        let error = serde_json::from_slice::<serde_json::Value>(&self.body)
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_owned));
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
    token: &str,
    nonce: Option<&str>,
) -> Result<String> {
    let minted = match nonce {
        Some(nonce) => dpop_with_nonce(key, method, url, Some(token), nonce),
        None => request_dpop(key, method, url, token),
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
    // Without the URL: some carry codes or tokens in their query.
    Error::Network(error.without_url().to_string())
}

/// `narwhal.at`, from a bare domain or an `https://` origin.
fn normalize_domain(domain: &str) -> Result<String> {
    let domain = domain.trim();
    let bare = domain
        .strip_prefix("https://")
        .unwrap_or(domain)
        .trim_end_matches('/')
        .to_ascii_lowercase();
    let ok = !bare.is_empty()
        && bare.contains('.')
        && bare.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if ok {
        Ok(bare)
    } else {
        Err(Error::Config(
            "the install service must be a domain, like narwhal.at",
        ))
    }
}

/// `scheme://host:port` of a URL, for keying nonces.
fn origin(url: &str) -> String {
    Url::parse(url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default()
}

fn same_origin(url: &str, base: &str) -> bool {
    match (Url::parse(url), Url::parse(base)) {
        (Ok(target), Ok(base)) => {
            target.origin() == base.origin()
                && target.username().is_empty()
                && target.password().is_none()
        }
        _ => false,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The path of a URL, never its query string.
fn path_only(url: &str) -> String {
    if let Ok(parsed) = Url::parse(url) {
        return parsed.path().to_owned();
    }
    url.split(['?', '#']).next().unwrap_or(url).to_owned()
}

/// A short random correlation id for one request, in the debug line.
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
    use crate::storage::{AccountSummary, MemoryStorage};

    fn signed_in_storage() -> Arc<MemoryStorage> {
        let storage = Arc::new(MemoryStorage::new());
        let mut vault = Vault::default();
        vault.accounts.insert(
            "default".into(),
            Session {
                did: "did:plc:someone".into(),
                pds: "https://pds.example.com".into(),
                issuer: "https://pds.example.com".into(),
                dpop_key: generate_key(KeyType::P256Private).unwrap().to_string(),
                access_token: "ACCESS".into(),
                access_expires_at: i64::MAX / 2,
                refresh_token: "REFRESH".into(),
            },
        );
        storage.save(&vault).unwrap();
        storage
    }

    #[test]
    fn restoring_reads_only_the_summary() {
        let storage = signed_in_storage();
        let client = SignIn::new("narwhal.at", storage.clone()).unwrap();
        let signed = client.restore("default").unwrap().unwrap();
        assert_eq!(signed.did, "did:plc:someone");
        assert_eq!(client.pds().as_deref(), Some("https://pds.example.com"));
        assert_eq!(storage.opens(), 0, "launch must not open the vault");
        assert!(client.restore("other").unwrap().is_none());
    }

    #[tokio::test]
    async fn tokens_only_go_to_the_session_pds() {
        let client = SignIn::new("narwhal.at", signed_in_storage()).unwrap();
        client.restore("default").unwrap();
        for url in [
            "https://elsewhere.example.com/xrpc/x",
            "http://pds.example.com/xrpc/x",
            "https://pds.example.com:444/xrpc/x",
            "https://user@pds.example.com/xrpc/x",
        ] {
            assert_eq!(
                client.request("GET", url).await.unwrap_err(),
                Error::WrongServer,
                "{url}"
            );
        }
    }

    #[tokio::test]
    async fn a_session_the_vault_lost_needs_a_sign_in() {
        let storage = Arc::new(MemoryStorage::new());
        let client = SignIn::new("narwhal.at", storage).unwrap();
        *lock(&client.current) = Some((
            "default".into(),
            SignedIn {
                did: "did:plc:x".into(),
                pds: "https://pds.example.com".into(),
            },
        ));
        let error = client
            .request("GET", "https://pds.example.com/xrpc/x")
            .await
            .unwrap_err();
        assert_eq!(error, Error::SignInAgain);
    }

    #[test]
    fn callbacks_are_checked() {
        let ok = parse_callback(
            "GET /callback?code=C&state=S&iss=https%3A%2F%2Fpds HTTP/1.1\r\n\r\n",
            "S",
        )
        .unwrap();
        assert_eq!(
            ok,
            Callback {
                code: "C".into(),
                issuer: Some("https://pds".into())
            }
        );
        assert_eq!(
            parse_callback("GET /callback?code=C&state=T HTTP/1.1\r\n", "S").unwrap_err(),
            Error::StateMismatch
        );
        assert_eq!(
            parse_callback(
                "GET /callback?error=access_denied&state=S HTTP/1.1\r\n",
                "S"
            )
            .unwrap_err(),
            Error::Refused("access_denied".into())
        );
        // Someone else's refusal doesn't end this sign-in's wait as a refusal.
        assert_eq!(
            parse_callback(
                "GET /callback?error=access_denied&state=T HTTP/1.1\r\n",
                "S"
            )
            .unwrap_err(),
            Error::StateMismatch
        );
        assert!(matches!(
            parse_callback("GET /favicon.ico HTTP/1.1\r\n", "S").unwrap_err(),
            Error::Callback(_)
        ));
    }

    #[test]
    fn a_refused_access_token_is_told_from_other_refusals() {
        let wire = |status: u16, challenge: Option<&str>, body: &str| Wire {
            status: StatusCode::from_u16(status).unwrap(),
            nonce: None,
            challenge: challenge.map(str::to_owned),
            body: body.as_bytes().to_vec(),
        };
        // A revoked token, as the PDS says it.
        assert!(wire(401, None, r#"{"error":"InvalidToken"}"#).is_token_refused());
        assert!(wire(401, None, r#"{"error":"ExpiredToken"}"#).is_token_refused());
        assert!(wire(401, Some(r#"DPoP error="invalid_token""#), "").is_token_refused());
        // A nonce challenge is retried with the nonce, not refreshed.
        assert!(!wire(401, Some(r#"DPoP error="use_dpop_nonce""#), "").is_token_refused());
        assert!(!wire(401, None, r#"{"error":"use_dpop_nonce"}"#).is_token_refused());
        // Refusing what was asked is not about the token.
        assert!(!wire(403, None, r#"{"error":"InvalidToken"}"#).is_token_refused());
        assert!(!wire(401, None, r#"{"error":"AuthRequired"}"#).is_token_refused());
        assert!(!wire(400, None, r#"{"error":"InvalidRequest"}"#).is_token_refused());
    }

    #[test]
    fn domains_are_bare() {
        assert_eq!(normalize_domain("narwhal.at").unwrap(), "narwhal.at");
        assert_eq!(
            normalize_domain("https://Narwhal.at/").unwrap(),
            "narwhal.at"
        );
        for bad in ["", "localhost", "narwhal.at/x", "http://narwhal.at", "a..b"] {
            assert!(normalize_domain(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_scope_covers_the_mailbox() {
        let scope = scope();
        assert!(scope.starts_with("atproto "));
        assert!(scope.contains("space:email.atmos.mailbox?skey=primary"));
        assert!(scope.contains("blob:message/rfc822"));
    }

    #[test]
    fn summaries_name_accounts_without_secrets() {
        let summary = signed_in_storage().summary().unwrap().unwrap();
        assert_eq!(
            summary.accounts.get("default"),
            Some(&AccountSummary {
                did: "did:plc:someone".into(),
                pds: "https://pds.example.com".into()
            })
        );
    }
}
