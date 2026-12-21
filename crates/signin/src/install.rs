//! The install's identity with the install service (`docs/signing-in.md`,
//! "Install identity", "The install service").
//!
//! Every request that names the install is a compact JWS signed by the
//! install key (ES256): registration carries the public key in its header,
//! the others are checked against the key the service holds. Each says which
//! URL it is for (`aud`) and lives five minutes; `iat` is backdated a little,
//! since this runs on people's computers and their clocks.
//!
//! What gets logged: the install's hostname (the public client id) and the
//! `cf-ray` of each answer, so a report can be matched with the service's own
//! log line. Never a token or a key.

use atproto_identity::key::{KeyData, sign, to_public};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::{info, warn};

use crate::error::{Error, Result};

/// How far back `iat` is put, for a clock that runs a little fast.
const BACKDATE_SECS: i64 = 30;
/// How long a signed request lives (the service allows ten minutes at most).
const LIFETIME_SECS: i64 = 300;
/// The longest machine name the service takes, in characters.
const MACHINE_MAX: usize = 256;

/// The OS name the service knows.
pub fn os() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

/// The computer's name as its user sees it: on macOS the Sharing name ("Bob's
/// MacBook Pro"), on Linux the pretty hostname when one is set, else the host
/// name without its domain. The service cleans it into a DNS label and keeps
/// it (less control characters) for the Apps page.
pub fn machine_name() -> String {
    let name = pretty_name()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| {
            let host = gethostname::gethostname().to_string_lossy().into_owned();
            host.split('.').next().unwrap_or_default().to_owned()
        });
    name.trim().chars().take(MACHINE_MAX).collect()
}

#[cfg(target_os = "macos")]
fn pretty_name() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(target_os = "linux")]
fn pretty_name() -> Option<String> {
    let text = std::fs::read_to_string("/etc/machine-info").ok()?;
    pretty_hostname(&text)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn pretty_name() -> Option<String> {
    None
}

/// `PRETTY_HOSTNAME` from `/etc/machine-info` (an env-style file, the value
/// possibly quoted).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn pretty_hostname(text: &str) -> Option<String> {
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("PRETTY_HOSTNAME="))?;
    let value = value.trim();
    let unquoted = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(value);
    Some(unquoted.replace("\\\"", "\"").replace("\\\\", "\\"))
}

/// A compact JWS over `claims`, ES256 by `key`, with `header` (whose `alg`
/// this sets).
pub(crate) fn jws(key: &KeyData, mut header: Value, claims: &Value) -> Result<String> {
    header["alg"] = json!("ES256");
    header["typ"] = json!("JWT");
    let encode = |value: &Value| -> Result<String> {
        let bytes =
            serde_json::to_vec(value).map_err(|_| Error::Config("a token could not be encoded"))?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    };
    let content = format!("{}.{}", encode(&header)?, encode(claims)?);
    let signature = sign(key, content.as_bytes()).map_err(|_| Error::BadKey)?;
    Ok(format!("{content}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

/// `aud`, `iat` and `exp` for a request at `now`.
fn timed(audience: &str, now: i64) -> Value {
    let iat = now - BACKDATE_SECS;
    json!({ "aud": audience, "iat": iat, "exp": iat + LIFETIME_SECS })
}

/// The public half of `key` as a bare JWK: `{kty, crv, x, y}`.
fn public_jwk(key: &KeyData) -> Result<Value> {
    let public = to_public(key).map_err(|_| Error::BadKey)?;
    let wrapped = atproto_oauth::jwk::generate(&public).map_err(|_| Error::BadKey)?;
    let full = serde_json::to_value(&wrapped).map_err(|_| Error::BadKey)?;
    let mut jwk = serde_json::Map::new();
    for member in ["kty", "crv", "x", "y"] {
        let value = full.get(member).ok_or(Error::BadKey)?;
        jwk.insert(member.to_owned(), value.clone());
    }
    Ok(Value::Object(jwk))
}

/// Where registrations go: `https://clients.<domain>/`.
pub(crate) fn registration_url(domain: &str) -> String {
    format!("https://clients.{domain}/")
}

/// The registration request's body.
pub(crate) fn registration(key: &KeyData, domain: &str, machine: &str, now: i64) -> Result<String> {
    let mut claims = timed(&registration_url(domain), now);
    claims["machine"] = json!(machine);
    claims["os"] = json!(os());
    jws(key, json!({ "jwk": public_jwk(key)? }), &claims)
}

/// `https://<hostname>/oauth/start?request=<JWS>`: what the browser opens to
/// begin a sign-in.
pub(crate) fn start_url(
    key: &KeyData,
    hostname: &str,
    authorization_url: &str,
    state: &str,
    port: u16,
    now: i64,
) -> Result<String> {
    let audience = format!("https://{hostname}/oauth/start");
    let mut claims = timed(&audience, now);
    claims["authorization_url"] = json!(authorization_url);
    claims["state"] = json!(state);
    claims["port"] = json!(port);
    let token = jws(key, json!({}), &claims)?;
    Ok(format!("{audience}?request={token}"))
}

/// The bearer token for `DELETE https://<hostname>/installs/self`.
pub(crate) fn removal(key: &KeyData, hostname: &str, now: i64) -> Result<(String, String)> {
    let url = format!("https://{hostname}/installs/self");
    let mut claims = timed(&url, now);
    claims["htm"] = json!("DELETE");
    Ok((url, jws(key, json!({}), &claims)?))
}

/// The bearer token for the live-update socket, `GET https://<hostname>/notices`
/// (opened as `wss://`).
pub(crate) fn notices_request(key: &KeyData, hostname: &str, now: i64) -> Result<String> {
    let mut claims = timed(&format!("https://{hostname}/notices"), now);
    claims["htm"] = json!("GET");
    jws(key, json!({}), &claims)
}

/// The bearer token for `POST https://<hostname>/reports` with `body`: it
/// carries the body's SHA-256 (`bh`), so it can't carry another report.
pub(crate) fn report_request(
    key: &KeyData,
    hostname: &str,
    body: &[u8],
    now: i64,
) -> Result<(String, String)> {
    use sha2::Digest as _;
    let url = format!("https://{hostname}/reports");
    let mut claims = timed(&url, now);
    claims["htm"] = json!("POST");
    claims["bh"] = json!(URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(body)));
    Ok((url, jws(key, json!({}), &claims)?))
}

#[derive(Deserialize)]
struct Stored {
    id: String,
}

/// Send a report (`docs/reports.md`). Answers the id the service stored it
/// under. Nothing of the report is logged.
pub(crate) async fn send_report(
    http: &reqwest::Client,
    key: &KeyData,
    hostname: &str,
    body: Vec<u8>,
    now: i64,
) -> Result<String> {
    let (url, token) = report_request(key, hostname, &body, now)?;
    let response = http
        .post(&url)
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|error| {
            warn!(error = %error, install = %hostname, "report upload failed");
            Error::Network("the report service could not be reached".into())
        })?;
    let status = response.status().as_u16();
    let ray = ray(&response);
    if !response.status().is_success() {
        warn!(status, ray = %ray, install = %hostname, "report refused");
        return Err(Error::Install {
            status,
            what: "report",
        });
    }
    let stored: Stored = response
        .json()
        .await
        .map_err(|_| Error::Protocol("the report service's answer was not its own"))?;
    info!(status, ray = %ray, report = %stored.id, "report stored");
    Ok(stored.id)
}

#[derive(Deserialize)]
struct Registered {
    hostname: String,
}

/// Register `key` with the service at `domain`; answers the install's hostname.
pub(crate) async fn register(
    http: &reqwest::Client,
    key: &KeyData,
    domain: &str,
    now: i64,
) -> Result<String> {
    let body = registration(key, domain, &machine_name(), now)?;
    let response = http
        .post(registration_url(domain))
        .header("Content-Type", "application/jwt")
        .body(body)
        .send()
        .await
        .map_err(|error| {
            warn!(error = %error, "install registration failed");
            Error::Network("the install service could not be reached".into())
        })?;
    let status = response.status().as_u16();
    let ray = ray(&response);
    if !response.status().is_success() {
        warn!(status, ray = %ray, "install registration refused");
        return Err(Error::Install {
            status,
            what: "registration",
        });
    }
    let registered: Registered = response
        .json()
        .await
        .map_err(|_| Error::Protocol("the install service's answer was not its own"))?;
    let suffix = format!(".{domain}");
    let label = registered.hostname.strip_suffix(&suffix).unwrap_or("");
    if label.is_empty()
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(Error::Protocol(
            "the install service answered a strange hostname",
        ));
    }
    info!(status, ray = %ray, install = %registered.hostname, "install registered");
    Ok(registered.hostname)
}

/// Remove the install from the service: its key leaves the metadata, and every
/// session using it ends once the PDSes' caches expire.
pub(crate) async fn remove(
    http: &reqwest::Client,
    key: &KeyData,
    hostname: &str,
    now: i64,
) -> Result<()> {
    let (url, token) = removal(key, hostname, now)?;
    let response = http
        .delete(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| {
            warn!(error = %error, install = %hostname, "install removal failed");
            Error::Network("the install service could not be reached".into())
        })?;
    let status = response.status().as_u16();
    let ray = ray(&response);
    // Gone already is as good as removed.
    if response.status().is_success() || status == 404 {
        info!(status, ray = %ray, install = %hostname, "install removed");
        Ok(())
    } else {
        warn!(status, ray = %ray, install = %hostname, "install removal refused");
        Err(Error::Install {
            status,
            what: "removal",
        })
    }
}

/// Cloudflare's id for the request, which its logs carry too.
fn ray(response: &reqwest::Response) -> String {
    response
        .headers()
        .get("cf-ray")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("-")
        .chars()
        .take(64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use atproto_identity::key::{KeyType, generate_key, validate};

    fn parts(token: &str) -> (Value, Value, Vec<u8>, String) {
        let pieces: Vec<&str> = token.split('.').collect();
        assert_eq!(pieces.len(), 3);
        let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).unwrap();
        (
            serde_json::from_slice(&decode(pieces[0])).unwrap(),
            serde_json::from_slice(&decode(pieces[1])).unwrap(),
            decode(pieces[2]),
            format!("{}.{}", pieces[0], pieces[1]),
        )
    }

    #[test]
    fn registration_is_signed_with_the_key_it_carries() {
        let key = generate_key(KeyType::P256Private).unwrap();
        let token = registration(&key, "narwhal.at", "Bob's box", 1_000_000).unwrap();
        let (header, claims, signature, content) = parts(&token);
        assert_eq!(header["alg"], "ES256");
        let jwk = header["jwk"].as_object().unwrap();
        let mut members: Vec<&str> = jwk.keys().map(String::as_str).collect();
        members.sort_unstable();
        assert_eq!(members, ["crv", "kty", "x", "y"]);
        assert_eq!(claims["aud"], "https://clients.narwhal.at/");
        assert_eq!(claims["machine"], "Bob's box");
        assert_eq!(claims["os"], os());
        let (iat, exp) = (
            claims["iat"].as_i64().unwrap(),
            claims["exp"].as_i64().unwrap(),
        );
        assert!(iat < 1_000_000 && exp > 1_000_000 && exp - iat <= 600);
        let public = to_public(&key).unwrap();
        validate(&public, &signature, content.as_bytes()).unwrap();
        // The bare r||s form JWS uses, not DER.
        assert_eq!(signature.len(), 64);
    }

    #[test]
    fn the_start_url_carries_what_the_service_checks() {
        let key = generate_key(KeyType::P256Private).unwrap();
        let authorize = "https://pds.example/oauth/authorize?client_id=x&request_uri=y";
        let url = start_url(
            &key,
            "client-abcdabcdabcd.narwhal.at",
            authorize,
            "s".repeat(43).as_str(),
            41234,
            5,
        )
        .unwrap();
        let token = url
            .strip_prefix("https://client-abcdabcdabcd.narwhal.at/oauth/start?request=")
            .unwrap();
        let (header, claims, _, _) = parts(token);
        assert!(header.get("jwk").is_none());
        assert_eq!(
            claims["aud"],
            "https://client-abcdabcdabcd.narwhal.at/oauth/start"
        );
        assert_eq!(claims["authorization_url"], authorize);
        assert_eq!(claims["port"], 41234);
    }

    #[test]
    fn removal_names_its_method() {
        let key = generate_key(KeyType::P256Private).unwrap();
        let (url, token) = removal(&key, "client-abcdabcdabcd.narwhal.at", 5).unwrap();
        assert_eq!(url, "https://client-abcdabcdabcd.narwhal.at/installs/self");
        let (_, claims, _, _) = parts(&token);
        assert_eq!(claims["htm"], "DELETE");
        assert_eq!(claims["aud"], url);
    }

    #[test]
    fn the_notices_token_names_its_url_and_method() {
        let key = generate_key(KeyType::P256Private).unwrap();
        let token = notices_request(&key, "client-abcdabcdabcd.narwhal.at", 5).unwrap();
        let (_, claims, _, _) = parts(&token);
        assert_eq!(
            claims["aud"],
            "https://client-abcdabcdabcd.narwhal.at/notices"
        );
        assert_eq!(claims["htm"], "GET");
    }

    #[test]
    fn a_report_token_is_bound_to_its_body() {
        use sha2::Digest as _;
        let key = generate_key(KeyType::P256Private).unwrap();
        let body = br#"{"report_id":"x"}"#;
        let (url, token) = report_request(&key, "client-abcdabcdabcd.narwhal.at", body, 5).unwrap();
        assert_eq!(url, "https://client-abcdabcdabcd.narwhal.at/reports");
        let (_, claims, _, _) = parts(&token);
        assert_eq!(claims["htm"], "POST");
        assert_eq!(claims["aud"], url);
        assert_eq!(
            claims["bh"],
            URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(body))
        );
    }

    #[test]
    fn pretty_hostnames_are_unquoted() {
        assert_eq!(
            pretty_hostname("KEY=1\nPRETTY_HOSTNAME=\"Bob's \\\"Box\\\"\"\n").as_deref(),
            Some("Bob's \"Box\"")
        );
        assert_eq!(
            pretty_hostname("PRETTY_HOSTNAME=plain").as_deref(),
            Some("plain")
        );
        assert_eq!(pretty_hostname("CHASSIS=laptop"), None);
    }

    #[test]
    fn the_machine_name_is_bounded() {
        assert!(machine_name().chars().count() <= MACHINE_MAX);
    }
}
