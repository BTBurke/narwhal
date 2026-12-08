use fixtures::*;

fn store() -> MailStore {
    generate(&GenerateOptions {
        seed: 11,
        message_count: 2_000,
        ..Default::default()
    })
}

/// Counts and indexes agree with the messages themselves.
fn assert_consistent(store: &MailStore) {
    for mailbox in store.mailboxes() {
        let ids = store.messages_in(mailbox.id);
        assert_eq!(mailbox.total as usize, ids.len(), "{}", mailbox.name);
        let unread = ids
            .iter()
            .filter(|id| !store.message(**id).flags.seen)
            .count();
        assert_eq!(mailbox.unread as usize, unread, "{}", mailbox.name);
        for pair in ids.windows(2) {
            let (a, b) = (store.message(pair[0]), store.message(pair[1]));
            assert!((b.received_at, a.id) <= (a.received_at, b.id));
        }
        assert!(
            ids.iter()
                .all(|id| store.message(*id).mailbox == mailbox.id)
        );
    }
}

#[test]
fn seen_and_flagged_keep_counts() {
    let mut store = store();
    let inbox = store.mailbox_by_role(MailboxRole::Inbox).id;
    let id = *store
        .messages_in(inbox)
        .iter()
        .find(|id| !store.message(**id).flags.seen)
        .expect("an unread message");
    let unread = store.mailbox(inbox).unread;
    assert!(store.set_seen(id, true));
    assert!(!store.set_seen(id, true));
    assert_eq!(store.mailbox(inbox).unread, unread - 1);
    assert!(store.set_seen(id, false));
    assert_eq!(store.mailbox(inbox).unread, unread);

    let flagged = store.message(id).flags.flagged;
    assert!(store.set_flagged(id, !flagged));
    assert!(!store.set_flagged(id, !flagged));
    assert_consistent(&store);
}

#[test]
fn move_and_destroy_keep_indexes_in_order() {
    let mut store = store();
    let inbox = store.mailbox_by_role(MailboxRole::Inbox).id;
    let archive = store.mailbox_by_role(MailboxRole::Archive).id;
    let moving: Vec<_> = store
        .messages_in(inbox)
        .iter()
        .step_by(5)
        .copied()
        .collect();
    for &id in &moving {
        assert!(store.move_to(id, archive));
        assert!(!store.move_to(id, archive));
    }
    assert_consistent(&store);
    assert!(
        moving
            .iter()
            .all(|id| store.messages_in(archive).contains(id))
    );

    for &id in &moving[..3] {
        assert!(store.exists(id));
        assert!(store.destroy(id));
        assert!(!store.exists(id));
        assert!(!store.destroy(id));
        assert!(!store.move_to(id, inbox));
    }
    assert_consistent(&store);
}
