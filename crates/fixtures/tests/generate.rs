use std::time::Instant;

use fixtures::*;

fn small(seed: u64) -> GenerateOptions {
    GenerateOptions {
        seed,
        message_count: 2_000,
        ..Default::default()
    }
}

#[test]
fn same_seed_gives_the_same_store() {
    let a = generate(&small(7));
    let b = generate(&small(7));
    assert_eq!(a, b);
    for message in a.messages().iter().step_by(97) {
        assert_eq!(a.body(message.id), b.body(message.id));
    }
}

#[test]
fn different_seeds_differ() {
    assert_ne!(generate(&small(1)), generate(&small(2)));
}

#[test]
fn bodies_are_stable_across_calls_and_start_like_the_snippet() {
    let store = generate(&small(3));
    for message in store.messages() {
        let body = store.body(message.id);
        assert_eq!(body, store.body(message.id));
        let prefix = message.snippet.trim_end_matches('…');
        assert!(
            body.starts_with(prefix),
            "body of {:?} doesn't start with its snippet",
            message.id
        );
    }
}

#[test]
fn default_store_is_large_and_recent() {
    let options = GenerateOptions::default();
    let started = Instant::now();
    let store = generate(&options);
    eprintln!(
        "generated {} messages in {:?}",
        store.messages().len(),
        started.elapsed()
    );

    let count = store.messages().len();
    assert!((50_000..50_100).contains(&count), "{count} messages");
    let oldest = options.now.as_second() - i64::from(options.span_days) * 86_400;
    for message in store.messages() {
        let at = message.received_at.as_second();
        assert!(
            (oldest..=options.now.as_second()).contains(&at),
            "{at} out of range"
        );
    }
    let longest = store.threads().iter().map(|t| t.messages.len()).max();
    assert!(longest.unwrap_or(0) >= 10, "threads too short: {longest:?}");
}

#[test]
fn indexes_and_counts_are_consistent() {
    let store = generate(&small(11));

    let mut seen_in_folders = 0;
    for mailbox in store.mailboxes() {
        assert!(
            store.depth(mailbox.id) <= 2,
            "{} nests too deep",
            mailbox.name
        );
        let ids = store.messages_in(mailbox.id);
        assert_eq!(mailbox.total as usize, ids.len());
        let unread = ids
            .iter()
            .filter(|id| !store.message(**id).flags.seen)
            .count();
        assert_eq!(mailbox.unread as usize, unread, "{}", mailbox.name);
        for pair in ids.windows(2) {
            let (a, b) = (store.message(pair[0]), store.message(pair[1]));
            assert!(
                a.received_at >= b.received_at,
                "{} not newest first",
                mailbox.name
            );
        }
        for id in ids {
            assert_eq!(store.message(*id).mailbox, mailbox.id);
        }
        seen_in_folders += ids.len();
    }
    assert_eq!(seen_in_folders, store.messages().len());

    for thread in store.threads() {
        assert!(!thread.messages.is_empty());
        for id in &thread.messages {
            assert_eq!(store.message(*id).thread, thread.id);
        }
    }

    for role in [
        MailboxRole::Inbox,
        MailboxRole::Drafts,
        MailboxRole::Sent,
        MailboxRole::Archive,
        MailboxRole::Spam,
    ] {
        assert!(store.mailbox_by_role(role).total > 0, "{role:?} is empty");
    }
    assert!(store.depth(store.mailboxes().last().unwrap().id) == 2);
    assert!(store.contacts().iter().any(|c| c.atproto.is_some()));
}
