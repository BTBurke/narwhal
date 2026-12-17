//! Where an account's session is kept: the DPoP private key, the access token
//! and its expiry, the refresh token, and the DID and server URL.
//!
//! One [`Record`] per account. [`KeyringStorage`] puts the record, as JSON, in
//! one OS keyring entry per account; [`MemoryStorage`] is for tests. Never
//! construct [`KeyringStorage`] in a test: it would read the real keyring.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The keyring service name: one entry per account under it.
pub const KEYRING_SERVICE: &str = "atmosphere-mail";

/// One account's stored session.
///
/// The `Debug` implementation redacts the key and both tokens: printing a
/// record is safe.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Record {
    /// The sign-in server the session belongs to, e.g. `https://mail.example.com`.
    pub server: String,
    /// The signed-in account's DID.
    pub did: String,
    /// The DPoP private key as a `did:key:` string. A secret.
    pub dpop_key: String,
    /// The current access token. A secret.
    pub access_token: String,
    /// Unix seconds at which the access token expires (by the client's clock).
    pub access_expires_at: i64,
    /// The current refresh token. A secret, and rotated at every refresh.
    pub refresh_token: String,
}

impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("server", &self.server)
            .field("did", &self.did)
            .field("dpop_key", &"<redacted>")
            .field("access_token", &"<redacted>")
            .field("access_expires_at", &self.access_expires_at)
            .field("refresh_token", &"<redacted>")
            .finish()
    }
}

/// Load, save and delete one account's [`Record`].
///
/// The account key is the caller's identifier for the account (the handle is
/// a natural choice); the record itself carries the DID and server.
pub trait Storage: Send + Sync {
    /// The account's record, or `None` if it isn't stored.
    fn load(&self, account: &str) -> Result<Option<Record>>;

    /// Store (or replace) the account's record.
    fn save(&self, account: &str, record: &Record) -> Result<()>;

    /// Forget the account's record. Missing is not an error.
    fn delete(&self, account: &str) -> Result<()>;
}

/// An in-memory [`Storage`], for tests and for a signed-in session that should
/// not outlive its process.
#[derive(Debug, Default)]
pub struct MemoryStorage {
    records: Mutex<HashMap<String, Record>>,
}

impl MemoryStorage {
    /// An empty store.
    pub fn new() -> MemoryStorage {
        MemoryStorage::default()
    }

    fn records(&self) -> std::sync::MutexGuard<'_, HashMap<String, Record>> {
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Storage for MemoryStorage {
    fn load(&self, account: &str) -> Result<Option<Record>> {
        Ok(self.records().get(account).cloned())
    }

    fn save(&self, account: &str, record: &Record) -> Result<()> {
        self.records().insert(account.to_owned(), record.clone());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        self.records().remove(account);
        Ok(())
    }
}

/// The OS keyring: one entry per account, the [`Record`] serialised as JSON.
///
/// On Linux this is the Secret Service (through `keyring`'s pure-Rust zbus
/// store), so it compiles without desktop libraries. Keyring errors are
/// reported by kind only: their platform payload is not passed through.
pub struct KeyringStorage {
    service: String,
}

impl KeyringStorage {
    /// Stores records under [`KEYRING_SERVICE`].
    pub fn new() -> KeyringStorage {
        KeyringStorage::with_service(KEYRING_SERVICE)
    }

    /// Stores records under a service of the caller's choosing.
    pub fn with_service(service: impl Into<String>) -> KeyringStorage {
        KeyringStorage {
            service: service.into(),
        }
    }

    fn entry(&self, account: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, account)
            .map_err(|_| Error::Storage("the OS keyring is unavailable".into()))
    }
}

impl Default for KeyringStorage {
    fn default() -> Self {
        KeyringStorage::new()
    }
}

impl fmt::Debug for KeyringStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyringStorage")
            .field("service", &self.service)
            .finish()
    }
}

impl Storage for KeyringStorage {
    fn load(&self, account: &str) -> Result<Option<Record>> {
        let entry = self.entry(account)?;
        match entry.get_password() {
            Ok(json) => serde_json::from_str(&json)
                .map(Some)
                .map_err(|_| Error::Corrupt("the keyring entry is not a session record")),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(Error::Storage(
                "the OS keyring refused to read the account".into(),
            )),
        }
    }

    fn save(&self, account: &str, record: &Record) -> Result<()> {
        let json = serde_json::to_string(record)
            .map_err(|_| Error::Storage("the session record could not be serialised".into()))?;
        self.entry(account)?
            .set_password(&json)
            .map_err(|_| Error::Storage("the OS keyring refused to save the account".into()))
    }

    fn delete(&self, account: &str) -> Result<()> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(Error::Storage(
                "the OS keyring refused to delete the account".into(),
            )),
        }
    }
}

/// A file per account, for machines without an OS keyring (a Linux desktop
/// with no Secret Service, headless development servers, CI): one `session.json`, created `0600`, in the
/// account's own directory under the root given to [`FileStorage::new`].
///
/// The OS keyring is the default: file storage leaves the DPoP key and both
/// tokens in a plain file on disk. The app uses it only when Linux has no
/// keyring, or when told to (`MAIL_SIGNIN_STORE=file`).
pub struct FileStorage {
    root: PathBuf,
}

impl FileStorage {
    /// Stores each account in a directory under `root`.
    pub fn new(root: impl Into<PathBuf>) -> FileStorage {
        FileStorage { root: root.into() }
    }

    /// The directory one account's session lives in.
    pub fn account_dir(&self, account: &str) -> PathBuf {
        self.root.join(file_name(account))
    }

    /// Whether the account has a file here, readable or not.
    pub fn holds(&self, account: &str) -> bool {
        self.path(account).exists()
    }

    fn path(&self, account: &str) -> PathBuf {
        self.account_dir(account).join("session.json")
    }
}

impl fmt::Debug for FileStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileStorage")
            .field("root", &self.root)
            .finish()
    }
}

impl Storage for FileStorage {
    fn load(&self, account: &str) -> Result<Option<Record>> {
        match std::fs::read(self.path(account)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| Error::Corrupt("the session file is not a session record")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Error::Storage("the session file could not be read".into())),
        }
    }

    fn save(&self, account: &str, record: &Record) -> Result<()> {
        let json = serde_json::to_vec(record)
            .map_err(|_| Error::Storage("the session record could not be serialised".into()))?;
        let dir = self.account_dir(account);
        std::fs::create_dir_all(&dir)
            .map_err(|_| Error::Storage("the session directory could not be made".into()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| Error::Storage("the session directory could not be secured".into()))?;
        }
        let path = self.path(account);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|_| Error::Storage("the session file could not be written".into()))?;
        use std::io::Write as _;
        file.write_all(&json)
            .map_err(|_| Error::Storage("the session file could not be written".into()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .map_err(|_| Error::Storage("the session file could not be secured".into()))?;
        }
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        match std::fs::remove_file(self.path(account)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(Error::Storage(
                    "the session file could not be removed".into(),
                ));
            }
        }
        // The account directory is only ours; leaving a non-empty one alone
        // is harmless (a cache may share the name).
        let _ = std::fs::remove_dir(self.account_dir(account));
        Ok(())
    }
}

/// A file-system-safe, collision-free name for an account key: anything
/// outside `[A-Za-z0-9._-]` is percent-encoded (`did:plc:x` becomes
/// `did%3Aplc%3Ax`).
fn file_name(account: &str) -> String {
    let mut out = String::with_capacity(account.len() + 4);
    for byte in account.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    if out.is_empty() {
        out.push_str("%00");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> Record {
        Record {
            server: "https://mail.example.com".into(),
            did: "did:plc:someone".into(),
            dpop_key: "did:key:zPRIVATEKEYMATERIAL".into(),
            access_token: "ACCESS-TOKEN-MATERIAL".into(),
            access_expires_at: 1_000_900,
            refresh_token: "REFRESH-TOKEN-MATERIAL".into(),
        }
    }

    #[test]
    fn debug_redacts_secrets() {
        let text = format!("{:?}", record());
        assert!(!text.contains("PRIVATEKEY"), "{text}");
        assert!(!text.contains("ACCESS-TOKEN"), "{text}");
        assert!(!text.contains("REFRESH-TOKEN"), "{text}");
        assert!(text.contains("did:plc:someone"), "{text}");
        assert!(text.contains("https://mail.example.com"), "{text}");
    }

    #[test]
    fn memory_storage_round_trips() {
        let storage = MemoryStorage::new();
        assert!(storage.load("someone.example").unwrap().is_none());
        storage.save("someone.example", &record()).unwrap();
        assert_eq!(storage.load("someone.example").unwrap(), Some(record()));
        storage.delete("someone.example").unwrap();
        assert!(storage.load("someone.example").unwrap().is_none());
        storage.delete("someone.example").unwrap();
    }

    #[test]
    fn record_json_round_trips() {
        let json = serde_json::to_string(&record()).unwrap();
        let back: Record = serde_json::from_str(&json).unwrap();
        assert_eq!(back, record());
    }

    #[test]
    fn file_storage_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let storage = FileStorage::new(dir.path());
        assert!(storage.load("someone.example").unwrap().is_none());
        storage.save("someone.example", &record()).unwrap();
        assert_eq!(storage.load("someone.example").unwrap(), Some(record()));
        assert_eq!(
            storage.account_dir("someone.example"),
            dir.path().join("someone.example")
        );
        storage.delete("someone.example").unwrap();
        assert!(storage.load("someone.example").unwrap().is_none());
        storage.delete("someone.example").unwrap();
    }

    #[test]
    fn file_storage_is_private_and_encodes_odd_account_keys() {
        let dir = tempfile::tempdir().unwrap();
        let storage = FileStorage::new(dir.path());
        let account = "did:plc:some/one";
        storage.save(account, &record()).unwrap();
        let path = storage.path(account);
        assert!(path.starts_with(dir.path()));
        assert!(!path.to_string_lossy().contains("some/one"));
        assert_eq!(storage.load(account).unwrap(), Some(record()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(storage.account_dir(account))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }
    }

    #[test]
    fn file_storage_debug_names_no_secret() {
        let storage = FileStorage::new("/tmp/accounts");
        let text = format!("{storage:?}");
        assert!(text.contains("/tmp/accounts"), "{text}");
        assert!(!text.contains("TOKEN"), "{text}");
    }
}
