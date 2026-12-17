//! Opening a store another build wrote (`docs/local-store.md`, "Updating the
//! store").

mod support;

use std::path::Path;
use std::time::Duration;

use mailcache::{Cache, Error, OutgoingState};
use rusqlite::Connection;
use support::{DID, fixture, raw, snapshot, view};

fn state(dir: &Path) -> Connection {
    Connection::open(dir.join("state.sqlite")).unwrap()
}

fn version(conn: &Connection) -> i64 {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn meta(dir: &Path, key: &str) -> Option<String> {
    state(dir)
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .ok()
}

/// A store with mail and an unsent message, as schema 4 had it.
fn schema_4(dir: &Path) -> String {
    let mut cache = Cache::open(dir, DID).unwrap();
    cache
        .replace_all(&snapshot(&fixture().entries, "3rev000000000"))
        .unwrap();
    let id = cache
        .queue_outgoing(
            &raw(1),
            "me@example.com",
            &["a@example.com".to_owned()],
            Duration::from_secs(3),
        )
        .unwrap();
    drop(cache);
    state(dir)
        .execute_batch("DROP TABLE meta; PRAGMA user_version = 4;")
        .unwrap();
    Connection::open(dir.join("blobs.sqlite"))
        .unwrap()
        .execute_batch("PRAGMA user_version = 4;")
        .unwrap();
    id
}

#[test]
fn an_older_store_is_copied_then_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let id = schema_4(dir.path());

    let cache = Cache::open(dir.path(), DID).unwrap();
    let queued = cache.outgoing(OutgoingState::Queued).unwrap();
    assert_eq!(queued[0].operation_id, id);
    drop(cache);

    assert_eq!(version(&state(dir.path())), 5);
    assert_eq!(meta(dir.path(), "migrated_from").as_deref(), Some("4"));
    assert!(meta(dir.path(), "migrated_at").is_some());
    let copy = Connection::open(dir.path().join("state.sqlite.backup")).unwrap();
    assert_eq!(version(&copy), 4);
    let kept: String = copy
        .query_row("SELECT operation_id FROM outbox", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept, id);
}

#[test]
fn a_new_store_has_nothing_to_copy() {
    let dir = tempfile::tempdir().unwrap();
    drop(Cache::open(dir.path(), DID).unwrap());
    assert!(!dir.path().join("state.sqlite.backup").exists());
    assert_eq!(meta(dir.path(), "migrated_from"), None);
}

#[test]
fn the_copy_goes_after_a_week() {
    let dir = tempfile::tempdir().unwrap();
    schema_4(dir.path());
    let copy = dir.path().join("state.sqlite.backup");
    drop(Cache::open(dir.path(), DID).unwrap());
    drop(Cache::open(dir.path(), DID).unwrap());
    assert!(copy.exists());
    state(dir.path())
        .execute(
            "UPDATE meta SET value = '2026-01-01T00:00:00Z' WHERE key = 'migrated_at'",
            [],
        )
        .unwrap();
    drop(Cache::open(dir.path(), DID).unwrap());
    assert!(!copy.exists());
}

#[test]
fn a_failed_copy_leaves_the_store_alone() {
    let dir = tempfile::tempdir().unwrap();
    schema_4(dir.path());
    // A folder in the way: the finished copy can't take its name.
    std::fs::create_dir(dir.path().join("state.sqlite.backup")).unwrap();
    assert!(Cache::open(dir.path(), DID).is_err());
    assert_eq!(version(&state(dir.path())), 4);
    // Nor does it leave a stray copy of the mail behind.
    let part = dir.path().join("state.sqlite.backup.part");
    assert!(!part.exists());

    // One a crash left is replaced.
    std::fs::remove_dir(dir.path().join("state.sqlite.backup")).unwrap();
    std::fs::write(&part, "cut short").unwrap();
    drop(Cache::open(dir.path(), DID).unwrap());
    assert!(!part.exists());
    assert_eq!(version(&state(dir.path())), 5);
}

#[test]
fn a_newer_store_is_refused_untouched() {
    let dir = tempfile::tempdir().unwrap();
    schema_4(dir.path());
    state(dir.path())
        .execute_batch("PRAGMA user_version = 99;")
        .unwrap();
    assert!(matches!(
        Cache::open(dir.path(), DID),
        Err(Error::Newer { found: 99, .. })
    ));
    let blobs = Connection::open(dir.path().join("blobs.sqlite")).unwrap();
    assert_eq!(version(&blobs), 4);
    assert!(!dir.path().join("state.sqlite.backup").exists());
}

#[test]
fn rows_from_other_derivation_logic_are_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    cache
        .replace_all(&snapshot(&fixture().entries, "3rev000000000"))
        .unwrap();
    let want = view(&cache);
    drop(cache);
    let current = meta(dir.path(), "derived_version").unwrap();

    // The same logic: what is there stays, right or wrong.
    state(dir.path())
        .execute("UPDATE folders SET name = 'Wrong'", [])
        .unwrap();
    let cache = Cache::open(dir.path(), DID).unwrap();
    assert!(cache.folders().unwrap().iter().all(|f| f.name == "Wrong"));
    drop(cache);

    state(dir.path())
        .execute(
            "UPDATE meta SET value = '0' WHERE key = 'derived_version'",
            [],
        )
        .unwrap();
    let cache = Cache::open(dir.path(), DID).unwrap();
    assert_eq!(view(&cache), want);
    assert_eq!(meta(dir.path(), "derived_version"), Some(current));
}

#[test]
fn the_app_version_says_when_it_changed() {
    let dir = tempfile::tempdir().unwrap();
    let cache = Cache::open(dir.path(), DID).unwrap();
    assert_eq!(cache.note_app_version("0.1.0-alpha.1").unwrap(), None);
    assert_eq!(cache.note_app_version("0.1.0-alpha.1").unwrap(), None);
    assert_eq!(
        cache.note_app_version("0.1.0-alpha.2").unwrap().as_deref(),
        Some("0.1.0-alpha.1")
    );
}
