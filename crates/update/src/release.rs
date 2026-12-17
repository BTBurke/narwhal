//! `release.json`: what a release is, as `scripts/sign-release.sh` writes it.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::Path;

use base64::Engine as _;
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use semver::Version;
use serde::Deserialize;

use crate::{Error, Result, during};

const JSON: &str = "release.json";
const SIGNATURE: &str = "release.json.sig";

/// The release key's public half: an uncompressed P-256 point.
#[derive(Clone)]
pub struct PublicKey(Vec<u8>);

impl PublicKey {
    /// The key every real release is signed with.
    pub fn built_in() -> Self {
        Self::from_pem(include_str!("../release.pub.pem")).expect("the built-in key is valid")
    }

    pub fn from_point(point: &[u8]) -> Self {
        Self(point.to_vec())
    }

    fn from_pem(pem: &str) -> Option<Self> {
        let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(body)
            .ok()?;
        // A P-256 SubjectPublicKeyInfo is a fixed 26-byte header and the point.
        (der.len() == 91 && der[26] == 4).then(|| Self(der[26..].to_vec()))
    }
}

/// One platform's download.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct File {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Deserialize)]
struct Json {
    format: u32,
    version: String,
    minimum: String,
    #[serde(default)]
    changelog: Option<String>,
    files: BTreeMap<String, File>,
}

/// A release whose signature has been checked.
#[derive(Debug, Clone)]
pub struct Release {
    pub version: Version,
    /// The oldest version that may still sync.
    pub minimum: Version,
    /// The page that says what changed.
    pub changelog: Option<String>,
    files: BTreeMap<String, File>,
    /// What was signed, to keep and check again.
    signed: (Vec<u8>, Vec<u8>),
}

impl Release {
    pub fn verify(json: Vec<u8>, signature: Vec<u8>, key: &PublicKey) -> Result<Self> {
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &key.0)
            .verify(&json, &signature)
            .map_err(|_| Error::new("the release's signature is wrong"))?;
        let parsed: Json =
            serde_json::from_slice(&json).map_err(during("the release can't be read"))?;
        if parsed.format != 1 {
            return Err(Error::new(
                "the release is in a format this version can't read",
            ));
        }
        let version = |text: &str| {
            Version::parse(text).map_err(during("the release has a version that makes no sense"))
        };
        Ok(Self {
            version: version(&parsed.version)?,
            minimum: version(&parsed.minimum)?,
            // It is opened in the browser: nothing but a web page.
            changelog: parsed.changelog.filter(|url| url.starts_with("https://")),
            files: parsed.files,
            signed: (json, signature),
        })
    }

    pub fn is_newer_than(&self, version: &Version) -> bool {
        // Precedence: the commit after a `+` is not part of the order.
        self.version.cmp_precedence(version) == Ordering::Greater
    }

    /// Whether `version` is below the minimum, so it has to stop syncing.
    pub fn refuses(&self, version: &Version) -> bool {
        version.cmp_precedence(&self.minimum) == Ordering::Less
    }

    /// The download for the platform this was built for.
    pub fn file(&self) -> Result<&File> {
        let file = platform()
            .and_then(|platform| self.files.get(platform))
            .ok_or_else(|| Error::new("the release has no download for this computer"))?;
        let plain = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c);
        if file.name.starts_with('.') || !file.name.chars().all(plain) {
            return Err(Error::new("the release's download has a bad name"));
        }
        Ok(file)
    }

    /// Keep it in `dir`, so the next launch knows the minimum at once.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(JSON), &self.signed.0)?;
        std::fs::write(dir.join(SIGNATURE), &self.signed.1)
    }

    /// The one kept in `dir`, checked again.
    pub fn load(dir: &Path, key: &PublicKey) -> Option<Self> {
        let json = std::fs::read(dir.join(JSON)).ok()?;
        let signature = std::fs::read(dir.join(SIGNATURE)).ok()?;
        Self::verify(json, signature, key).ok()
    }
}

/// The name `release.json` has for this platform.
fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("macos", "aarch64") => Some("macos-arm64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Written and signed by scripts/sign-release.sh with the real key.
    const JSON: &[u8] = include_bytes!("../tests/release.json");
    const SIGNATURE: &[u8] = include_bytes!("../tests/release.json.sig");

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn the_real_key_signs_what_the_app_accepts() {
        let key = PublicKey::built_in();
        let release = Release::verify(JSON.to_vec(), SIGNATURE.to_vec(), &key).unwrap();
        assert_eq!(release.version, v("0.1.0-alpha.1"));
        assert_eq!(release.files.len(), 3);

        let mut changed = JSON.to_vec();
        *changed.last_mut().unwrap() = b' ';
        assert!(Release::verify(changed, SIGNATURE.to_vec(), &key).is_err());
        assert!(Release::verify(JSON.to_vec(), Vec::new(), &key).is_err());
    }

    #[test]
    fn install_sh_has_the_same_key() {
        let pem = include_str!("../release.pub.pem").trim();
        assert!(include_str!("../../../scripts/install.sh").contains(pem));
    }

    #[test]
    fn versions_compare_without_the_commit() {
        let key = PublicKey::built_in();
        let mut release = Release::verify(JSON.to_vec(), SIGNATURE.to_vec(), &key).unwrap();
        release.version = v("0.1.0-alpha.10");
        release.minimum = v("0.1.0-alpha.3");
        assert!(release.is_newer_than(&v("0.1.0-alpha.9+1a2b3c4")));
        assert!(!release.is_newer_than(&v("0.1.0-alpha.10+1a2b3c4")));
        assert!(!release.is_newer_than(&v("0.1.0")));
        assert!(release.refuses(&v("0.1.0-alpha.2+1a2b3c4")));
        assert!(!release.refuses(&v("0.1.0-alpha.3+1a2b3c4")));
    }
}
