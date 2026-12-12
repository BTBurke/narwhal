//! Finding a repo's space host and its commit-MAC key from the DID document.
//!
//! A space read names the repo's own DID. The service the repo host listens at
//! is the document's `#atproto_pds` service endpoint, and the P-256 key a
//! commit MAC is derived against is its `#atproto_kem` verification method
//! (`spaces::kem_key`). `docs/signing-in.md` "Reading a space".

use anyhow::{Context, anyhow};
use atproto_identity::key::KeyData;
use serde_json::Value;
use url::Url;

/// Where a repo's space reads go, and the key that verifies their commit MACs.
#[derive(Clone)]
pub struct SpaceHost {
    /// The `#atproto_pds` service endpoint.
    pub url: Url,
    /// The `#atproto_kem` key.
    pub kem: KeyData,
}

/// Resolve `did`'s document and take its space host and KEM key.
pub async fn space_host(did: &str, http: &reqwest::Client) -> anyhow::Result<SpaceHost> {
    let document = resolve_document(did, http).await?;
    let endpoint = service_endpoint(&document, "atproto_pds")
        .ok_or_else(|| anyhow!("the DID document has no #atproto_pds service"))?;
    let url =
        Url::parse(endpoint).with_context(|| format!("#atproto_pds is not a URL: {endpoint}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(anyhow!("#atproto_pds is not an http(s) URL"));
    }
    let kem = spaces::kem_key(&document).context("the #atproto_kem key")?;
    Ok(SpaceHost { url, kem })
}

/// Resolve a DID document: `did:web` at its well-known (or path) document,
/// every other method at the PLC directory.
pub async fn resolve_document(did: &str, http: &reqwest::Client) -> anyhow::Result<Value> {
    let url = document_url(did)?;
    let response = http
        .get(&url)
        .send()
        .await
        .with_context(|| format!("resolving {did}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(anyhow!("resolving {did} failed: HTTP {status}"));
    }
    response
        .json()
        .await
        .with_context(|| format!("{did}'s document is not JSON"))
}

/// Where a DID's document lives.
pub fn document_url(did: &str) -> anyhow::Result<String> {
    if let Some(rest) = did.strip_prefix("did:web:") {
        let mut parts = rest.split(':');
        let host = parts.next().unwrap_or_default();
        if host.is_empty() {
            return Err(anyhow!("a did:web has no host"));
        }
        let path: Vec<&str> = parts.collect();
        if path.is_empty() {
            return Ok(format!("https://{host}/.well-known/did.json"));
        }
        return Ok(format!("https://{host}/{}/did.json", path.join("/")));
    }
    if did.starts_with("did:") {
        return Ok(format!("https://plc.directory/{did}"));
    }
    Err(anyhow!("not a DID"))
}

/// The endpoint of a service in a DID document, by its fragment (`atproto_pds`
/// matches `#atproto_pds`). Both the standard `service` array and the older
/// `services` spelling are read.
pub fn service_endpoint<'a>(document: &'a Value, fragment: &str) -> Option<&'a str> {
    let services = document
        .get("service")
        .or_else(|| document.get("services"))
        .and_then(Value::as_array)?;
    services.iter().find_map(|service| {
        let id = service.get("id")?.as_str()?;
        let named = id == fragment || id.strip_prefix('#') == Some(fragment);
        if !named {
            return None;
        }
        let endpoint = service.get("serviceEndpoint")?;
        endpoint
            .as_str()
            .or_else(|| endpoint.get("uri").and_then(Value::as_str))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn did_web_documents() {
        assert_eq!(
            document_url("did:web:example.com").unwrap(),
            "https://example.com/.well-known/did.json"
        );
        assert_eq!(
            document_url("did:web:example.com:mail:alice").unwrap(),
            "https://example.com/mail/alice/did.json"
        );
        assert_eq!(
            document_url("did:plc:abc").unwrap(),
            "https://plc.directory/did:plc:abc"
        );
        assert!(document_url("someone.example").is_err());
    }

    #[test]
    fn the_pds_service_endpoint_is_read() {
        let document = json!({
            "id": "did:plc:x",
            "service": [
                { "id": "#other", "serviceEndpoint": "https://other.example" },
                { "id": "#atproto_pds", "serviceEndpoint": "https://pds.example" }
            ]
        });
        assert_eq!(
            service_endpoint(&document, "atproto_pds"),
            Some("https://pds.example")
        );
        assert_eq!(service_endpoint(&document, "missing"), None);

        let older = json!({
            "services": [{ "id": "atproto_pds", "serviceEndpoint": { "uri": "https://pds.example" } }]
        });
        assert_eq!(
            service_endpoint(&older, "atproto_pds"),
            Some("https://pds.example")
        );
    }
}
