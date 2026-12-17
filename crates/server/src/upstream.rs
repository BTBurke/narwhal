//! Our server as a confidential OAuth client of each user's PDS
//! (`docs/signing-in.md`, "Our server → user's PDS").
//!
//! The flow is `atproto-oauth`'s: PAR with PKCE and a per-session DPoP key,
//! `private_key_jwt` client assertions, and on the callback the RFC 9207
//! issuer check and the subject pinned to the DID the flow began for. What the
//! library leaves to us is done here:
//!
//! - the callback must come back to the browser that began the flow (a
//!   cookie holding a random binding value, stored hashed with the request),
//!   and each stored request is used once (deleted before the code exchange);
//! - sessions are kept with their secrets encrypted ([`Sealer`]);
//! - refreshes of one session never run concurrently ([`RefreshCoordinator`]):
//!   a replayed refresh token revokes the whole grant.
//!
//! Every outbound request goes through an HTTP client that only connects to
//! public addresses and checks each redirect, since handles, DID documents
//! and PDS metadata all name hosts someone else chose.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, bail};
use atproto_identity::egress::public_resolver;
use atproto_identity::key::{KeyData, KeyType, generate_key, identify_key, to_public};
use atproto_identity::model::Document;
use atproto_identity::redirect::validated_policy;
use atproto_identity::resolve::{
    HickoryDnsResolver, InnerIdentityResolver, SharedIdentityResolver,
};
use atproto_identity::traits::IdentityResolver as _;
use atproto_oauth::errors::OAuthClientError;
use atproto_oauth::refresh::{RefreshCoordinator, RefreshFailure, RefreshOutcome};
use atproto_oauth::reqwest;
use atproto_oauth::resources::{oauth_authorization_server, pds_resources};
use atproto_oauth::workflow::{
    OAuthClient, OAuthRequest, OAuthRequestState, TokenResponse, generate_state, oauth_complete,
    oauth_init, oauth_refresh,
};
use axum::body::Bytes;
use rusqlite::OptionalExtension as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::keys::{Sealer, client_signing_key};
use crate::store::Store;

/// What we ask each user's PDS for: identity, reading and appending to the
/// comail mailbox space (records and message blobs), and queueing outgoing
/// mail. `authority` is left at its default, the user's own DID, so the same
/// scope string serves every user and can be listed in our client metadata.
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

/// How long a begun sign-in may wait for its callback, at most (the PAR's
/// own expiry is usually shorter).
const REQUEST_LIFETIME: Duration = Duration::from_secs(600);

pub struct Upstream {
    public_url: String,
    signing_key: KeyData,
    http: reqwest::Client,
    resolver: SharedIdentityResolver,
    sealer: Sealer,
    store: Store,
    refreshes: RefreshCoordinator,
    /// The last DPoP nonce each resource server gave us, by host, so a
    /// request usually goes out with a current one instead of being
    /// challenged first. Nonces are public values, not secrets.
    nonces: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

/// A begun sign-in: send the browser to `authorization_url`, with the
/// binding value in a cookie.
pub struct Begun {
    pub authorization_url: String,
    pub binding: String,
}

/// A user's session with their PDS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub did: String,
    pub pds: String,
    pub scope: String,
}

/// What a request to the user's PDS needs.
pub struct Access {
    pub pds: String,
    pub access_token: String,
    pub dpop_key: KeyData,
}

/// How long a blob may take to reach the PDS.
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// A request body and its type.
struct Content {
    kind: &'static str,
    bytes: Bytes,
}

/// A PDS's answer, status and body as it sent them.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub content_type: String,
    /// For logs: header names, and the values of `server`, `via`,
    /// `www-authenticate`, `content-length` and `connection`.
    pub headers: String,
    /// For logs: the lengths of the Authorization token and DPoP proof sent,
    /// and the host.
    pub sent: String,
    pub body: Vec<u8>,
}

impl Reply {
    /// The XRPC error code of a refusal (`InvalidRequest`, ...): a fixed
    /// name, never the message, safe to log.
    pub fn error_code(&self) -> Option<String> {
        let body: serde_json::Value = serde_json::from_slice(&self.body).ok()?;
        let code = body["error"].as_str()?;
        code.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
            .then(|| code.chars().take(64).collect())
    }
}

/// Secrets kept encrypted in an `oauth_requests` row.
#[derive(Serialize, Deserialize)]
struct RequestSecrets {
    pkce_verifier: String,
    dpop_key: String,
}

/// Secrets kept encrypted in an `upstream_sessions` row.
#[derive(Serialize, Deserialize)]
struct SessionSecrets {
    dpop_key: String,
    access_token: String,
    refresh_token: String,
}

impl Upstream {
    pub fn new(
        public_url: &str,
        dns: &[std::net::IpAddr],
        store: Store,
    ) -> anyhow::Result<Upstream> {
        let http = reqwest::Client::builder()
            .dns_resolver(Arc::new(public_resolver()))
            .redirect(validated_policy())
            .timeout(Duration::from_secs(15))
            .no_proxy()
            .user_agent(concat!("narwhal-server/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let resolver = SharedIdentityResolver(Arc::new(InnerIdentityResolver {
            dns_resolver: Arc::new(HickoryDnsResolver::create_resolver(dns)),
            http_client: http.clone(),
            plc_hostname: "plc.directory".into(),
        }));
        Ok(Upstream {
            public_url: public_url.to_owned(),
            signing_key: client_signing_key(store.secret())?,
            sealer: Sealer::new(store.secret()),
            http,
            resolver,
            store,
            refreshes: RefreshCoordinator::new(),
            nonces: Default::default(),
        })
    }

    /// The hardened HTTP client (public addresses only, validated redirects),
    /// shared with other outbound calls such as space registrations.
    pub fn http(&self) -> reqwest::Client {
        self.http.clone()
    }

    pub fn client_id(&self) -> String {
        format!("{}/oauth-client-metadata.json", self.public_url)
    }

    pub fn redirect_uri(&self) -> String {
        format!("{}/oauth/callback", self.public_url)
    }

    fn oauth_client(&self) -> OAuthClient {
        OAuthClient {
            redirect_uri: self.redirect_uri(),
            client_id: self.client_id(),
            private_signing_key_data: self.signing_key.clone(),
        }
    }

    /// The client metadata document the PDS fetches from our `client_id`.
    pub fn client_metadata(&self) -> serde_json::Value {
        serde_json::json!({
            "client_id": self.client_id(),
            "client_name": "Atmosphere Mail",
            "client_uri": self.public_url,
            "application_type": "web",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "redirect_uris": [self.redirect_uri()],
            "scope": scope(),
            "token_endpoint_auth_method": "private_key_jwt",
            "token_endpoint_auth_signing_alg": "ES256",
            "dpop_bound_access_tokens": true,
            "jwks_uri": format!("{}/oauth/jwks.json", self.public_url),
        })
    }

    /// The public half of the client signing key, as a JWK set.
    pub fn jwks(&self) -> anyhow::Result<serde_json::Value> {
        let public = to_public(&self.signing_key)?;
        let jwk = atproto_oauth::jwk::generate(&public)?;
        // Keep the crate's `kid` (the key's did:key): its client assertions
        // carry that `kid`, and the PDS looks the key up by it.
        Ok(serde_json::json!({ "keys": [serde_json::to_value(&jwk)?] }))
    }

    /// Start a sign-in for `handle` (or a DID): resolve it, discover its
    /// authorization server, push the request, and remember it.
    pub async fn begin(&self, handle: &str, app_request: Option<&str>) -> anyhow::Result<Begun> {
        let document = self
            .resolver
            .resolve(handle)
            .await
            .context("resolve the account")?;
        let pds = document
            .pds_endpoints_validated()
            .first()
            .map(|p| p.to_string())
            .context("the DID document names no usable PDS")?;
        let (_, authorization_server) = pds_resources(&self.http, &pds)
            .await
            .context("discover the PDS's sign-in server")?;

        let dpop_key = generate_key(KeyType::P256Private)?;
        let (pkce_verifier, code_challenge) = atproto_oauth::pkce::generate();
        let state = OAuthRequestState {
            state: generate_state(),
            code_challenge,
            scope: scope(),
        };
        let par = oauth_init(
            &self.http,
            &self.oauth_client(),
            &dpop_key,
            Some(handle),
            &authorization_server,
            &state,
        )
        .await
        .context("pushed authorization request")?;

        let binding = random_hex()?;
        let lifetime = Duration::from_secs(par.expires_in).min(REQUEST_LIFETIME);
        let secrets = serde_json::to_vec(&RequestSecrets {
            pkce_verifier,
            dpop_key: dpop_key.to_string(),
        })?;
        let sealed = self
            .sealer
            .seal(&format!("oauth-request:{}", state.state), &secrets)?;
        let row = (
            state.state.clone(),
            sha256_hex(&binding),
            document.id.clone(),
            pds,
            authorization_server.issuer.clone(),
            sealed,
            now() + lifetime.as_secs() as i64,
            app_request.map(str::to_owned),
        );
        self.store
            .with_db(move |db| {
                db.execute("DELETE FROM oauth_requests WHERE expires_at < ?1", [now()])?;
                db.execute(
                    "INSERT INTO oauth_requests (state, binding_hash, did, pds, issuer, secrets, expires_at, app_request)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    rusqlite::params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7],
                )?;
                Ok(())
            })
            .await?;

        let authorization_url = format!(
            "{}?client_id={}&request_uri={}",
            authorization_server.authorization_endpoint,
            urlencode(&self.client_id()),
            urlencode(&par.request_uri)
        );
        Ok(Begun {
            authorization_url,
            binding,
        })
    }

    /// Finish a sign-in on the callback. `binding` is the cookie's value: a
    /// callback that didn't come back to the browser that began the flow has
    /// none (or another), and is refused. The stored request is deleted first,
    /// so a replayed callback finds nothing.
    pub async fn finish(
        &self,
        state: &str,
        binding: Option<&str>,
        code: &str,
        issuer: Option<&str>,
    ) -> anyhow::Result<(SessionInfo, Option<String>)> {
        let state_owned = state.to_owned();
        let row = self
            .store
            .with_db(move |db| {
                let tx = db.transaction()?;
                let row = tx
                    .query_row(
                        "SELECT binding_hash, did, pds, issuer, secrets, expires_at, app_request FROM oauth_requests WHERE state = ?1",
                        [&state_owned],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, Vec<u8>>(4)?,
                                r.get::<_, i64>(5)?,
                                r.get::<_, Option<String>>(6)?,
                            ))
                        },
                    )
                    .optional()?;
                tx.execute("DELETE FROM oauth_requests WHERE state = ?1", [&state_owned])?;
                tx.commit()?;
                Ok(row)
            })
            .await?;
        let Some((binding_hash, did, pds, request_issuer, sealed, expires_at, app_request)) = row
        else {
            bail!("unknown or already used sign-in");
        };
        if binding.map(sha256_hex).as_deref() != Some(binding_hash.as_str()) {
            bail!("this sign-in was started in another browser");
        }
        if expires_at < now() {
            bail!("the sign-in took too long; start again");
        }
        let secrets: RequestSecrets = serde_json::from_slice(
            &self
                .sealer
                .open(&format!("oauth-request:{state}"), &sealed)?,
        )?;
        let dpop_key = identify_key(&secrets.dpop_key)?;
        let created = chrono::Utc::now();
        let request = OAuthRequest {
            oauth_state: state.to_owned(),
            subject: did.clone(),
            issuer: request_issuer.clone(),
            pkce_verifier: secrets.pkce_verifier,
            signing_public_key: to_public(&self.signing_key)?.to_string(),
            dpop_private_key: secrets.dpop_key.clone(),
            created_at: created,
            expires_at: chrono::DateTime::from_timestamp(expires_at, 0).unwrap_or(created),
        };
        let authorization_server = oauth_authorization_server(&self.http, &request_issuer).await?;
        let tokens = oauth_complete(
            &self.http,
            &self.oauth_client(),
            &dpop_key,
            code,
            &did,
            issuer,
            &request,
            &authorization_server,
        )
        .await
        .context("exchange the authorization code")?;
        let refresh_token = tokens
            .refresh_token
            .clone()
            .context("the PDS gave no refresh token")?;

        let id = random_hex()?;
        let session = SessionInfo {
            id: id.clone(),
            did,
            pds,
            scope: tokens.scope.clone(),
        };
        let sealed = self.sealer.seal(
            &format!("upstream-session:{id}"),
            &serde_json::to_vec(&SessionSecrets {
                dpop_key: secrets.dpop_key,
                access_token: tokens.access_token.clone(),
                refresh_token,
            })?,
        )?;
        let row = (
            session.clone(),
            request_issuer,
            sealed,
            now() + i64::from(tokens.expires_in),
        );
        self.store
            .with_db(move |db| {
                let (s, issuer, sealed, expires) = row;
                db.execute(
                    "INSERT INTO upstream_sessions (id, did, pds, issuer, scope, secrets, access_expires_at, created_at, refreshed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                    rusqlite::params![s.id, s.did, s.pds, issuer, s.scope, sealed, expires, now()],
                )?;
                Ok(())
            })
            .await?;
        tracing::info!(did = %session.did, "signed in to the PDS");
        Ok((session, app_request))
    }

    pub async fn session(&self, id: &str) -> anyhow::Result<Option<SessionInfo>> {
        let id = id.to_owned();
        self.store
            .with_db(move |db| {
                Ok(db
                    .query_row(
                        "SELECT id, did, pds, scope FROM upstream_sessions WHERE id = ?1",
                        [&id],
                        |r| {
                            Ok(SessionInfo {
                                id: r.get(0)?,
                                did: r.get(1)?,
                                pds: r.get(2)?,
                                scope: r.get(3)?,
                            })
                        },
                    )
                    .optional()?)
            })
            .await
    }

    /// A usable access token for a session, refreshing it first when it is
    /// within a minute of expiring.
    pub async fn access(&self, id: &str) -> anyhow::Result<Access> {
        let (pds, secrets, expires) = self.load_session(id).await?;
        if expires - 60 > now() {
            return Ok(Access {
                pds,
                access_token: secrets.access_token,
                dpop_key: identify_key(&secrets.dpop_key)?,
            });
        }
        let outcome = self
            .refreshes
            .refresh(id, async {
                // Read under the coordinator's lock, so the refresh token is the current one.
                let (_, secrets, _) = self.load_session(id).await.map_err(SessionError::Store)?;
                let did = self
                    .session(id)
                    .await
                    .map_err(SessionError::Store)?
                    .context("session gone")
                    .map_err(SessionError::Store)?
                    .did;
                let document: Document = self
                    .resolver
                    .resolve(&did)
                    .await
                    .map_err(SessionError::Store)?;
                let dpop_key =
                    identify_key(&secrets.dpop_key).map_err(|e| SessionError::Store(e.into()))?;
                let tokens = oauth_refresh(
                    &self.http,
                    &self.oauth_client(),
                    &dpop_key,
                    &secrets.refresh_token,
                    &document,
                )
                .await?;
                // Saved before the lock is released, so a waiter reads the new refresh token.
                self.save_tokens(id, &secrets.dpop_key, &tokens)
                    .await
                    .map_err(SessionError::Store)?;
                Ok::<_, SessionError>(tokens)
            })
            .await
            .map_err(|e| anyhow::anyhow!("refresh: {e}"))?;
        match outcome {
            RefreshOutcome::Refreshed(_) | RefreshOutcome::AlreadyFresh => {
                let (pds, secrets, _) = self.load_session(id).await?;
                Ok(Access {
                    pds,
                    access_token: secrets.access_token,
                    dpop_key: identify_key(&secrets.dpop_key)?,
                })
            }
            RefreshOutcome::Backoff { .. } => {
                bail!("the PDS refused a recent refresh; try again shortly")
            }
            RefreshOutcome::Revoked => {
                self.refreshes.forget(id);
                bail!("the PDS revoked this session; sign in again")
            }
            _ => bail!("refresh: unexpected outcome"),
        }
    }

    /// A POST to an XRPC method on the user's PDS with the session's
    /// DPoP-bound token. The status and body come back as the PDS sent them,
    /// so a caller that proxies a route can relay a refusal unchanged; only a
    /// transport failure is an error here.
    pub async fn xrpc_post(&self, id: &str, method: &str, body: &[u8]) -> anyhow::Result<Reply> {
        let body = Content {
            kind: "application/json",
            bytes: Bytes::copy_from_slice(body),
        };
        self.relay(id, reqwest::Method::POST, method, Some(body), None)
            .await
    }

    /// Upload a blob to the user's PDS, with time for a large one. A small
    /// request goes first, so the upload carries a current DPoP nonce: a
    /// challenge would otherwise mean sending the blob twice, or a connection
    /// the PDS closes while we are still sending.
    pub async fn upload_blob(
        &self,
        id: &str,
        kind: &'static str,
        bytes: Bytes,
    ) -> anyhow::Result<Reply> {
        let session = "com.atproto.server.getSession";
        self.relay(id, reqwest::Method::GET, session, None, None)
            .await?;
        self.relay(
            id,
            reqwest::Method::POST,
            "com.atproto.repo.uploadBlob",
            Some(Content { kind, bytes }),
            Some(UPLOAD_TIMEOUT),
        )
        .await
    }

    async fn relay(
        &self,
        id: &str,
        verb: reqwest::Method,
        method: &str,
        body: Option<Content>,
        timeout: Option<Duration>,
    ) -> anyhow::Result<Reply> {
        use atproto_oauth::dpop::{dpop_with_nonce, is_dpop_error, request_dpop};

        let access = self.access(id).await?;
        let url = reqwest::Url::parse(&format!("{}/xrpc/{method}", access.pds))?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let token = access.access_token.as_str();

        // The DPoP handshake by hand, so each leg can be logged: send with
        // the last nonce this host gave us (or none); if challenged, sign
        // again with the nonce it sent and try once more.
        let mut nonce = self
            .nonces
            .lock()
            .map(|nonces| nonces.get(&host).cloned())
            .unwrap_or_default();
        let mut legs = Vec::new();
        let mut leg = 0;
        loop {
            leg += 1;
            let (proof, _, _) = match &nonce {
                Some(nonce) => dpop_with_nonce(
                    &access.dpop_key,
                    verb.as_str(),
                    url.as_str(),
                    Some(token),
                    nonce,
                )?,
                None => request_dpop(&access.dpop_key, verb.as_str(), url.as_str(), token)?,
            };
            let mut request = self
                .http
                .request(verb.clone(), url.clone())
                .header("Authorization", format!("DPoP {token}"))
                .header("DPoP", &proof);
            if let Some(body) = &body {
                request = request
                    .header("Content-Type", body.kind)
                    .body(body.bytes.clone());
            }
            if let Some(timeout) = timeout {
                request = request.timeout(timeout);
            }
            let response = request.send().await?;
            let status = response.status().as_u16();
            let fresh = response
                .headers()
                .get("DPoP-Nonce")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            if let (Some(fresh), Ok(mut nonces)) = (&fresh, self.nonces.lock()) {
                nonces.insert(host.clone(), fresh.clone());
            }
            let challenged = (status == 401 || status == 400)
                && response
                    .headers()
                    .get("WWW-Authenticate")
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(is_dpop_error);
            legs.push(format!(
                "leg{leg}:{status}{}{}{}",
                if nonce.is_some() { "+nonce" } else { "" },
                if challenged { ":challenge" } else { "" },
                if fresh.is_some() { ":fresh" } else { "" },
            ));
            if challenged && leg == 1 && fresh.is_some() {
                nonce = fresh;
                continue;
            }

            let headers = response
                .headers()
                .iter()
                .map(|(name, value)| match name.as_str() {
                    "server" | "via" | "www-authenticate" | "content-length" | "connection" => {
                        format!("{name}={}", value.to_str().unwrap_or("?"))
                    }
                    other => other.to_owned(),
                })
                .collect::<Vec<_>>()
                .join(",");
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            // Lengths only, and the legs, for logs.
            let sent = format!(
                "auth={} dpop={} host={host} {}",
                token.len(),
                proof.len(),
                legs.join(" ")
            );
            let body = response.bytes().await?.to_vec();
            return Ok(Reply {
                status,
                content_type,
                headers,
                sent,
                body,
            });
        }
    }

    /// A GET to an XRPC method on the user's PDS with the session's
    /// DPoP-bound token.
    pub async fn xrpc_get(
        &self,
        id: &str,
        method: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<serde_json::Value> {
        use atproto_oauth::dpop::{DpopRetry, request_dpop};
        use atproto_oauth::reqwest_chain::ChainMiddleware;
        use atproto_oauth::reqwest_middleware::ClientBuilder;

        let access = self.access(id).await?;
        let mut url = reqwest::Url::parse(&format!("{}/xrpc/{method}", access.pds))?;
        url.query_pairs_mut().extend_pairs(query);
        let (proof, header, claims) =
            request_dpop(&access.dpop_key, "GET", url.as_str(), &access.access_token)?;
        let client = ClientBuilder::new(self.http.clone())
            .with(ChainMiddleware::new(DpopRetry::new(
                header,
                claims,
                access.dpop_key.clone(),
                false,
            )))
            .build();
        let response = client
            .get(url)
            .header("Authorization", format!("DPoP {}", access.access_token))
            .header("DPoP", proof)
            .send()
            .await?;
        let status = response.status();
        let body = response.bytes().await?;
        if !status.is_success() {
            bail!(
                "{method}: HTTP {status}: {}",
                String::from_utf8_lossy(&body[..body.len().min(300)])
            );
        }
        Ok(serde_json::from_slice(&body)?)
    }

    async fn load_session(&self, id: &str) -> anyhow::Result<(String, SessionSecrets, i64)> {
        let id_owned = id.to_owned();
        let (pds, sealed, expires) =
            self.store
                .with_db(move |db| {
                    Ok(db.query_row(
                    "SELECT pds, secrets, access_expires_at FROM upstream_sessions WHERE id = ?1",
                    [&id_owned],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, i64>(2)?)),
                )?)
                })
                .await
                .context("no such session")?;
        let secrets = serde_json::from_slice(
            &self
                .sealer
                .open(&format!("upstream-session:{id}"), &sealed)?,
        )?;
        Ok((pds, secrets, expires))
    }

    async fn save_tokens(
        &self,
        id: &str,
        dpop_key: &str,
        tokens: &TokenResponse,
    ) -> anyhow::Result<()> {
        let refresh_token = tokens
            .refresh_token
            .clone()
            .context("the PDS gave no refresh token")?;
        let sealed = self.sealer.seal(
            &format!("upstream-session:{id}"),
            &serde_json::to_vec(&SessionSecrets {
                dpop_key: dpop_key.to_owned(),
                access_token: tokens.access_token.clone(),
                refresh_token,
            })?,
        )?;
        let (id, expires) = (id.to_owned(), now() + i64::from(tokens.expires_in));
        self.store
            .with_db(move |db| {
                db.execute(
                    "UPDATE upstream_sessions SET secrets = ?2, access_expires_at = ?3, refreshed_at = ?4 WHERE id = ?1",
                    rusqlite::params![id, sealed, expires, now()],
                )?;
                Ok(())
            })
            .await
    }
}

/// A refresh's failure: our storage, or the PDS.
#[derive(Debug)]
enum SessionError {
    Store(anyhow::Error),
    OAuth(OAuthClientError),
}

impl From<OAuthClientError> for SessionError {
    fn from(error: OAuthClientError) -> Self {
        SessionError::OAuth(error)
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Store(e) => write!(f, "{e:#}"),
            SessionError::OAuth(e) => write!(f, "{e}"),
        }
    }
}

impl RefreshFailure for SessionError {
    fn is_grant_terminal(&self) -> bool {
        matches!(self, SessionError::OAuth(error) if error.is_grant_terminal())
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn random_hex() -> anyhow::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("random: {e}"))?;
    Ok(hex::encode(bytes))
}

pub fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn urlencode(value: &str) -> String {
    reqwest::Url::parse_with_params("x:", [("v", value)])
        .ok()
        .and_then(|u| u.query().map(|q| q.trim_start_matches("v=").to_owned()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_covers_the_mailbox() {
        let scope = scope();
        assert!(
            scope.starts_with("atproto blob:message/rfc822 space:email.atmos.mailbox?skey=primary")
        );
        assert!(scope.contains("&collection=email.atmos.submissionIntent"));
        assert!(scope.ends_with("&action=read&action=create"));
        assert!(
            !scope.contains("authority="),
            "defaults to the user's own DID"
        );
    }

    #[test]
    fn encodes_query_values() {
        assert_eq!(
            urlencode("https://a.example/x?y=1"),
            "https%3A%2F%2Fa.example%2Fx%3Fy%3D1"
        );
    }
}
