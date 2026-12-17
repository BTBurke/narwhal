//! Outgoing messages in the store (`docs/local-store.md`, "Sending").

mod support;

use std::time::Duration;

use mailcache::{Cache, OutgoingState};
use support::{DID, raw};

fn to(address: &str) -> Vec<String> {
    vec![address.to_owned()]
}

#[test]
fn a_queued_message_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    let recipients = ["b@example.com", "a@example.com", "b@example.com"].map(str::to_owned);
    let id = cache
        .queue_outgoing(
            &raw(1),
            "me@example.com",
            &recipients,
            Duration::from_secs(3),
        )
        .unwrap();
    drop(cache);

    let cache = Cache::open(dir.path(), DID).unwrap();
    let queued = cache.outgoing(OutgoingState::Queued).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].operation_id, id);
    assert_eq!(queued[0].recipients, ["a@example.com", "b@example.com"]);
    assert!(queued[0].created_at < queued[0].not_before);
    assert_eq!(cache.read_body(&queued[0].blob_cid).unwrap(), Some(raw(1)));
}

#[test]
fn what_comail_would_refuse_is_not_queued() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    let mut queue = |raw: &[u8], sender: &str, recipients: &[String]| {
        cache.queue_outgoing(raw, sender, recipients, Duration::ZERO)
    };
    assert!(queue(&raw(1), "me@example.com", &[]).is_err());
    assert!(queue(&raw(1), "me", &to("a@example.com")).is_err());
    assert!(queue(&raw(1), "me@example.com", &to("nobody")).is_err());
    let big = vec![b'x'; 10 * 1024 * 1024 + 1];
    assert!(queue(&big, "me@example.com", &to("a@example.com")).is_err());
    assert_eq!(cache.counts().unwrap().pending, 0);
}

#[test]
fn a_failed_message_goes_when_the_user_has_seen_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(dir.path(), DID).unwrap();
    let id = cache
        .queue_outgoing(
            &raw(1),
            "me@example.com",
            &to("a@example.com"),
            Duration::ZERO,
        )
        .unwrap();
    cache.outgoing_attempt(&id).unwrap();
    cache
        .outgoing_failed(&id, "HTTP 400 InvalidRequest")
        .unwrap();
    let failed = cache.outgoing(OutgoingState::Failed).unwrap().remove(0);
    assert_eq!(failed.attempts, 1);
    assert_eq!(
        failed.last_error.as_deref(),
        Some("HTTP 400 InvalidRequest")
    );
    cache.forget_outgoing(&id).unwrap();
    assert!(cache.outgoing_message(&id).unwrap().is_none());
    assert_eq!(cache.read_body(&failed.blob_cid).unwrap(), None);
}
