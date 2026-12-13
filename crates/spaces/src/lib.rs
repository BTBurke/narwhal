//! A client of atproto spaces (proposal 0016), for the app and the server.
//!
//! Turns a delegation token into a space credential bound to a key we hold,
//! and makes signed reads with it. No gpui and no mail format here: callers
//! hand the bytes and ops to the `comail` crate. See `docs/signing-in.md`
//! "Reading a space" and `docs/local-store.md` "Syncing".
//!
//! # Commit MACs
//!
//! `getRepo` and `listRepoOps` ask for a commit MAC (0016 "Commit
//! authenticity"): every request carries a fresh key share made against the
//! repo author's KEM key ([`kem_key`]), and the answer hands back what the
//! caller needs to verify the host's MAC over the commit. A syncer verifies it
//! on the archive ([`Archive::verify`], for `comail::snapshot`) and on the last
//! page of a listing ([`OpsPage::verify_commit`]).

use std::fmt;
use std::time::Instant;

use anyhow::{Context, anyhow, bail};
use atproto_identity::key::{KeyData, KeyType, generate_key, identify_key, to_public};
use atproto_space::commit::{Commit, check_commit};
use atproto_space::credential::{SpaceCredential, peek_delegation_token};
use atproto_space::http_signature::{self, SpaceRequestHeaders};
use atproto_space::kem::{SharedSecret, encapsulate};
use atproto_space::mac::{MacProfile, MacResponse, format_mac_request};
use atproto_space::sync::{RepoOp, VerifyRepoParams};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};
use url::Url;

const AUTHORIZE_SPACE_SYNC: &str = "com.atproto.space.authorizeSpaceSync";
const GET_REPO: &str = "com.atproto.space.getRepo";
const LIST_REPO_OPS: &str = "com.atproto.space.listRepoOps";
const GET_LATEST_COMMIT: &str = "com.atproto.space.getLatestCommit";
const GET_BLOB: &str = "com.atproto.space.getBlob";

/// The `#atproto_kem` key in a repo author's DID document: the P-256 key a
/// syncer derives each request's MAC secret against.
pub fn kem_key(did_document: &serde_json::Value) -> anyhow::Result<KeyData> {
    let method = did_document["verificationMethod"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|method| {
            method["id"]
                .as_str()
                .is_some_and(|id| id.ends_with("#atproto_kem"))
        })
        .ok_or_else(|| anyhow!("the DID document has no #atproto_kem key"))?;
    let multibase = method["publicKeyMultibase"]
        .as_str()
        .ok_or_else(|| anyhow!("the #atproto_kem key has no publicKeyMultibase"))?;
    let key = identify_key(&format!("did:key:{multibase}"))
        .map_err(|error| anyhow!("the #atproto_kem key is not a key: {error}"))?;
    if *key.key_type() != KeyType::P256Public {
        bail!("the #atproto_kem key is not a P-256 public key");
    }
    Ok(key)
}

/// A client of an atproto space's XRPC surface.
///
/// Holds the `reqwest::Client` so callers can share one connection pool,
/// TLS setup and test harness across the app or the server.
pub struct Client {
    http: reqwest::Client,
}

impl Client {
    /// A client making requests through `http`.
    pub fn new(http: reqwest::Client) -> Self {
        Self { http }
    }

    /// `authorizeSpaceSync` at `authority` (base URL of the space authority; for
    /// comail the user's PDS). Generates a fresh P-256 key for the credential.
    pub async fn authorize(
        &self,
        authority: &Url,
        request: Authorize<'_>,
    ) -> anyhow::Result<Credential> {
        // Read the delegation token's claims when it is a token at all. The
        // authority is the one that enforces single use and the audience; this
        // only catches a caller that paired a token with the wrong space before
        // spending it. A token this build cannot read is left for the authority
        // to refuse.
        if let Ok(delegation) = peek_delegation_token(request.delegation_token)
            && delegation.sub != request.space
        {
            bail!("the delegation token is for another space");
        }

        let key = generate_key(KeyType::P256Private)
            .map_err(|error| anyhow!("generating the space credential key: {error}"))?;
        let credential_key = to_public(&key)
            .map_err(|error| anyhow!("deriving the space credential key id: {error}"))?
            .to_string();

        let body = AuthorizeBody {
            space: request.space,
            credential_key,
            delegation_token: request.delegation_token,
            notify: request.notify.map(|notify| NotifyBody {
                endpoint: notify.endpoint,
                token: notify.token,
            }),
        };
        let url = method_url(authority, AUTHORIZE_SPACE_SYNC)?;
        let answer: AuthorizeAnswer = self
            .send_json(AUTHORIZE_SPACE_SYNC, self.http.post(url).json(&body))
            .await?;

        let claims = credential_claims(&answer.credential)?;
        if claims.sub != request.space {
            bail!("the authority issued a credential for another space");
        }
        let public_key = to_public(&key)
            .map_err(|error| anyhow!("deriving the space credential key id: {error}"))?
            .to_string();
        if claims.cnf.kid != public_key {
            bail!("the authority bound the credential to another key");
        }
        let expires_at = jiff::Timestamp::from_second(
            i64::try_from(claims.exp)
                .map_err(|_| anyhow!("the credential expiry is out of range"))?,
        )
        .map_err(|error| anyhow!("the credential expiry is out of range: {error}"))?;
        debug!(
            host = %authority,
            space = request.space,
            expires_at = %expires_at,
            "authorizeSpaceSync ok"
        );

        Ok(Credential {
            space: claims.sub,
            audience: claims.iss,
            token: answer.credential,
            expires_at,
            key,
        })
    }

    /// `getRepo`, asking for a commit MAC keyed against `kem` (the repo
    /// author's [`kem_key`]): the STAR archive, unverified, and what verifying
    /// it needs ([`Archive::verify`]; the comail crate verifies).
    pub async fn get_repo(
        &self,
        credential: &Credential,
        host: &Url,
        repo: &str,
        kem: &KeyData,
    ) -> anyhow::Result<Archive> {
        let mut url = method_url(host, GET_REPO)?;
        url.query_pairs_mut()
            .append_pair("space", credential.space())
            .append_pair("repo", repo);
        let started = Instant::now();
        let (request, mac) = self.mac_request(self.signed_get(credential, repo, url)?, kem)?;
        let (_, headers, star) = self.send(GET_REPO, request).await?;
        debug!(
            repo,
            bytes = star.len(),
            ms = started.elapsed().as_millis() as u64,
            "getRepo"
        );
        Ok(Archive {
            star,
            verify: VerifyRepoParams {
                space: credential.space().to_owned(),
                repo: repo.to_owned(),
                key_share: mac.key_share,
                shared_secret: mac.secret,
                response: mac_response(&headers),
            },
        })
    }

    /// One page of `listRepoOps` after `since` (a rev), continuing from
    /// `cursor`, asking for a commit MAC keyed against `kem` (the repo author's
    /// [`kem_key`]). Every page must carry the host's current commit; one that
    /// doesn't is an error.
    pub async fn list_repo_ops(
        &self,
        credential: &Credential,
        host: &Url,
        repo: &str,
        since: Option<&str>,
        cursor: Option<&str>,
        kem: &KeyData,
    ) -> anyhow::Result<OpsPage> {
        let mut url = method_url(host, LIST_REPO_OPS)?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("space", credential.space())
                .append_pair("repo", repo);
            if let Some(since) = since {
                query.append_pair("since", since);
            }
            if let Some(cursor) = cursor {
                query.append_pair("cursor", cursor);
            }
        }
        let (request, mac) = self.mac_request(self.signed_get(credential, repo, url)?, kem)?;
        let started = Instant::now();
        let (status, headers, body) = self.send(LIST_REPO_OPS, request).await?;
        let answer: ListRepoOpsAnswer = serde_json::from_slice(&body).with_context(|| {
            format!("{LIST_REPO_OPS} answered an unexpected shape (HTTP {status})")
        })?;
        let commit = answer
            .commit
            .ok_or_else(|| anyhow!("{LIST_REPO_OPS} answered a page without a commit"))?;
        debug!(
            since = since.unwrap_or(""),
            page_ops = answer.ops.len(),
            cursor = answer.cursor.as_deref().unwrap_or(""),
            status = status.as_u16(),
            ms = started.elapsed().as_millis() as u64,
            "listRepoOps"
        );
        Ok(OpsPage {
            ops: answer.ops,
            cursor: answer.cursor.filter(|cursor| !cursor.is_empty()),
            commit,
            mac: CommitMac {
                key_share: mac.key_share,
                secret: mac.secret,
                response: mac_response(&headers),
            },
        })
    }

    /// The repo's head commit, `getLatestCommit`.
    pub async fn get_latest_commit(
        &self,
        credential: &Credential,
        host: &Url,
        repo: &str,
    ) -> anyhow::Result<Commit> {
        let mut url = method_url(host, GET_LATEST_COMMIT)?;
        url.query_pairs_mut()
            .append_pair("space", credential.space())
            .append_pair("repo", repo);
        let started = Instant::now();
        let answer: LatestCommitAnswer = self
            .send_json(GET_LATEST_COMMIT, self.signed_get(credential, repo, url)?)
            .await?;
        let commit = answer
            .commit
            .ok_or_else(|| anyhow!("{GET_LATEST_COMMIT} answered without a commit"))?;
        debug!(
            rev = %commit.rev,
            ms = started.elapsed().as_millis() as u64,
            "getLatestCommit"
        );
        Ok(commit)
    }

    /// `getBlob`: the blob's bytes.
    pub async fn get_blob(
        &self,
        credential: &Credential,
        host: &Url,
        repo: &str,
        cid: &str,
    ) -> anyhow::Result<Vec<u8>> {
        let mut url = method_url(host, GET_BLOB)?;
        url.query_pairs_mut()
            .append_pair("space", credential.space())
            .append_pair("repo", repo)
            .append_pair("cid", cid);
        let started = Instant::now();
        let bytes = self
            .send_bytes(GET_BLOB, self.signed_get(credential, repo, url)?)
            .await?;
        debug!(
            cid,
            bytes = bytes.len(),
            ms = started.elapsed().as_millis() as u64,
            "getBlob"
        );
        Ok(bytes)
    }

    /// A GET carrying the credential's HTTP Message Signature for `audience`.
    fn signed_get(
        &self,
        credential: &Credential,
        audience: &str,
        url: Url,
    ) -> anyhow::Result<reqwest::RequestBuilder> {
        let headers =
            http_signature::sign_credential_use(&credential.token, audience, &credential.key)
                .map_err(|error| anyhow!("signing the space request: {error}"))?;
        Ok(self.http.get(url).headers(header_map(&headers)?))
    }

    /// Ask `request`'s answer to carry a commit MAC: a fresh key share against
    /// `kem` in `Accept-Signature`. Returns the request and the share's secret.
    fn mac_request(
        &self,
        request: reqwest::RequestBuilder,
        kem: &KeyData,
    ) -> anyhow::Result<(reqwest::RequestBuilder, PendingMac)> {
        let encapsulation =
            encapsulate(kem).map_err(|error| anyhow!("deriving the MAC secret: {error}"))?;
        let accept = format_mac_request(MacProfile::Commit, &encapsulation.key_share)
            .map_err(|error| anyhow!("asking for a MAC: {error}"))?;
        Ok((
            request.header("accept-signature", accept),
            PendingMac {
                key_share: encapsulation.key_share,
                secret: encapsulation.shared_secret,
            },
        ))
    }

    /// Send a request whose answer is JSON, and decode it.
    async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        request: reqwest::RequestBuilder,
    ) -> anyhow::Result<T> {
        let (status, _, body) = self.send(method, request).await?;
        serde_json::from_slice(&body)
            .with_context(|| format!("{method} answered an unexpected shape (HTTP {status})"))
    }

    /// Send a request whose answer is bytes.
    async fn send_bytes(
        &self,
        method: &str,
        request: reqwest::RequestBuilder,
    ) -> anyhow::Result<Vec<u8>> {
        self.send(method, request).await.map(|(_, _, body)| body)
    }

    /// Send a request, turning an XRPC error body into an error that names the
    /// method, the status and the server's error code.
    async fn send(
        &self,
        method: &str,
        request: reqwest::RequestBuilder,
    ) -> anyhow::Result<(reqwest::StatusCode, reqwest::header::HeaderMap, Vec<u8>)> {
        let started = Instant::now();
        let response = request.send().await.map_err(|error| {
            let kind = reqwest_kind(&error);
            let failed = anyhow::Error::new(TransportError { kind, error })
                .context(format!("{method} could not be sent"));
            warn!(
                method,
                error_kind = kind,
                ms = started.elapsed().as_millis() as u64,
                error = %format!("{failed:#}"),
                "space request failed"
            );
            failed
        })?;
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.bytes().await.map_err(|error| {
            let kind = reqwest_kind(&error);
            let failed = anyhow::Error::new(TransportError { kind, error })
                .context(format!("{method} answered a body that could not be read"));
            warn!(
                method,
                status = status.as_u16(),
                error_kind = kind,
                ms = started.elapsed().as_millis() as u64,
                error = %format!("{failed:#}"),
                "space request failed"
            );
            failed
        })?;
        if !status.is_success() {
            let error = xrpc_error(method, status, &body);
            warn!(
                method,
                status = status.as_u16(),
                ms = started.elapsed().as_millis() as u64,
                error = %format!("{error:#}"),
                "space request refused"
            );
            return Err(error);
        }
        debug!(
            method,
            status = status.as_u16(),
            bytes = body.len(),
            ms = started.elapsed().as_millis() as u64,
            "space request"
        );
        Ok((status, headers, body.to_vec()))
    }
}

/// A `reqwest` failure with the kind our logs name (`connect`, `timeout`,
/// ...). Its `Display` is the kind; the chain keeps reqwest's own error.
#[derive(Debug)]
struct TransportError {
    kind: &'static str,
    error: reqwest::Error,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind)
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

fn reqwest_kind(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_body() {
        "body"
    } else if error.is_decode() {
        "decode"
    } else if error.is_status() {
        "status"
    } else {
        "request"
    }
}

/// A request to `authorizeSpaceSync`.
pub struct Authorize<'a> {
    /// The `at:space/...` URI.
    pub space: &'a str,
    /// The single-use token from the member's PDS.
    pub delegation_token: &'a str,
    /// A webhook for `notifySpaceUpdate`, if the caller wants one.
    pub notify: Option<Notify<'a>>,
}

/// A `notifySpaceUpdate` registration.
pub struct Notify<'a> {
    /// The URL the authority calls.
    pub endpoint: &'a str,
    /// The value it sends back with each call.
    pub token: &'a str,
}

/// A space credential and the key it is bound to. Debug must not print the token or key.
pub struct Credential {
    space: String,
    token: String,
    expires_at: jiff::Timestamp,
    audience: String,
    key: KeyData,
}

impl Credential {
    /// The space URI the credential reads.
    pub fn space(&self) -> &str {
        &self.space
    }

    /// When the credential expires.
    pub fn expires_at(&self) -> jiff::Timestamp {
        self.expires_at
    }

    /// True from 60 seconds before expiry on: time to authorize again.
    pub fn renew_due(&self, now: jiff::Timestamp) -> bool {
        self.expires_at.duration_since(now) <= jiff::SignedDuration::from_secs(60)
    }

    /// The authority DID the credential was issued by.
    ///
    /// This is the audience for a space-host operation. Repo reads name the
    /// repo's owner instead, which is why every read takes `repo`.
    pub fn audience(&self) -> &str {
        &self.audience
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("space", &self.space)
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("audience", &self.audience)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// A `getRepo` answer: the archive, and what verifying its commit MAC needs
/// (`atproto_space::sync::verify_repo_star`).
#[derive(Debug)]
pub struct Archive {
    /// The STAR bytes, unverified.
    pub star: Vec<u8>,
    pub verify: VerifyRepoParams,
}

/// One page of `listRepoOps`.
#[derive(Debug)]
pub struct OpsPage {
    /// The ops, oldest first.
    pub ops: Vec<Op>,
    /// Pass back as `cursor` for the next page; None on the last page.
    pub cursor: Option<String>,
    /// The host's current commit, which every page carries.
    pub commit: Commit,
    mac: CommitMac,
}

impl OpsPage {
    /// The commit names this `space` and `repo`, and the host's MAC over it
    /// verifies. A syncer checks this on the last page before comparing the
    /// commit's `data` with its running set hash.
    pub fn verify_commit(&self, space: &str, repo: &str) -> anyhow::Result<()> {
        let verified = check_commit(&self.commit, space, repo)
            .map_err(|error| anyhow!("{LIST_REPO_OPS} answered another commit: {error}"))
            .and_then(|()| {
                self.commit
                    .verify_mac(&self.mac.key_share, &self.mac.secret, &self.mac.response)
                    .map_err(|error| anyhow!("{LIST_REPO_OPS} commit MAC: {error}"))
            });
        match &verified {
            Ok(()) => debug!(rev = %self.commit.rev, "commit MAC verified"),
            Err(error) => {
                warn!(rev = %self.commit.rev, error = %format!("{error:#}"), "commit MAC failed")
            }
        }
        verified
    }
}

/// One `listRepoOps` entry: the op, and the record's value when the host
/// inlined it (by default for a create or update whose record no later op
/// in the listing changes).
#[derive(Debug, Clone, Deserialize)]
pub struct Op {
    #[serde(flatten)]
    pub op: RepoOp,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
}

impl Op {
    /// The inlined value, once its CID is the op's `cid`: the set hash covers
    /// CIDs, not values, so this is what ties a value to a verified commit.
    /// `None` when the host inlined nothing.
    pub fn checked_value(&self) -> anyhow::Result<Option<&serde_json::Value>> {
        let Some(value) = &self.value else {
            return Ok(None);
        };
        let path = format!("{}/{}", self.op.collection, self.op.rkey);
        let expected = self
            .op
            .cid
            .as_deref()
            .ok_or_else(|| anyhow!("{path}: a value inlined on a delete"))?;
        let cid = atproto_dasl::atproto_json::compute_cid(value)
            .map_err(|error| anyhow!("{path}: the inlined value can't be encoded: {error}"))?;
        if cid.to_string() != expected {
            bail!("{path}: the inlined value's CID is {cid}, the op's is {expected}");
        }
        Ok(Some(value))
    }
}

/// What a page's commit MAC is checked with. Debug shows no secret
/// (`SharedSecret` prints none).
#[derive(Debug)]
struct CommitMac {
    key_share: String,
    secret: SharedSecret,
    response: MacResponse,
}

/// The key share sent with a request, and its secret, before the answer.
struct PendingMac {
    key_share: String,
    secret: SharedSecret,
}

#[derive(Serialize)]
struct AuthorizeBody<'a> {
    space: &'a str,
    #[serde(rename = "credentialKey")]
    credential_key: String,
    #[serde(rename = "delegationToken")]
    delegation_token: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    notify: Option<NotifyBody<'a>>,
}

#[derive(Serialize)]
struct NotifyBody<'a> {
    endpoint: &'a str,
    token: &'a str,
}

#[derive(Deserialize)]
struct AuthorizeAnswer {
    credential: String,
}

#[derive(Deserialize)]
struct ListRepoOpsAnswer {
    #[serde(default)]
    ops: Vec<Op>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    commit: Option<Commit>,
}

#[derive(Deserialize)]
struct LatestCommitAnswer {
    #[serde(default)]
    commit: Option<Commit>,
}

#[derive(Deserialize)]
struct XrpcErrorBody {
    error: String,
}

/// Build `/xrpc/<method>` on a host.
fn method_url(host: &Url, method: &str) -> anyhow::Result<Url> {
    let mut url = host.clone();
    if url.cannot_be_a_base() {
        bail!("{host} is not a base URL");
    }
    url.set_path(&format!("/xrpc/{method}"));
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

/// The credential's claims, decoded but not verified.
///
/// The authority signs the credential; this process only needs its `sub`,
/// `iss`, `exp` and `cnf.kid` to present it, and it arrives over TLS in answer
/// to our own request.
fn credential_claims(token: &str) -> anyhow::Result<SpaceCredential> {
    let payload = token
        .split('.')
        .nth(1)
        .ok_or_else(|| anyhow!("the credential is not a compact JWS"))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|error| anyhow!("the credential payload is not base64url: {error}"))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| anyhow!("the credential payload is not a space credential: {error}"))
}

/// A response's commit MAC headers, as the MAC check takes them (absent ones
/// `None`, so the check names what is missing).
fn mac_response(headers: &reqwest::header::HeaderMap) -> MacResponse {
    let get = |name: &str| {
        let values: Vec<&str> = headers
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        (!values.is_empty()).then(|| values.join(", "))
    };
    MacResponse {
        covered: get(MacProfile::Commit.covered_header()),
        signature_input: get("signature-input"),
        signature: get("signature"),
    }
}

/// The signed request's headers, as `reqwest` takes them.
fn header_map(headers: &SpaceRequestHeaders) -> anyhow::Result<reqwest::header::HeaderMap> {
    let mut map = reqwest::header::HeaderMap::new();
    for (name, value) in headers.iter() {
        let name = reqwest::header::HeaderName::from_static(name);
        let value = reqwest::header::HeaderValue::from_str(value).map_err(|error| {
            anyhow!("the signed request's {name} is not a header value: {error}")
        })?;
        map.insert(name, value);
    }
    Ok(map)
}

/// Turn an XRPC error body into an error naming the method, status and code.
///
/// The server's `message` is deliberately left out: it is not needed to tell
/// failures apart, and it is not this crate's to decide whether the body holds
/// something a caller must not see in a log.
fn xrpc_error(method: &str, status: reqwest::StatusCode, body: &[u8]) -> anyhow::Error {
    match serde_json::from_slice::<XrpcErrorBody>(body) {
        Ok(error) if !error.error.is_empty() => {
            anyhow!("{method} failed: HTTP {status} {}", error.error)
        }
        _ => anyhow!("{method} failed: HTTP {status}"),
    }
}
