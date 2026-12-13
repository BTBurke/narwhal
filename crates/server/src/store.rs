//! The server's state: one SQLite database and one secret, both in the data
//! directory.
//!
//! The secret is 32 random bytes made on first start. Keys are derived from
//! it (the OAuth client's signing key, the key that encrypts refresh tokens),
//! so losing it ends every session and changing it changes the client's
//! public key. Back it up with the database.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, bail};
use rusqlite::{Connection, OptionalExtension as _};

use crate::upstream::{SessionInfo, now, sha256_hex};

/// Schema changes, applied in order. Each runs once; `user_version` records
/// how many have.
const MIGRATIONS: &[&str] = &[
    // 1: nothing yet; later issues add sessions, grants and devices.
    "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;",
    // 2: sign-ins in progress with a PDS, and the sessions they produce.
    // Secrets (PKCE verifier, DPoP key, tokens) are sealed (keys::Sealer).
    "CREATE TABLE oauth_requests (
         state TEXT PRIMARY KEY,
         binding_hash TEXT NOT NULL,
         did TEXT NOT NULL,
         pds TEXT NOT NULL,
         issuer TEXT NOT NULL,
         secrets BLOB NOT NULL,
         expires_at INTEGER NOT NULL
     ) STRICT;
     CREATE TABLE upstream_sessions (
         id TEXT PRIMARY KEY,
         did TEXT NOT NULL,
         pds TEXT NOT NULL,
         issuer TEXT NOT NULL,
         scope TEXT NOT NULL,
         secrets BLOB NOT NULL,
         access_expires_at INTEGER NOT NULL,
         created_at INTEGER NOT NULL,
         refreshed_at INTEGER NOT NULL
     ) STRICT;
     CREATE INDEX upstream_sessions_did ON upstream_sessions (did);",
    // 3: the app's sign-ins (authz): pushed requests, one-time codes, and
    // grants with their tokens (stored as hashes). A PDS sign-in started for
    // an app request remembers which one.
    "ALTER TABLE oauth_requests ADD COLUMN app_request TEXT;
     CREATE TABLE app_requests (
         id TEXT PRIMARY KEY,
         redirect_uri TEXT NOT NULL,
         state TEXT,
         code_challenge TEXT NOT NULL,
         scope TEXT NOT NULL,
         login_hint TEXT,
         dpop_jkt TEXT NOT NULL,
         expires_at INTEGER NOT NULL
     ) STRICT;
     CREATE TABLE app_codes (
         code_hash TEXT PRIMARY KEY,
         redirect_uri TEXT NOT NULL,
         code_challenge TEXT NOT NULL,
         scope TEXT NOT NULL,
         dpop_jkt TEXT NOT NULL,
         session_id TEXT NOT NULL,
         did TEXT NOT NULL,
         expires_at INTEGER NOT NULL
     ) STRICT;
     CREATE TABLE grants (
         id TEXT PRIMARY KEY,
         did TEXT NOT NULL,
         session_id TEXT NOT NULL REFERENCES upstream_sessions (id) ON DELETE CASCADE,
         dpop_jkt TEXT NOT NULL,
         scope TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         last_used_at INTEGER NOT NULL
     ) STRICT;
     CREATE TABLE grant_tokens (
         hash TEXT PRIMARY KEY,
         grant_id TEXT NOT NULL REFERENCES grants (id) ON DELETE CASCADE,
         kind TEXT NOT NULL CHECK (kind IN ('access', 'refresh')),
         expires_at INTEGER NOT NULL,
         used INTEGER NOT NULL DEFAULT 0
     ) STRICT;
     CREATE INDEX grant_tokens_grant ON grant_tokens (grant_id);",
    // 4: live-update webhook registrations. A token names one user's space;
    // only its hash is stored, and the host presents the token with each
    // `notifySpaceUpdate` call.
    "CREATE TABLE space_notify (
         token_hash TEXT PRIMARY KEY,
         did TEXT NOT NULL,
         space TEXT NOT NULL,
         created_at INTEGER NOT NULL
     ) STRICT;
     CREATE INDEX space_notify_did ON space_notify (did);",
    // 5: bug reports (`POST /reports`). The file holds the report; this row
    // makes a resend idempotent and counts a grant's day.
    "CREATE TABLE reports (
         report_id TEXT PRIMARY KEY,
         did TEXT NOT NULL,
         day TEXT NOT NULL,
         received_at INTEGER NOT NULL,
         bytes INTEGER NOT NULL
     ) STRICT;
     CREATE INDEX reports_did_day ON reports (did, day);",
];

#[derive(Clone)]
pub struct Store {
    db: Arc<Mutex<Connection>>,
    secret: Arc<[u8; 32]>,
}

impl Store {
    pub fn open(dir: &Path) -> anyhow::Result<Store> {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let secret = load_or_make_secret(&dir.join("secret"))?;
        let mut db = Connection::open(dir.join("server.sqlite3")).context("open database")?;
        migrate(&mut db)?;
        Ok(Store {
            db: Arc::new(Mutex::new(db)),
            secret: Arc::new(secret),
        })
    }

    /// An in-memory store with a fixed secret, for tests.
    pub fn in_memory(secret: [u8; 32]) -> anyhow::Result<Store> {
        let mut db = Connection::open_in_memory()?;
        migrate(&mut db)?;
        Ok(Store {
            db: Arc::new(Mutex::new(db)),
            secret: Arc::new(secret),
        })
    }

    pub fn secret(&self) -> &[u8; 32] {
        &self.secret
    }

    /// Run `f` on the database off the async runtime's threads.
    pub async fn with_db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = db
                .lock()
                .map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
            f(&mut db)
        })
        .await?
    }

    /// A fresh token for the space host's `notifySpaceUpdate` calls. The
    /// token is returned once; only its SHA-256 is stored.
    pub fn add_notify_token(&self, did: &str, space: &str) -> anyhow::Result<String> {
        use base64::Engine as _;
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("random: {e}"))?;
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        let token_hash = sha256_hex(&token);
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
        db.execute(
            "INSERT INTO space_notify (token_hash, did, space, created_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![token_hash, did, space, now()],
        )?;
        Ok(token)
    }

    /// The `(did, space)` a live-update token names, if it is one we issued.
    pub fn notify_target(&self, token: &str) -> anyhow::Result<Option<(String, String)>> {
        let token_hash = sha256_hex(token);
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
        Ok(db
            .query_row(
                "SELECT did, space FROM space_notify WHERE token_hash = ?1",
                [token_hash],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// Drop every live-update token for `(did, space)`, when the user's last
    /// upstream session ends.
    pub async fn remove_notify_tokens(&self, did: &str, space: &str) -> anyhow::Result<()> {
        let (did, space) = (did.to_owned(), space.to_owned());
        self.with_db(move |db| {
            db.execute(
                "DELETE FROM space_notify WHERE did = ?1 AND space = ?2",
                rusqlite::params![did, space],
            )?;
            Ok(())
        })
        .await
    }

    /// One upstream session for `did`, preferring the most recently refreshed.
    pub async fn session_for_did(&self, did: &str) -> anyhow::Result<Option<SessionInfo>> {
        let did = did.to_owned();
        self.with_db(move |db| {
            Ok(db
                .query_row(
                    "SELECT id, did, pds, scope FROM upstream_sessions
                     WHERE did = ?1 ORDER BY refreshed_at DESC LIMIT 1",
                    [&did],
                    session_row,
                )
                .optional()?)
        })
        .await
    }

    /// Every upstream session, for restoring webhook registrations after a
    /// restart.
    pub async fn sessions(&self) -> anyhow::Result<Vec<SessionInfo>> {
        self.with_db(|db| {
            let mut statement = db.prepare("SELECT id, did, pds, scope FROM upstream_sessions")?;
            let rows = statement.query_map([], session_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }

    /// Where a report leaves off: already stored (a resend), over the grant's
    /// day, or new. Read before the file is written; [`Store::add_report`]
    /// records the row.
    pub async fn report_status(
        &self,
        report_id: String,
        did: String,
        day: String,
        limit: i64,
    ) -> anyhow::Result<ReportStatus> {
        self.with_db(move |db| {
            let seen: Option<i64> = db
                .query_row(
                    "SELECT 1 FROM reports WHERE report_id = ?1",
                    [&report_id],
                    |row| row.get(0),
                )
                .optional()?;
            if seen.is_some() {
                return Ok(ReportStatus::Duplicate);
            }
            let count: i64 = db.query_row(
                "SELECT COUNT(*) FROM reports WHERE did = ?1 AND day = ?2",
                rusqlite::params![did, day],
                |row| row.get(0),
            )?;
            Ok(if count >= limit {
                ReportStatus::Limit
            } else {
                ReportStatus::New
            })
        })
        .await
    }

    /// Record a stored report, so a resend answers the same and the grant's
    /// day counts it.
    pub async fn add_report(
        &self,
        report_id: String,
        did: String,
        day: String,
        bytes: usize,
    ) -> anyhow::Result<()> {
        self.with_db(move |db| {
            db.execute(
                "INSERT OR IGNORE INTO reports (report_id, did, day, received_at, bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![report_id, did, day, now(), bytes as i64],
            )?;
            Ok(())
        })
        .await
    }
}

/// What a report's arrival is: new, already stored, or over the day's limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportStatus {
    New,
    Duplicate,
    Limit,
}

fn session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionInfo> {
    Ok(SessionInfo {
        id: row.get(0)?,
        did: row.get(1)?,
        pds: row.get(2)?,
        scope: row.get(3)?,
    })
}

fn migrate(db: &mut Connection) -> anyhow::Result<()> {
    db.pragma_update(None, "journal_mode", "wal")?;
    db.pragma_update(None, "foreign_keys", "on")?;
    let applied: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let applied = usize::try_from(applied)?;
    if applied > MIGRATIONS.len() {
        bail!(
            "the database is from a newer server ({applied} migrations, this one knows {})",
            MIGRATIONS.len()
        );
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let tx = db.transaction()?;
        tx.execute_batch(sql)
            .with_context(|| format!("migration {}", index + 1))?;
        tx.pragma_update(None, "user_version", (index + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

fn load_or_make_secret(path: &Path) -> anyhow::Result<[u8; 32]> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let bytes = hex::decode(text.trim()).context("the secret file is not hex")?;
            bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("the secret must be 32 bytes"))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut secret = [0u8; 32];
            getrandom::fill(&mut secret).map_err(|e| anyhow::anyhow!("random: {e}"))?;
            write_private(path, &hex::encode(secret))?;
            tracing::info!(path = %path.display(), "made a new server secret");
            Ok(secret)
        }
        Err(err) => Err(err).with_context(|| format!("read {}", path.display())),
    }
}

/// Write a file only its owner can read.
fn write_private(path: &Path, contents: &str) -> anyhow::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(contents.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_run_once_and_secret_persists() {
        let dir = std::env::temp_dir().join(format!("narwhal-server-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = Store::open(&dir).unwrap();
        let again = Store::open(&dir).unwrap();
        assert_eq!(first.secret(), again.secret());
        let version: i64 = again
            .db
            .lock()
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
