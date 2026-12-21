//! Where the install's secrets are kept: its client key, and each account's
//! session (DPoP key, access and refresh tokens).
//!
//! Everything is one [`Vault`], stored as one item, so the OS asks about the
//! keyring at most once. Beside it, a [`Summary`] says what the vault holds
//! without any secret in it: the install's hostname and each account's DID and
//! PDS. The app reads the summary at launch, which never touches the keyring;
//! the vault itself is opened only when a request needs a token, or after the
//! user presses Sign in (`docs/signing-in.md`, "The keyring").
//!
//! [`KeyringStorage`] keeps the summary in a marker file (`keyring.json`) and
//! reads the keyring only when the marker says there is something there.
//! [`FileStorage`] keeps the vault in a private file whose summary costs
//! nothing to read. [`MemoryStorage`] is for tests. Never construct
//! [`KeyringStorage`] in a test: it would read the real keyring.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The keyring service name; the vault is its one entry.
pub const KEYRING_SERVICE: &str = "narwhal";
/// The vault's entry under [`KEYRING_SERVICE`].
const KEYRING_ENTRY: &str = "install";

/// Everything secret the install holds.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Vault {
    /// The install's client identity, once made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallRecord>,
    /// Sessions by the caller's account name.
    #[serde(default)]
    pub accounts: BTreeMap<String, Session>,
}

/// The install's OAuth client identity (`docs/signing-in.md`, "Install
/// identity").
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallRecord {
    /// The install service's domain it registered with, e.g. `narwhal.at`.
    pub domain: String,
    /// The P-256 client key as a `did:key:`. A secret.
    pub key: String,
    /// `<label>.<domain>`, once the service has answered. A key saved without
    /// one registers again (the service answers the same hostname).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
}

/// One account's session with its PDS.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Session {
    /// The account's DID.
    pub did: String,
    /// The PDS the session's requests go to.
    pub pds: String,
    /// The authorization server that issued it.
    pub issuer: String,
    /// The DPoP private key as a `did:key:`. A secret.
    pub dpop_key: String,
    /// The current access token. A secret.
    pub access_token: String,
    /// Unix seconds at which the access token expires (by our clock).
    pub access_expires_at: i64,
    /// The current refresh token. A secret, rotated at every refresh.
    pub refresh_token: String,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vault")
            .field("install", &self.install)
            .field("accounts", &self.accounts)
            .finish()
    }
}

impl fmt::Debug for InstallRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstallRecord")
            .field("domain", &self.domain)
            .field("key", &"<redacted>")
            .field("hostname", &self.hostname)
            .finish()
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("did", &self.did)
            .field("pds", &self.pds)
            .field("issuer", &self.issuer)
            .field("dpop_key", &"<redacted>")
            .field("access_token", &"<redacted>")
            .field("access_expires_at", &self.access_expires_at)
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

/// What a [`Vault`] holds, with nothing secret in it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Summary {
    /// The install's hostname, once registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Each signed-in account, by the caller's name for it.
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountSummary>,
}

/// An account in a [`Summary`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountSummary {
    /// The account's DID.
    pub did: String,
    /// Its PDS.
    pub pds: String,
}

impl Vault {
    /// What this vault holds, without its secrets.
    pub fn summary(&self) -> Summary {
        Summary {
            hostname: self
                .install
                .as_ref()
                .and_then(|install| install.hostname.clone()),
            accounts: self
                .accounts
                .iter()
                .map(|(name, session)| {
                    (
                        name.clone(),
                        AccountSummary {
                            did: session.did.clone(),
                            pds: session.pds.clone(),
                        },
                    )
                })
                .collect(),
        }
    }

    /// Whether there is nothing to keep.
    pub fn is_empty(&self) -> bool {
        self.install.is_none() && self.accounts.is_empty()
    }
}

/// Where the [`Vault`] is kept.
pub trait Storage: Send + Sync {
    /// What is stored, without opening the vault: never a keyring prompt.
    fn summary(&self) -> Result<Option<Summary>>;

    /// The vault, if [`Storage::summary`] says there is one. Opening it may
    /// bring up the OS's keyring prompt.
    fn load(&self) -> Result<Option<Vault>>;

    /// The vault even when the summary is missing: after the user pressed Sign
    /// in, so an install key the summary lost is found, not replaced.
    fn open(&self) -> Result<Option<Vault>> {
        self.load()
    }

    /// Store (or replace) the vault. An empty one is deleted instead.
    fn save(&self, vault: &Vault) -> Result<()>;

    /// Forget everything. Missing is not an error.
    fn delete(&self) -> Result<()>;
}

/// An in-memory [`Storage`], for tests.
#[derive(Debug, Default)]
pub struct MemoryStorage {
    vault: Mutex<Option<Vault>>,
    /// How many times the vault was opened: tests check launch doesn't.
    opens: Mutex<usize>,
}

impl MemoryStorage {
    /// An empty store.
    pub fn new() -> MemoryStorage {
        MemoryStorage::default()
    }

    /// How many times [`Storage::load`] or [`Storage::open`] read the vault.
    pub fn opens(&self) -> usize {
        *lock(&self.opens)
    }
}

impl Storage for MemoryStorage {
    fn summary(&self) -> Result<Option<Summary>> {
        Ok(lock(&self.vault).as_ref().map(Vault::summary))
    }

    fn load(&self) -> Result<Option<Vault>> {
        *lock(&self.opens) += 1;
        Ok(lock(&self.vault).clone())
    }

    fn save(&self, vault: &Vault) -> Result<()> {
        *lock(&self.vault) = (!vault.is_empty()).then(|| vault.clone());
        Ok(())
    }

    fn delete(&self) -> Result<()> {
        *lock(&self.vault) = None;
        Ok(())
    }
}

/// The OS keyring: the [`Vault`] as JSON in one entry, and its [`Summary`] in
/// a marker file the app can read without the keyring.
///
/// Without the marker the keyring is never read at launch, so a first run
/// shows no prompt. The marker is written after the keyring took the vault,
/// and removed after the entry is deleted. On Linux this is the Secret Service
/// (through `keyring`'s pure-Rust zbus store). Keyring errors are reported by
/// kind only.
pub struct KeyringStorage {
    service: String,
    marker: PathBuf,
}

impl KeyringStorage {
    /// The vault under [`KEYRING_SERVICE`], its marker at `marker`.
    pub fn new(marker: impl Into<PathBuf>) -> KeyringStorage {
        KeyringStorage {
            service: KEYRING_SERVICE.to_owned(),
            marker: marker.into(),
        }
    }

    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, KEYRING_ENTRY)
            .map_err(|_| Error::Storage("the OS keyring is unavailable".into()))
    }

    fn read_entry(&self) -> Result<Option<Vault>> {
        match self.entry()?.get_password() {
            Ok(json) => serde_json::from_str(&json)
                .map(Some)
                .map_err(|_| Error::Corrupt("the keyring entry is not Narwhal's")),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(Error::Storage(
                "the OS keyring refused to read Narwhal's entry".into(),
            )),
        }
    }
}

impl fmt::Debug for KeyringStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringStorage")
            .field("service", &self.service)
            .field("marker", &self.marker)
            .finish()
    }
}

impl Storage for KeyringStorage {
    fn summary(&self) -> Result<Option<Summary>> {
        read_json(&self.marker, "the keyring marker")
    }

    fn load(&self) -> Result<Option<Vault>> {
        if !self.marker.exists() {
            return Ok(None);
        }
        self.read_entry()
    }

    fn open(&self) -> Result<Option<Vault>> {
        self.read_entry()
    }

    fn save(&self, vault: &Vault) -> Result<()> {
        if vault.is_empty() {
            return self.delete();
        }
        let json = serde_json::to_string(vault)
            .map_err(|_| Error::Storage("the vault could not be serialised".into()))?;
        self.entry()?
            .set_password(&json)
            .map_err(|_| Error::Storage("the OS keyring refused to save Narwhal's entry".into()))?;
        write_private(&self.marker, &vault.summary(), "the keyring marker")
    }

    fn delete(&self) -> Result<()> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(_) => {
                return Err(Error::Storage(
                    "the OS keyring refused to delete Narwhal's entry".into(),
                ));
            }
        }
        remove(&self.marker, "the keyring marker")
    }
}

/// The [`Vault`] in a private file (`0600`, in a `0700` directory), for a
/// desktop with no keyring and for a home of its own (`places`). Its summary
/// is read from the same file: there is no prompt to avoid.
pub struct FileStorage {
    path: PathBuf,
}

impl FileStorage {
    /// The vault at `dir/secrets.json`.
    pub fn new(dir: impl AsRef<Path>) -> FileStorage {
        FileStorage {
            path: dir.as_ref().join("secrets.json"),
        }
    }

    /// Whether there is a vault file, readable or not.
    pub fn holds(&self) -> bool {
        self.path.exists()
    }
}

impl fmt::Debug for FileStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileStorage")
            .field("path", &self.path)
            .finish()
    }
}

impl Storage for FileStorage {
    fn summary(&self) -> Result<Option<Summary>> {
        Ok(self.load()?.map(|vault| vault.summary()))
    }

    fn load(&self) -> Result<Option<Vault>> {
        read_json(&self.path, "the secrets file")
    }

    fn save(&self, vault: &Vault) -> Result<()> {
        if vault.is_empty() {
            return self.delete();
        }
        write_private(&self.path, vault, "the secrets file")
    }

    fn delete(&self) -> Result<()> {
        remove(&self.path, "the secrets file")
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path, what: &str) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| Error::Corrupt("a stored file is not Narwhal's")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::Storage(format!("{what} could not be read"))),
    }
}

/// Write `value` as JSON, private to the user, replacing the file whole so a
/// crash leaves the old one or the new one.
fn write_private<T: Serialize>(path: &Path, value: &T, what: &str) -> Result<()> {
    let json = serde_json::to_vec(value)
        .map_err(|_| Error::Storage(format!("{what} could not be serialised")))?;
    let dir = path
        .parent()
        .ok_or_else(|| Error::Storage(format!("{what} has no directory")))?;
    std::fs::create_dir_all(dir)
        .map_err(|_| Error::Storage(format!("the directory for {what} could not be made")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|_| {
            Error::Storage(format!("the directory for {what} could not be secured"))
        })?;
    }
    let temporary = path.with_extension("json.new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let failed = || Error::Storage(format!("{what} could not be written"));
    let mut file = options.open(&temporary).map_err(|_| failed())?;
    use std::io::Write as _;
    file.write_all(&json).map_err(|_| failed())?;
    file.sync_all().map_err(|_| failed())?;
    drop(file);
    std::fs::rename(&temporary, path).map_err(|_| failed())
}

fn remove(path: &Path, what: &str) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(Error::Storage(format!("{what} could not be removed"))),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> Vault {
        let mut accounts = BTreeMap::new();
        accounts.insert(
            "default".to_owned(),
            Session {
                did: "did:plc:someone".into(),
                pds: "https://pds.example.com".into(),
                issuer: "https://pds.example.com".into(),
                dpop_key: "did:key:zDPOPKEYMATERIAL".into(),
                access_token: "ACCESS-TOKEN-MATERIAL".into(),
                access_expires_at: 1_000_900,
                refresh_token: "REFRESH-TOKEN-MATERIAL".into(),
            },
        );
        Vault {
            install: Some(InstallRecord {
                domain: "narwhal.at".into(),
                key: "did:key:zCLIENTKEYMATERIAL".into(),
                hostname: Some("client-abcdabcdabcd.narwhal.at".into()),
            }),
            accounts,
        }
    }

    #[test]
    fn debug_redacts_secrets() {
        let text = format!("{:?}", vault());
        for secret in ["DPOPKEY", "CLIENTKEY", "ACCESS-TOKEN", "REFRESH-TOKEN"] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(text.contains("did:plc:someone"), "{text}");
        assert!(text.contains("client-abcdabcdabcd.narwhal.at"), "{text}");
    }

    #[test]
    fn the_summary_holds_no_secret() {
        let text = serde_json::to_string(&vault().summary()).unwrap();
        for secret in ["did:key", "TOKEN"] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(text.contains("did:plc:someone"), "{text}");
        assert!(text.contains("https://pds.example.com"), "{text}");
    }

    #[test]
    fn memory_storage_round_trips() {
        let storage = MemoryStorage::new();
        assert!(storage.summary().unwrap().is_none());
        storage.save(&vault()).unwrap();
        assert_eq!(storage.summary().unwrap(), Some(vault().summary()));
        assert_eq!(storage.opens(), 0);
        assert_eq!(storage.load().unwrap(), Some(vault()));
        assert_eq!(storage.opens(), 1);
        storage.save(&Vault::default()).unwrap();
        assert!(storage.load().unwrap().is_none());
    }

    #[test]
    fn file_storage_round_trips_privately() {
        let dir = tempfile::tempdir().unwrap();
        let accounts = dir.path().join("accounts");
        let storage = FileStorage::new(&accounts);
        assert!(!storage.holds());
        assert!(storage.load().unwrap().is_none());
        storage.save(&vault()).unwrap();
        assert!(storage.holds());
        assert_eq!(storage.load().unwrap(), Some(vault()));
        assert_eq!(storage.summary().unwrap(), Some(vault().summary()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&accounts), 0o700);
            assert_eq!(mode(&accounts.join("secrets.json")), 0o600);
        }
        storage.save(&Vault::default()).unwrap();
        assert!(!storage.holds());
        storage.delete().unwrap();
    }

    #[test]
    fn keyring_storage_without_a_marker_never_reads_the_keyring() {
        // An entry that can't exist: were the keyring read, the test machine's
        // keyring would answer (or prompt). The missing marker stops it first.
        let dir = tempfile::tempdir().unwrap();
        let storage = KeyringStorage {
            service: "narwhal-test-never-read".into(),
            marker: dir.path().join("keyring.json"),
        };
        assert!(storage.summary().unwrap().is_none());
        assert!(storage.load().unwrap().is_none());
    }
}
