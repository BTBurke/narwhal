//! Real captures from the comail test account. They live in the gitignored
//! `testdata/comail/`; the test does nothing when they are absent.

mod support;

use std::collections::BTreeSet;
use std::path::PathBuf;

use atproto_space::commit::Commit;
use atproto_space::set_hash::SetHash as _;
use atproto_space::sync::RepoOp;
use comail::{Mailbox, Role};
use mailcache::Cache;
use support::mailbox_folder;

const DID: &str = "did:plc:xripx34v4btov2oxh6na5z3s";

fn dir() -> PathBuf {
    std::env::var_os("MAIL_TESTDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata"))
        .join("comail")
}

fn assert_reads(cache: &Cache, mailbox: &Mailbox) {
    let counts = cache.counts().unwrap();
    assert_eq!(counts.folders as usize, mailbox.folders.len());
    assert_eq!(counts.messages as usize, mailbox.messages.len());
    assert_eq!(
        counts.live_messages as usize,
        mailbox.live_messages().count()
    );
    assert_eq!(counts.problems as usize, mailbox.problems.len());
    for folder in mailbox.live_folders() {
        let want: BTreeSet<String> = mailbox_folder(mailbox, &folder.folder_id)
            .into_iter()
            .collect();
        let got: BTreeSet<String> = cache
            .messages_in(&folder.folder_id)
            .unwrap()
            .into_iter()
            .map(|message| message.logical_id)
            .collect();
        assert_eq!(got, want, "folder {}", folder.folder_id);
    }
}

#[test]
fn recorded_archive_then_empty_incremental_then_rebuild() {
    let Ok(star) = std::fs::read(dir().join("repo-5.star")) else {
        return;
    };
    let Ok(ops_text) = std::fs::read_to_string(dir().join("ops-5.json")) else {
        return;
    };
    let snapshot = comail::snapshot::read(DID, &star).unwrap();
    let mailbox = Mailbox::reduce(DID, snapshot.entries.iter().map(|(entry, _)| entry.clone()));

    let pages: Vec<serde_json::Value> = serde_json::from_str(&ops_text).unwrap();
    let cache_dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(cache_dir.path(), DID).unwrap();
    cache.replace_all(&snapshot).unwrap();
    assert_reads(&cache, &mailbox);

    // The archive is at the head of the op log, so a listing from its rev
    // re-delivers only ops at or before it: nothing to apply.
    {
        let mut sync = cache.begin_sync().unwrap();
        for page in &pages {
            let items = page["ops"].as_array().expect("ops array");
            let mut owned = Vec::with_capacity(items.len());
            for item in items {
                let op: RepoOp = serde_json::from_value(item["op"].clone()).unwrap();
                owned.push((op, item.get("value").cloned()));
            }
            let ops: Vec<mailcache::Op> = owned
                .iter()
                .map(|(op, value)| mailcache::Op::new(op, value.as_ref()))
                .collect();
            assert_eq!(sync.apply_page(&ops).unwrap(), 0);
        }
        let head: Commit = serde_json::from_value(
            pages
                .last()
                .expect("a page")
                .get("commit")
                .expect("a commit")
                .clone(),
        )
        .unwrap();
        sync.finish(&head).unwrap();
    }
    assert_reads(&cache, &mailbox);

    cache.rebuild().unwrap();
    assert_reads(&cache, &mailbox);

    let counts = cache.counts().unwrap();
    assert_eq!(counts.records, snapshot.entries.len() as u64);
    let cursor = cache.cursor().unwrap().expect("a cursor");
    assert_eq!(cursor.rev, snapshot.commit.rev);
    assert_eq!(cursor.set_hash.digest(), snapshot.set_hash.digest());
}

#[test]
fn recorded_search_index_counts_and_body_arrival() {
    let Ok(star) = std::fs::read(dir().join("repo-5.star")) else {
        return;
    };
    let snapshot = comail::snapshot::read(DID, &star).unwrap();
    let mailbox = Mailbox::reduce(DID, snapshot.entries.iter().map(|(entry, _)| entry.clone()));

    let live: Vec<_> = mailbox.live_messages().collect();
    let unread = live
        .iter()
        .filter(|(state, _)| !state.has_keyword("$seen"))
        .count();

    let cache_dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(cache_dir.path(), DID).unwrap();
    cache.replace_all(&snapshot).unwrap();

    let all = cache.search(&Default::default(), 100).unwrap();
    assert_eq!(all.total, live.len());
    assert!(all.ids.len() <= 100);
    assert_eq!(all.header_only_matches, live.len());

    let mut stored = BTreeSet::new();
    for (_, message) in &live {
        let cid = &message.raw.link.cid;
        let path = dir().join("blobs").join(format!("{cid}.eml"));
        if let Ok(raw) = std::fs::read(path) {
            cache.store_body(cid, &raw).unwrap();
            stored.insert(cid.clone());
        }
    }
    let expected_unread_header_only = live
        .iter()
        .filter(|(state, message)| {
            !state.has_keyword("$seen") && !stored.contains(&message.raw.link.cid)
        })
        .count();

    let unread_result = cache
        .search(&mailcache::Query::parse("is:unread").query, live.len() + 1)
        .unwrap();
    assert_eq!(unread_result.total, unread);
    assert_eq!(unread_result.ids.len(), unread);
    assert_eq!(
        unread_result.header_only_matches,
        expected_unread_header_only
    );
    assert_eq!(
        cache
            .search(&mailcache::Query::parse("zzzznotinthemailzzzz").query, 10)
            .unwrap()
            .total,
        0
    );

    // Counts and ordering only: never print or assert on what the messages say.
    let suggestions = cache.suggest_addresses("", 5).unwrap();
    assert!(suggestions.len() <= 5);
    for pair in suggestions.windows(2) {
        assert!(pair[0].count >= pair[1].count);
    }
}

#[test]
fn recorded_owner_address_is_sender_and_matches_sent_copies() {
    let Ok(star) = std::fs::read(dir().join("repo-5.star")) else {
        return;
    };
    let snapshot = comail::snapshot::read(DID, &star).unwrap();
    let mailbox = Mailbox::reduce(DID, snapshot.entries.iter().map(|(entry, _)| entry.clone()));

    let cache_dir = tempfile::tempdir().unwrap();
    let mut cache = Cache::open(cache_dir.path(), DID).unwrap();
    cache.replace_all(&snapshot).unwrap();

    let owner = cache.owner_address(None).unwrap();
    assert_eq!(owner.source, mailcache::AddressSource::Sender);
    let Some(address) = owner.address.as_deref() else {
        panic!("the sender source had no address");
    };

    let sent = mailbox.folder(Role::Sent).expect("sent folder");
    let mut checked = 0;
    for (_, message) in mailbox.messages_in(&sent.folder_id) {
        let path = dir()
            .join("blobs")
            .join(format!("{}.eml", message.raw.link.cid));
        let Ok(raw) = std::fs::read(path) else {
            continue;
        };
        let parsed = mailbody::Message::parse(&raw);
        let (_, from) = parsed.from();
        assert!(
            from.eq_ignore_ascii_case(address),
            "a sent copy's From does not match the resolved sender"
        );
        checked += 1;
    }
    if dir().exists() {
        assert!(checked > 0, "no sent blobs found to check");
    }
}
