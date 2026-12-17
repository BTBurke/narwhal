//! Finding, checking and installing a new version of the app
//! (`docs/deploying.md`, "Updates").
//!
//! `download/LATEST` names the newest release; `download/vX/release.json`
//! describes it and is signed with our release key, whose public half is
//! built in. Nothing from the network is used before that signature, then the
//! file's own size and SHA-256, have been checked. [`Place`] is the installed
//! app; [`Staged`] a new one, checked and unpacked beside it, one rename away.
//!
//! Everything blocks: call it from a thread. No gpui here.

mod place;
mod release;

use std::io::Read as _;
use std::time::Duration;

pub use place::{Place, Staged};
pub use release::{File, PublicKey, Release};
pub use semver::Version;

/// Where releases are, without a trailing slash.
pub const DOWNLOADS: &str = "https://narwhal.at/download";

/// What went wrong, in words the user can be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub(crate) fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Turn an error into ours, saying what was being done.
pub(crate) fn during<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> Error {
    move |error| Error(format!("{what}: {error}"))
}

/// The releases on a server, and the key they are signed with.
#[derive(Clone)]
pub struct Source {
    base: String,
    key: PublicKey,
    http: reqwest::blocking::Client,
}

impl Source {
    pub fn new(base: &str, key: PublicKey, user_agent: &str) -> Result<Self> {
        // reqwest is built without a TLS provider of its own.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::blocking::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(Duration::from_secs(15))
            // The whole request, so a slow download has to fit in it.
            .timeout(Duration::from_secs(30 * 60))
            .build()
            .map_err(during("could not start the HTTP client"))?;
        Ok(Self {
            base: base.trim_end_matches('/').to_owned(),
            key,
            http,
        })
    }

    /// The newest release, its signature checked.
    pub fn newest(&self) -> Result<Release> {
        let tag = self.small("LATEST")?;
        let tag = String::from_utf8_lossy(&tag).trim().to_owned();
        let version = tag
            .strip_prefix('v')
            .and_then(|version| Version::parse(version).ok())
            .ok_or_else(|| Error::new("the server's newest version makes no sense"))?;
        let json = self.small(&format!("v{version}/release.json"))?;
        let signature = self.small(&format!("v{version}/release.json.sig"))?;
        let release = Release::verify(json, signature, &self.key)?;
        // A signed older release must not pass for this one.
        if release.version != version {
            return Err(Error::new("the release is not the one the server named"));
        }
        Ok(release)
    }

    fn get(&self, path: &str) -> Result<reqwest::blocking::Response> {
        self.http
            .get(format!("{}/{path}", self.base))
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|error| Error(format!("could not download: {}", error.without_url())))
    }

    /// One of the small files that describe a release.
    fn small(&self, path: &str) -> Result<Vec<u8>> {
        const MOST: u64 = 64 * 1024;
        let mut bytes = Vec::new();
        self.get(path)?
            .take(MOST + 1)
            .read_to_end(&mut bytes)
            .map_err(during("could not download"))?;
        if bytes.len() as u64 > MOST {
            return Err(Error::new("the server's answer is too long"));
        }
        Ok(bytes)
    }
}
