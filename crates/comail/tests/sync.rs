//! Incremental sync: folding `listRepoOps` into a snapshot's LtHash. The
//! recorded repo check at the end does nothing when the real-mail dumps are
//! absent (they live in the gitignored `testdata/comail/`).

use std::path::PathBuf;

use atproto_space::commit::Commit;
use atproto_space::set_hash::{LtHash, SetHash, record_element_bytes};
use atproto_space::sync::RepoOp;
use comail::sync::Cursor;

const DID: &str = "did:plc:xripx34v4btov2oxh6na5z3s";
const COLLECTION: &str = "email.atmos.message";

const REV1: &str = "3jui7kd2z2y2a";
const REV2: &str = "3jui7kd2z2y2b";
const REV3: &str = "3jui7kd2z2y2c";

fn op(rkey: &str, rev: &str, cid: Option<&str>, prev: Option<&str>) -> RepoOp {
    RepoOp {
        rev: rev.to_string(),
        collection: COLLECTION.to_string(),
        rkey: rkey.to_string(),
        cid: cid.map(str::to_string),
        prev: prev.map(str::to_string),
    }
}

fn elem(rkey: &str, cid: &str) -> Vec<u8> {
    record_element_bytes(COLLECTION, rkey, cid)
}

fn empty_cursor() -> Cursor {
    Cursor {
        rev: String::new(),
        set_hash: LtHash::empty(),
    }
}

/// The changes: one record created in REV1 and updated in REV2 then deleted in
/// REV3; another created in REV1 and left alone.
fn changes() -> Vec<RepoOp> {
    vec![
        op("a", REV1, Some("bafy1"), None),
        op("b", REV1, Some("bafyB1"), None),
        op("a", REV2, Some("bafy2"), Some("bafy1")),
        op("a", REV3, None, Some("bafy2")),
    ]
}

/// Folding the ops lands where folding the record changes directly does.
#[test]
fn a_page_folds_to_the_same_digest_as_the_records() {
    let mut direct = LtHash::empty();
    direct.add(&elem("a", "bafy1"));
    direct.add(&elem("b", "bafyB1"));
    direct.remove(&elem("a", "bafy1"));
    direct.add(&elem("a", "bafy2"));
    direct.remove(&elem("a", "bafy2"));

    let mut cursor = empty_cursor();
    let applied = cursor.apply_page("", &changes()).unwrap();
    assert_eq!(applied, 4);
    assert_eq!(cursor.rev, REV3);
    assert_eq!(cursor.set_hash.digest(), direct.digest());
}

/// A listing can split one rev's batch across pages. Every page is filtered
/// against the same `since` (the rev the listing started from), so the rest of
/// REV2's batch on page two is still folded even though the cursor's rev has
/// already advanced to REV2.
#[test]
fn a_batch_split_across_pages_still_folds() {
    let mut direct = LtHash::empty();
    direct.add(&elem("a", "bafy1"));
    direct.add(&elem("b", "bafyB1"));
    direct.remove(&elem("a", "bafy1"));
    direct.add(&elem("a", "bafy2"));

    let mut cursor = empty_cursor();
    assert_eq!(
        cursor
            .apply_page("", &[op("a", REV1, Some("bafy1"), None)])
            .unwrap(),
        1
    );

    let page1 = [op("b", REV2, Some("bafyB1"), None)];
    let page2 = [op("a", REV2, Some("bafy2"), Some("bafy1"))];

    // Both pages are part of one listing that started from REV1.
    assert_eq!(cursor.apply_page(REV1, &page1).unwrap(), 1);
    assert_eq!(cursor.rev, REV2);
    assert_eq!(cursor.apply_page(REV1, &page2).unwrap(), 1);
    assert_eq!(cursor.rev, REV2);
    assert_eq!(cursor.set_hash.digest(), direct.digest());
}

/// The first page after an export re-delivers the export's own batch. Ops that
/// are not after the listing's `since` are skipped, so the digest does not move.
#[test]
fn ops_at_the_cursor_rev_are_skipped() {
    let mut cursor = empty_cursor();
    cursor.apply_page("", &changes()).unwrap();
    let before = cursor.set_hash.digest();

    let mut redelivered = changes();
    redelivered.push(op("a", REV3, Some("bafy2"), None));
    let applied = cursor.apply_page(REV3, &redelivered).unwrap();
    assert_eq!(applied, 0);
    assert_eq!(cursor.rev, REV3);
    assert_eq!(cursor.set_hash.digest(), before);
}

/// One unfoldable op (neither cid nor prev) fails the whole page: an op before
/// it is not folded and the cursor keeps its old rev and state.
#[test]
fn an_unfoldable_op_leaves_the_cursor_unchanged() {
    let mut cursor = empty_cursor();
    cursor
        .apply_page("", &[op("a", REV1, Some("bafy1"), None)])
        .unwrap();
    let before = cursor.set_hash.digest();

    let page = [
        op("a", REV2, Some("bafy2"), Some("bafy1")),
        op("a", REV3, None, None),
    ];
    assert!(cursor.apply_page(REV1, &page).is_err());
    assert_eq!(cursor.rev, REV1);
    assert_eq!(cursor.set_hash.digest(), before);
}

/// A commit whose `data` is not the fold's digest fails verification; one that
/// matches at the cursor's rev passes, and so does one a rev ahead with the
/// same digest (the ops between were no-ops for the fold).
#[test]
fn verify_refuses_a_commit_whose_data_differs() {
    let mut cursor = empty_cursor();
    cursor.apply_page("", &changes()).unwrap();

    let head = |rev: &str, data: Vec<u8>| Commit {
        ver: 1,
        repo: DID.to_string(),
        space: comail::mailbox_space(DID),
        rev: rev.to_string(),
        data,
    };

    assert!(
        cursor
            .verify(&head(REV3, vec![0u8; 32]))
            .is_err(),
        "a different digest is refused"
    );
    cursor
        .verify(&head(REV3, cursor.set_hash.digest()))
        .expect("the fold matches the head");
    cursor
        .verify(&head("3jui7kd2z2y2d", cursor.set_hash.digest()))
        .expect("a head a rev ahead with the same fold is accepted");
}

#[test]
fn a_cursor_round_trips_and_refuses_truncated_bytes() {
    let mut cursor = empty_cursor();
    cursor.apply_page("", &changes()).unwrap();

    let bytes = cursor.to_bytes();
    assert_eq!(bytes.len(), 4 + REV3.len() + 2048);

    let back = Cursor::from_bytes(&bytes).unwrap();
    assert_eq!(back.rev, cursor.rev);
    assert_eq!(back.set_hash.digest(), cursor.set_hash.digest());

    for short in [
        &bytes[..0],
        &bytes[..2],
        &bytes[..4],
        &bytes[..bytes.len() - 1],
    ] {
        assert!(
            Cursor::from_bytes(short).is_err(),
            "{} bytes must be refused",
            short.len()
        );
    }
}

fn dir() -> PathBuf {
    std::env::var_os("MAIL_TESTDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata"))
        .join("comail")
}

/// A snapshot's cursor verifies against the commit it was taken from. Skipped
/// when the real-mail dumps are absent.
#[test]
fn a_snapshot_cursor_verifies_against_its_commit() {
    let Ok(star) = std::fs::read(dir().join("repo-4.star")) else {
        return;
    };
    let commit: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir().join("repo-4.commit.json")).unwrap())
            .unwrap();
    let head: Commit = serde_json::from_value(commit["commit"].clone()).unwrap();

    let snapshot = comail::snapshot::read(DID, &star).unwrap();
    let cursor = Cursor::from_snapshot(&snapshot);
    cursor.verify(&head).unwrap();
}
