//! Where an account's session is kept: the DPoP private key, the access token
//! and its expiry, the refresh token, and the DID and server URL.
//!
//! One [`Record`] per account. [`KeyringStorage`] puts the record, as JSON, in
//! one OS keyring entry per account; [`MemoryStorage`] is for tests. Never
//! construct [`KeyringStorage`] in a test: it would read the real keyring.

use std::collections::HashMap;
use std::fmt;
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
}
