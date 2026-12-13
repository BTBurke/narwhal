//! Our server as the app's OAuth authorization server (`docs/signing-in.md`,
//! "App → our server", "The combined sign-in", "Phishing a sign-in link").
//!
//! atproto's OAuth profile, for one client: our desktop app, a public native
//! client with a loopback redirect. Pushed authorization requests, PKCE (S256),
//! DPoP-bound opaque tokens with server nonces, refresh-token rotation.
//!
//! A sign-in runs: the app pushes its request (`/oauth/par`) and opens
//! `/oauth/authorize` in the browser; we start the user's PDS sign-in
//! ([`crate::upstream`]) carrying the app's request along; the PDS callback
//! checks the browser-binding cookie (so a sign-in link sent to someone else
//! dies there), then we redirect to the app's loopback URI with a one-time
//! code; the app redeems it with its PKCE verifier and a DPoP proof from the
//! key it pushed with. Each device sign-in is its own grant, tied to its own
//! PDS session.
//!
//! Tokens are random and stored only as SHA-256 hashes; deleting a grant ends
//! every token it issued at once.

use std::collections::HashMap;
use std::sync::Mutex;

use atproto_oauth::dpop::{DpopValidationConfig, validate_dpop_jwt};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension as _;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::store::Store;
use crate::upstream::{SessionInfo, now, random_hex, sha256_hex};

/// The only client: the desktop app. Not a URL, since no other
/// authorization server will ever see it.
pub const APP_CLIENT_ID: &str = "atmosphere-mail-desktop";
/// Access tokens live 15 minutes; refresh tokens lapse after 180 days unused.
pub const ACCESS_LIFETIME: i64 = 15 * 60;
pub const REFRESH_IDLE_LIFETIME: i64 = 180 * 24 * 3600;
const REQUEST_LIFETIME: i64 = 300;
const CODE_LIFETIME: i64 = 60;
/// DPoP nonces change every 5 minutes; the current and previous are accepted.
const NONCE_WINDOW: i64 = 300;

pub struct Authz {
    issuer: String,
    store: Store,
    nonce_key: [u8; 32],
    /// `(key thumbprint, jti)` of proofs seen within their acceptance window
    /// (RFC 9449 §11.1). One process, so memory is enough.
    seen_proofs: Mutex<HashMap<(String, String), i64>>,
}

/// An OAuth error response: `{"error": ..., "error_description": ...}`.
#[derive(Debug)]
pub struct OAuthError {
    pub status: StatusCode,
    pub error: &'static str,
    pub description: String,
    /// Set on `use_dpop_nonce`: the nonce to retry with.
    pub nonce: Option<String>,
    /// A resource-server refusal (401 with `WWW-Authenticate`).
    pub resource: bool,
}

impl OAuthError {
    fn new(error: &'static str, description: impl Into<String>) -> OAuthError {
        OAuthError {
            status: StatusCode::BAD_REQUEST,
            error,
            description: description.into(),
            nonce: None,
            resource: false,
        }
    }

    fn internal(error: impl std::fmt::Display) -> OAuthError {
        tracing::error!(%error, "authorization server");
        OAuthError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: "server_error",
            description: "internal error".into(),
            nonce: None,
            resource: false,
        }
    }
}

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        let body =
            serde_json::json!({ "error": self.error, "error_description": self.description });
        let mut response = (self.status, axum::Json(body)).into_response();
        let headers = response.headers_mut();
        if let Some(nonce) = &self.nonce
            && let Ok(value) = HeaderValue::from_str(nonce)
        {
            headers.insert("DPoP-Nonce", value);
        }
        if self.resource {
            let challenge = format!("DPoP error=\"{}\", algs=\"ES256 ES256K\"", self.error);
            if let Ok(value) = HeaderValue::from_str(&challenge) {
                headers.insert("WWW-Authenticate", value);
            }
        }
        response
    }
}

impl From<anyhow::Error> for OAuthError {
    fn from(error: anyhow::Error) -> Self {
        OAuthError::internal(format!("{error:#}"))
    }
}

/// What the app pushes (`/oauth/par`, form-encoded).
#[derive(Debug, Deserialize)]
pub struct ParForm {
    pub client_id: String,
    pub response_type: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
    pub scope: Option<String>,
    pub state: Option<String>,
    pub login_hint: Option<String>,
}

/// What the app redeems or refreshes with (`/oauth/token`, form-encoded).
#[derive(Debug, Deserialize)]
pub struct TokenForm {
    pub grant_type: String,
    pub client_id: Option<String>,
    pub code: Option<String>,
    pub code_verifier: Option<String>,
    pub redirect_uri: Option<String>,
    pub refresh_token: Option<String>,
}

/// A pushed request, waiting for the browser.
#[derive(Debug, Clone)]
pub struct PendingRequest {
    pub id: String,
    pub login_hint: Option<String>,
    /// The app's loopback, checked at PAR: where a failure is reported.
    pub redirect_uri: String,
    pub state: Option<String>,
}

/// An authenticated app request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    pub did: String,
    pub session_id: String,
}

impl Authz {
    pub fn new(issuer: &str, store: Store) -> Authz {
        let mut hash = Sha256::new();
        // The label is part of the key.
        hash.update(b"narwhal-server dpop nonce key v1\0");
        hash.update(store.secret());
        Authz {
            issuer: issuer.to_owned(),
            store,
            nonce_key: hash.finalize().into(),
            seen_proofs: Mutex::new(HashMap::new()),
        }
    }

    /// `/.well-known/oauth-authorization-server`.
    pub fn metadata(&self) -> serde_json::Value {
        let url = |path: &str| format!("{}{path}", self.issuer);
        serde_json::json!({
            "issuer": self.issuer,
            "pushed_authorization_request_endpoint": url("/oauth/par"),
            "require_pushed_authorization_requests": true,
            "authorization_endpoint": url("/oauth/authorize"),
            "token_endpoint": url("/oauth/token"),
            "revocation_endpoint": url("/oauth/revoke"),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "dpop_signing_alg_values_supported": ["ES256", "ES256K"],
            "scopes_supported": ["atproto"],
            "authorization_response_iss_parameter_supported": true,
            "client_id_metadata_document_supported": false,
        })
    }

    /// The nonce to put in every response (`DPoP-Nonce`).
    pub fn nonce(&self) -> String {
        self.nonce_at(now() / NONCE_WINDOW)
    }

    fn nonce_at(&self, window: i64) -> String {
        let mut hash = Sha256::new();
        hash.update(self.nonce_key);
        hash.update(window.to_be_bytes());
        hex::encode(&hash.finalize()[..16])
    }

    /// Check a DPoP proof for `method` on `path`, optionally over an access
    /// token, and return its key's thumbprint.
    fn check_proof(
        &self,
        headers: &HeaderMap,
        method: &str,
        path: &str,
        access_token: Option<&str>,
    ) -> Result<String, OAuthError> {
        let resource = access_token.is_some();
        let refuse = |error: &'static str, description: String| OAuthError {
            status: if resource {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::BAD_REQUEST
            },
            error,
            description,
            nonce: None,
            resource,
        };
        let mut proofs = headers.get_all("DPoP").iter();
        let (Some(proof), None) = (proofs.next(), proofs.next()) else {
            return Err(refuse(
                "invalid_dpop_proof",
                "one DPoP header is required".into(),
            ));
        };
        let proof = proof
            .to_str()
            .map_err(|_| refuse("invalid_dpop_proof", "unreadable DPoP header".into()))?;
        let uri = format!("{}{path}", self.issuer);
        let mut config = match access_token {
            Some(token) => DpopValidationConfig::for_resource_request(method, &uri, token),
            None => DpopValidationConfig::for_authorization(method, &uri),
        };
        let window = now() / NONCE_WINDOW;
        config.expected_nonce_values = vec![self.nonce_at(window), self.nonce_at(window - 1)];
        let thumbprint = validate_dpop_jwt(proof, &config).map_err(|e| {
            let text = e.to_string();
            if text.to_lowercase().contains("nonce") {
                OAuthError {
                    nonce: Some(self.nonce()),
                    ..refuse("use_dpop_nonce", "use the server's DPoP nonce".into())
                }
            } else {
                refuse("invalid_dpop_proof", text)
            }
        })?;
        let jti = proof_jti(proof)
            .ok_or_else(|| refuse("invalid_dpop_proof", "proof without jti".into()))?;
        let mut seen = self
            .seen_proofs
            .lock()
            .map_err(|_| OAuthError::internal("proof cache poisoned"))?;
        let current = now();
        seen.retain(|_, expires| *expires > current);
        if seen
            .insert((thumbprint.clone(), jti), current + 120)
            .is_some()
        {
            return Err(refuse("invalid_dpop_proof", "DPoP proof replayed".into()));
        }
        Ok(thumbprint)
    }

    /// `/oauth/par`.
    pub async fn push(
        &self,
        headers: &HeaderMap,
        form: ParForm,
    ) -> Result<serde_json::Value, OAuthError> {
        let thumbprint = self.check_proof(headers, "POST", "/oauth/par", None)?;
        if form.client_id != APP_CLIENT_ID {
            return Err(OAuthError::new("invalid_client", "unknown client"));
        }
        if !is_loopback_redirect(&form.redirect_uri) {
            return Err(OAuthError::new(
                "invalid_request",
                "redirect_uri must be http://127.0.0.1:PORT/callback",
            ));
        }
        if form.response_type != "code" {
            return Err(OAuthError::new("unsupported_response_type", "only code"));
        }
        if form.code_challenge_method != "S256" || form.code_challenge.len() < 43 {
            return Err(OAuthError::new("invalid_request", "PKCE S256 is required"));
        }
        let scope = form.scope.unwrap_or_else(|| "atproto".into());
        if !scope.split(' ').any(|s| s == "atproto") {
            return Err(OAuthError::new(
                "invalid_scope",
                "the atproto scope is required",
            ));
        }
        let id = random_hex()?;
        let row = (
            id.clone(),
            form.redirect_uri,
            form.state,
            form.code_challenge,
            scope,
            form.login_hint,
            thumbprint,
        );
        self.store
            .with_db(move |db| {
                db.execute("DELETE FROM app_requests WHERE expires_at < ?1", [now()])?;
                db.execute(
                    "INSERT INTO app_requests (id, redirect_uri, state, code_challenge, scope, login_hint, dpop_jkt, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    rusqlite::params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, now() + REQUEST_LIFETIME],
                )?;
                Ok(())
            })
            .await?;
        Ok(serde_json::json!({
            "request_uri": format!("urn:ietf:params:oauth:request_uri:{id}"),
            "expires_in": REQUEST_LIFETIME,
        }))
    }

    /// The pushed request `/oauth/authorize` names.
    pub async fn pending(
        &self,
        client_id: &str,
        request_uri: &str,
    ) -> Result<PendingRequest, OAuthError> {
        if client_id != APP_CLIENT_ID {
            return Err(OAuthError::new("invalid_client", "unknown client"));
        }
        let id = request_uri
            .strip_prefix("urn:ietf:params:oauth:request_uri:")
            .ok_or_else(|| OAuthError::new("invalid_request", "bad request_uri"))?
            .to_owned();
        let row = self
            .store
            .with_db(move |db| {
                Ok(db
                    .query_row(
                        "SELECT login_hint, expires_at, redirect_uri, state
                           FROM app_requests WHERE id = ?1",
                        [&id],
                        |r| {
                            Ok((
                                PendingRequest {
                                    id: id.clone(),
                                    login_hint: r.get::<_, Option<String>>(0)?,
                                    redirect_uri: r.get::<_, String>(2)?,
                                    state: r.get::<_, Option<String>>(3)?,
                                },
                                r.get::<_, i64>(1)?,
                            ))
                        },
                    )
                    .optional()?)
            })
            .await?;
        match row {
            Some((pending, expires)) if expires > now() => Ok(pending),
            _ => Err(OAuthError::new(
                "invalid_request",
                "unknown or expired request",
            )),
        }
    }

    /// After the PDS sign-in for `request_id` succeeded: a one-time code for
    /// the app, and the URL to send the browser to.
    pub async fn issue_code(
        &self,
        request_id: &str,
        session: &SessionInfo,
    ) -> Result<String, OAuthError> {
        let code = random_hex()?;
        let (request_id, code_hash, session) =
            (request_id.to_owned(), sha256_hex(&code), session.clone());
        let found = self
            .store
            .with_db(move |db| {
                let tx = db.transaction()?;
                let request = tx
                    .query_row(
                        "SELECT redirect_uri, state, code_challenge, scope, dpop_jkt, expires_at FROM app_requests WHERE id = ?1",
                        [&request_id],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, Option<String>>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, i64>(5)?,
                            ))
                        },
                    )
                    .optional()?;
                tx.execute("DELETE FROM app_requests WHERE id = ?1", [&request_id])?;
                let Some((redirect_uri, state, challenge, scope, jkt, expires)) = request else {
                    tx.commit()?;
                    return Ok(None);
                };
                if expires < now() {
                    tx.commit()?;
                    return Ok(None);
                }
                tx.execute(
                    "INSERT INTO app_codes (code_hash, redirect_uri, code_challenge, scope, dpop_jkt, session_id, did, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    rusqlite::params![code_hash, redirect_uri, challenge, scope, jkt, session.id, session.did, now() + CODE_LIFETIME],
                )?;
                tx.commit()?;
                Ok(Some((redirect_uri, state)))
            })
            .await?;
        let Some((redirect_uri, state)) = found else {
            return Err(OAuthError::new(
                "invalid_request",
                "the app's request expired; start again",
            ));
        };
        let mut url = reqwest_url(&redirect_uri)?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("code", &code)
                .append_pair("iss", &self.issuer);
            if let Some(state) = &state {
                query.append_pair("state", state);
            }
        }
        Ok(url.to_string())
    }

    /// `/oauth/token`.
    pub async fn token(
        &self,
        headers: &HeaderMap,
        form: TokenForm,
    ) -> Result<serde_json::Value, OAuthError> {
        let thumbprint = self.check_proof(headers, "POST", "/oauth/token", None)?;
        if form.client_id.as_deref() != Some(APP_CLIENT_ID) {
            return Err(OAuthError::new("invalid_client", "unknown client"));
        }
        match form.grant_type.as_str() {
            "authorization_code" => self.redeem(thumbprint, form).await,
            "refresh_token" => self.refresh(thumbprint, form).await,
            _ => Err(OAuthError::new(
                "unsupported_grant_type",
                "authorization_code or refresh_token",
            )),
        }
    }

    async fn redeem(
        &self,
        thumbprint: String,
        form: TokenForm,
    ) -> Result<serde_json::Value, OAuthError> {
        let (Some(code), Some(verifier), Some(redirect_uri)) =
            (form.code, form.code_verifier, form.redirect_uri)
        else {
            return Err(OAuthError::new(
                "invalid_request",
                "code, code_verifier and redirect_uri are required",
            ));
        };
        let code_hash = sha256_hex(&code);
        let row = self
            .store
            .with_db(move |db| {
                let tx = db.transaction()?;
                let row = tx
                    .query_row(
                        "SELECT redirect_uri, code_challenge, scope, dpop_jkt, session_id, did, expires_at FROM app_codes WHERE code_hash = ?1",
                        [&code_hash],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, i64>(6)?,
                            ))
                        },
                    )
                    .optional()?;
                // Used once, whatever happens next.
                tx.execute("DELETE FROM app_codes WHERE code_hash = ?1", [&code_hash])?;
                tx.commit()?;
                Ok(row)
            })
            .await?;
        let Some((stored_redirect, challenge, scope, jkt, session_id, did, expires)) = row else {
            return Err(OAuthError::new("invalid_grant", "unknown or used code"));
        };
        if expires < now() {
            return Err(OAuthError::new("invalid_grant", "the code expired"));
        }
        if stored_redirect != redirect_uri {
            return Err(OAuthError::new(
                "invalid_grant",
                "redirect_uri differs from the request's",
            ));
        }
        if atproto_oauth::pkce::challenge(&verifier) != challenge {
            return Err(OAuthError::new(
                "invalid_grant",
                "PKCE verifier doesn't match",
            ));
        }
        if jkt != thumbprint {
            return Err(OAuthError::new(
                "invalid_dpop_proof",
                "not the key the request was pushed with",
            ));
        }
        let grant_id = random_hex()?;
        let (grant_row, did_out, scope_out) = (
            (
                grant_id.clone(),
                did.clone(),
                session_id,
                jkt,
                scope.clone(),
            ),
            did,
            scope,
        );
        self.store
            .with_db(move |db| {
                let (id, did, session, jkt, scope) = grant_row;
                db.execute(
                    "INSERT INTO grants (id, did, session_id, dpop_jkt, scope, created_at, last_used_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                    rusqlite::params![id, did, session, jkt, scope, now()],
                )?;
                Ok(())
            })
            .await?;
        self.issue_tokens(&grant_id, &did_out, &scope_out).await
    }

    async fn refresh(
        &self,
        thumbprint: String,
        form: TokenForm,
    ) -> Result<serde_json::Value, OAuthError> {
        let Some(refresh_token) = form.refresh_token else {
            return Err(OAuthError::new(
                "invalid_request",
                "refresh_token is required",
            ));
        };
        let hash = sha256_hex(&refresh_token);
        let row = self
            .store
            .with_db(move |db| {
                let tx = db.transaction()?;
                let row = tx
                    .query_row(
                        "SELECT t.grant_id, t.expires_at, t.used, g.did, g.dpop_jkt, g.scope
                         FROM grant_tokens t JOIN grants g ON g.id = t.grant_id
                         WHERE t.hash = ?1 AND t.kind = 'refresh'",
                        [&hash],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, bool>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, String>(5)?,
                            ))
                        },
                    )
                    .optional()?;
                if let Some((grant, _, used, ..)) = &row {
                    if *used {
                        // A rotated token came back: someone else has it. End the grant.
                        tx.execute("DELETE FROM grants WHERE id = ?1", [grant])?;
                    } else {
                        tx.execute("UPDATE grant_tokens SET used = 1 WHERE hash = ?1", [&hash])?;
                    }
                }
                tx.commit()?;
                Ok(row)
            })
            .await?;
        let Some((grant_id, expires, used, did, jkt, scope)) = row else {
            return Err(OAuthError::new("invalid_grant", "unknown refresh token"));
        };
        if used {
            tracing::warn!(grant = %grant_id, "refresh token reused; grant revoked");
            return Err(OAuthError::new(
                "invalid_grant",
                "refresh token reused; signed out",
            ));
        }
        if expires < now() {
            return Err(OAuthError::new(
                "invalid_grant",
                "the sign-in lapsed; sign in again",
            ));
        }
        if jkt != thumbprint {
            return Err(OAuthError::new(
                "invalid_dpop_proof",
                "not the key this sign-in is bound to",
            ));
        }
        self.issue_tokens(&grant_id, &did, &scope).await
    }

    async fn issue_tokens(
        &self,
        grant_id: &str,
        did: &str,
        scope: &str,
    ) -> Result<serde_json::Value, OAuthError> {
        let (access, refresh) = (random_hex()?, random_hex()?);
        let rows = (
            grant_id.to_owned(),
            sha256_hex(&access),
            sha256_hex(&refresh),
        );
        self.store
            .with_db(move |db| {
                let (grant, access, refresh) = rows;
                let tx = db.transaction()?;
                tx.execute("DELETE FROM grant_tokens WHERE grant_id = ?1 AND kind = 'access' AND expires_at < ?2", rusqlite::params![grant, now()])?;
                tx.execute(
                    "INSERT INTO grant_tokens (hash, grant_id, kind, expires_at) VALUES (?1, ?2, 'access', ?3)",
                    rusqlite::params![access, grant, now() + ACCESS_LIFETIME],
                )?;
                tx.execute(
                    "INSERT INTO grant_tokens (hash, grant_id, kind, expires_at) VALUES (?1, ?2, 'refresh', ?3)",
                    rusqlite::params![refresh, grant, now() + REFRESH_IDLE_LIFETIME],
                )?;
                tx.execute("UPDATE grants SET last_used_at = ?2 WHERE id = ?1", rusqlite::params![grant, now()])?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        Ok(serde_json::json!({
            "access_token": access,
            "token_type": "DPoP",
            "expires_in": ACCESS_LIFETIME,
            "refresh_token": refresh,
            "scope": scope,
            "sub": did,
        }))
    }

    /// `/oauth/revoke`: end the grant a token belongs to.
    pub async fn revoke(&self, token: &str) -> Result<(), OAuthError> {
        let hash = sha256_hex(token);
        self.store
            .with_db(move |db| {
                db.execute("DELETE FROM grants WHERE id = (SELECT grant_id FROM grant_tokens WHERE hash = ?1)", [&hash])?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    /// Authenticate an app request to one of our resource routes: a live
    /// access token, and a DPoP proof over it from the grant's key.
    pub async fn authenticate(
        &self,
        headers: &HeaderMap,
        method: &str,
        path: &str,
    ) -> Result<Grant, OAuthError> {
        let resource_error = |error: &'static str, description: &str| OAuthError {
            status: StatusCode::UNAUTHORIZED,
            error,
            description: description.into(),
            nonce: None,
            resource: true,
        };
        let token = headers
            .get("Authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("DPoP "))
            .ok_or_else(|| resource_error("invalid_token", "DPoP access token required"))?
            .to_owned();
        let thumbprint = self.check_proof(headers, method, path, Some(&token))?;
        let hash = sha256_hex(&token);
        let row = self
            .store
            .with_db(move |db| {
                Ok(db
                    .query_row(
                        "SELECT g.id, g.did, g.session_id, g.dpop_jkt, t.expires_at
                         FROM grant_tokens t JOIN grants g ON g.id = t.grant_id
                         WHERE t.hash = ?1 AND t.kind = 'access'",
                        [&hash],
                        |r| {
                            Ok((
                                Grant {
                                    id: r.get(0)?,
                                    did: r.get(1)?,
                                    session_id: r.get(2)?,
                                },
                                r.get::<_, String>(3)?,
                                r.get::<_, i64>(4)?,
                            ))
                        },
                    )
                    .optional()?)
            })
            .await?;
        let Some((grant, jkt, expires)) = row else {
            return Err(resource_error("invalid_token", "unknown token"));
        };
        if expires < now() {
            return Err(resource_error("invalid_token", "token expired"));
        }
        if jkt != thumbprint {
            return Err(resource_error(
                "invalid_token",
                "token bound to another key",
            ));
        }
        Ok(grant)
    }
}

/// `http://127.0.0.1:PORT/callback` or `http://[::1]:PORT/callback`, any
/// port: RFC 8252 loopback redirection for a native app.
pub fn is_loopback_redirect(uri: &str) -> bool {
    let Ok(url) = reqwest_url(uri) else {
        return false;
    };
    url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1") | Some("[::1]"))
        && url.port().is_some()
        && url.path() == "/callback"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
}

fn reqwest_url(uri: &str) -> Result<atproto_oauth::reqwest::Url, OAuthError> {
    atproto_oauth::reqwest::Url::parse(uri)
        .map_err(|_| OAuthError::new("invalid_request", "bad URL"))
}

/// The `jti` claim of a JWT, without verifying it (the caller has).
fn proof_jti(jwt: &str) -> Option<String> {
    use base64::Engine as _;
    let payload = jwt.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    claims["jti"].as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::is_loopback_redirect;

    #[test]
    fn loopback_redirects() {
        assert!(is_loopback_redirect("http://127.0.0.1:53682/callback"));
        assert!(is_loopback_redirect("http://[::1]:53682/callback"));
        for bad in [
            "https://127.0.0.1:53682/callback",
            "http://localhost:53682/callback",
            "http://127.0.0.1/callback",
            "http://127.0.0.1:53682/other",
            "http://127.0.0.1:53682/callback?x=1",
            "http://evil.example:53682/callback",
            "http://user@127.0.0.1:53682/callback",
        ] {
            assert!(!is_loopback_redirect(bad), "{bad}");
        }
    }
}
