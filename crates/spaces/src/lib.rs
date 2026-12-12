//! A client of atproto spaces (proposal 0016), for the app and the server.
//!
//! Turns a delegation token into a space credential bound to a key we hold,
//! and makes signed reads with it. No gpui and no mail format here: callers
//! hand the bytes and ops to the `comail` crate. See `docs/signing-in.md`
//! "Reading a space".

use std::fmt;

use anyhow::{Context, anyhow, bail};
use atproto_identity::key::{KeyData, KeyType, generate_key, to_public};
use atproto_space::commit::Commit;
use atproto_space::credential::{SpaceCredential, peek_delegation_token};
use atproto_space::http_signature::{self, SpaceRequestHeaders};
use atproto_space::sync::RepoOp;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use url::Url;

const AUTHORIZE_SPACE_SYNC: &str = "com.atproto.space.authorizeSpaceSync";
const GET_REPO: &str = "com.atproto.space.getRepo";
const LIST_REPO_OPS: &str = "com.atproto.space.listRepoOps";
const GET_LATEST_COMMIT: &str = "com.atproto.space.getLatestCommit";
const GET_BLOB: &str = "com.atproto.space.getBlob";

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

        Ok(Credential {
            space: claims.sub,
            audience: claims.iss,
            token: answer.credential,
            expires_at,
            key,
        })
    }

    /// `getRepo`: the raw STAR archive bytes, unverified (the comail crate verifies).
    pub async fn get_repo(
        &self,
        credential: &Credential,
        host: &Url,
        repo: &str,
    ) -> anyhow::Result<Vec<u8>> {
        let mut url = method_url(host, GET_REPO)?;
        url.query_pairs_mut()
            .append_pair("space", credential.space())
            .append_pair("repo", repo);
        self.send_bytes(GET_REPO, self.signed_get(credential, repo, url)?)
            .await
    }

    /// One page of `listRepoOps` after `since` (a rev), continuing from `cursor`.
    pub async fn list_repo_ops(
        &self,
        credential: &Credential,
        host: &Url,
        repo: &str,
        since: Option<&str>,
        cursor: Option<&str>,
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
        let answer: ListRepoOpsAnswer = self
            .send_json(LIST_REPO_OPS, self.signed_get(credential, repo, url)?)
            .await?;
        Ok(OpsPage {
            ops: answer.ops,
            cursor: answer.cursor.filter(|cursor| !cursor.is_empty()),
            commit: answer.commit,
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
        let answer: LatestCommitAnswer = self
            .send_json(GET_LATEST_COMMIT, self.signed_get(credential, repo, url)?)
            .await?;
        answer
            .commit
            .ok_or_else(|| anyhow!("{GET_LATEST_COMMIT} answered without a commit"))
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
        self.send_bytes(GET_BLOB, self.signed_get(credential, repo, url)?)
            .await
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

    /// Send a request whose answer is JSON, and decode it.
    async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        request: reqwest::RequestBuilder,
    ) -> anyhow::Result<T> {
        let (status, body) = self.send(method, request).await?;
        serde_json::from_slice(&body)
            .with_context(|| format!("{method} answered an unexpected shape (HTTP {status})"))
    }

    /// Send a request whose answer is bytes.
    async fn send_bytes(
        &self,
        method: &str,
        request: reqwest::RequestBuilder,
    ) -> anyhow::Result<Vec<u8>> {
        self.send(method, request).await.map(|(_, body)| body)
    }

    /// Send a request, turning an XRPC error body into an error that names the
    /// method, the status and the server's error code.
    async fn send(
        &self,
        method: &str,
        request: reqwest::RequestBuilder,
    ) -> anyhow::Result<(reqwest::StatusCode, Vec<u8>)> {
        let response = request
            .send()
            .await
            .with_context(|| format!("{method} could not be sent"))?;
        let status = response.status();
        let body = response
            .bytes()
            .await
            .with_context(|| format!("{method} answered a body that could not be read"))?
            .to_vec();
        if !status.is_success() {
            return Err(xrpc_error(method, status, &body));
        }
        Ok((status, body))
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

/// One page of `listRepoOps`.
pub struct OpsPage {
    /// The ops, oldest first.
    pub ops: Vec<RepoOp>,
    /// Pass back as `cursor` for the next page; None on the last page.
    pub cursor: Option<String>,
    /// The head commit, when the page carries one (the last page does).
    pub commit: Option<Commit>,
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
    ops: Vec<RepoOp>,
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
