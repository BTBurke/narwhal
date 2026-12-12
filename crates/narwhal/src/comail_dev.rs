//! A comail account's mailbox in the app, for development only:
//! `just comail HANDLE PASSWORD_FILE`.
//!
//! Signs in with a password session (spaces are alpha and some PDSes still
//! accept one), reads every record of the mailbox space, reduces it with the
//! `comail` crate and fetches the live messages' bytes, all before the window
//! opens. The real app uses OAuth through the sign-in server
//! (`docs/signing-in.md`) and syncs incrementally; none of that is here.

use std::time::Duration;

use anyhow::{Context as _, bail};
use fixtures::{Flags, ImportedMessage};

/// The handle named by `--comail HANDLE` or `MAIL_COMAIL_HANDLE`.
pub fn handle_from_args() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--comail" {
            return args.next();
        }
        if let Some(handle) = arg.strip_prefix("--comail=") {
            return Some(handle.to_owned());
        }
    }
    std::env::var("MAIL_COMAIL_HANDLE").ok()
}

/// One comail folder and its live messages, in comail's folder order.
pub struct Folder {
    pub name: String,
    pub messages: Vec<ImportedMessage>,
}

pub fn load(handle: &str) -> anyhow::Result<Vec<Folder>> {
    let password_file = std::env::var_os("MAIL_COMAIL_PASSWORD_FILE")
        .context("set MAIL_COMAIL_PASSWORD_FILE to a file holding the account password")?;
    let password = std::fs::read_to_string(&password_file)
        .with_context(|| format!("read {}", password_file.to_string_lossy()))?;
    let http = client()?;

    let did = resolve_handle(&http, handle)?;
    let pds = pds_for(&http, &did)?;
    let session: serde_json::Value = post_json(
        &http,
        &format!("{pds}/xrpc/com.atproto.server.createSession"),
        None,
        &serde_json::json!({ "identifier": handle, "password": password.trim_end_matches(['\r', '\n']) }),
    )
    .context("sign in")?;
    let token = session["accessJwt"]
        .as_str()
        .context("no access token")?
        .to_owned();
    let space = comail::mailbox_space(&did);

    let mut entries = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut url = reqwest::Url::parse(&format!("{pds}/xrpc/com.atproto.space.listRecords"))?;
        url.query_pairs_mut()
            .append_pair("space", &space)
            .append_pair("repo", &did)
            .append_pair("limit", "100");
        if let Some(c) = &cursor {
            url.query_pairs_mut().append_pair("cursor", c);
        }
        let page: serde_json::Value =
            get_json(&http, url, &token).context("list mailbox records")?;
        for item in page["records"].as_array().context("no records array")? {
            entries.push(
                comail::Entry::from_list_item(item).map_err(|e| anyhow::anyhow!("record: {e}"))?,
            );
        }
        match page["cursor"].as_str() {
            Some(c) if !c.is_empty() => cursor = Some(c.to_owned()),
            _ => break,
        }
    }
    let record_count = entries.len();
    let mailbox = comail::Mailbox::reduce(&did, entries);
    for problem in &mailbox.problems {
        eprintln!(
            "comail: skipped {}: {}",
            short(&problem.subject),
            problem.error
        );
    }
    eprintln!(
        "comail: {record_count} records, {} folders, {} live messages",
        mailbox.live_folders().len(),
        mailbox.live_messages().count()
    );

    let mut folders = Vec::new();
    for folder in mailbox.live_folders() {
        let mut messages = Vec::new();
        for (state, message) in mailbox.messages_in(&folder.folder_id) {
            let mut url = reqwest::Url::parse(&format!("{pds}/xrpc/com.atproto.space.getBlob"))?;
            url.query_pairs_mut()
                .append_pair("space", &space)
                .append_pair("repo", &did)
                .append_pair("cid", &message.raw.link.cid);
            let raw = match get_bytes(&http, url, &token) {
                Ok(raw) => raw,
                Err(err) => {
                    eprintln!(
                        "comail: message {}: {err:#}",
                        short(&state.logical_message_id)
                    );
                    continue;
                }
            };
            if let Err(err) = comail::validate::message_bytes(&did, message, &raw) {
                eprintln!(
                    "comail: message {}: {err}",
                    short(&state.logical_message_id)
                );
                continue;
            }
            let flags = Flags {
                seen: state.has_keyword("$seen"),
                flagged: state.has_keyword("$flagged"),
                answered: state.has_keyword("$answered"),
                draft: state.has_keyword("$draft"),
            };
            let mut imported = crate::eml::imported(raw, flags);
            // When comail took delivery, not the sender's Date header.
            if let Some(at) = message.delivered_at.as_deref().and_then(|t| t.parse().ok()) {
                imported.received_at = at;
            }
            messages.push(imported);
        }
        folders.push(Folder {
            name: folder.name.clone(),
            messages,
        });
    }
    Ok(folders)
}

fn client() -> anyhow::Result<reqwest::blocking::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Ok(reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        // pds.rip sits behind Cloudflare, which refuses some default agents.
        .user_agent("Mozilla/5.0")
        .build()?)
}

fn resolve_handle(http: &reqwest::blocking::Client, handle: &str) -> anyhow::Result<String> {
    if handle.starts_with("did:") {
        return Ok(handle.to_owned());
    }
    let did = http
        .get(format!("https://{handle}/.well-known/atproto-did"))
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.text())
        .with_context(|| format!("resolve {handle} (only the HTTPS method is supported here)"))?;
    let did = did.trim().to_owned();
    if !did.starts_with("did:") {
        bail!("{handle} doesn't resolve to a DID");
    }
    Ok(did)
}

fn pds_for(http: &reqwest::blocking::Client, did: &str) -> anyhow::Result<String> {
    let url = if let Some(host) = did.strip_prefix("did:web:") {
        format!("https://{host}/.well-known/did.json")
    } else {
        format!("https://plc.directory/{did}")
    };
    let doc: serde_json::Value = serde_json::from_slice(
        &http
            .get(url)
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.bytes())
            .context("DID document")?,
    )?;
    doc["service"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| {
            s["id"]
                .as_str()
                .is_some_and(|id| id.ends_with("#atproto_pds"))
        })
        .and_then(|s| s["serviceEndpoint"].as_str())
        .map(|s| s.trim_end_matches('/').to_owned())
        .context("no PDS in the DID document")
}

fn get_json(
    http: &reqwest::blocking::Client,
    url: reqwest::Url,
    token: &str,
) -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::from_slice(&get_bytes(http, url, token)?)?)
}

fn get_bytes(
    http: &reqwest::blocking::Client,
    url: reqwest::Url,
    token: &str,
) -> anyhow::Result<Vec<u8>> {
    let response = http
        .get(url)
        .bearer_auth(token)
        .send()
        .map_err(reqwest::Error::without_url)?;
    let status = response.status();
    let body = response.bytes()?;
    if !status.is_success() {
        bail!(
            "HTTP {status}: {}",
            String::from_utf8_lossy(&body[..body.len().min(300)])
        );
    }
    Ok(body.to_vec())
}

fn post_json(
    http: &reqwest::blocking::Client,
    url: &str,
    token: Option<&str>,
    body: &serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let mut request = http
        .post(url)
        .header("content-type", "application/json")
        .body(body.to_string());
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().map_err(reqwest::Error::without_url)?;
    let status = response.status();
    let bytes = response.bytes()?;
    if !status.is_success() {
        bail!(
            "HTTP {status}: {}",
            String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
        );
    }
    Ok(serde_json::from_slice(&bytes)?)
}

/// An id for logs: the first hex digits only.
fn short(id: &str) -> &str {
    let start = id.find('-').map_or(0, |i| i + 1);
    &id[..(start + 12).min(id.len())]
}
