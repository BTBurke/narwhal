//! The shape of the mail the UI works with. Kept free of JMAP and ATproto
//! wire details so it can grow into the real domain model.

use jiff::Timestamp;

macro_rules! id_type {
    ($(#[$doc:meta] $name:ident),* $(,)?) => {$(
        #[$doc]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            pub(crate) fn index(self) -> usize {
                self.0 as usize
            }
        }
    )*};
}

id_type!(
    /// A folder.
    MailboxId,
    /// A conversation.
    ThreadId,
    /// One message.
    MessageId,
    /// A sender or recipient.
    ContactId,
);

/// Folders with a special meaning to the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MailboxRole {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Spam,
    Trash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mailbox {
    pub id: MailboxId,
    pub parent: Option<MailboxId>,
    pub name: String,
    pub role: Option<MailboxRole>,
    /// Messages in this folder only (not its children).
    pub total: u32,
    pub unread: u32,
}

/// An ATproto account linked to an email address. Synthetic: handles use
/// reserved `.example` domains and are never resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtprotoIdentity {
    pub handle: String,
    pub did: String,
    /// Stands in for an avatar image: the UI draws a generated avatar.
    pub avatar_hue: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContactKind {
    /// The account owner.
    Me,
    Person,
    Newsletter,
    Automated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contact {
    pub id: ContactId,
    pub name: String,
    pub email: String,
    pub kind: ContactKind,
    pub atproto: Option<AtprotoIdentity>,
}

impl Contact {
    /// The first word of the display name, for greetings and compact rows.
    pub fn first_name(&self) -> &str {
        self.name.split_whitespace().next().unwrap_or(&self.email)
    }
}

/// What a message is about; drives how its body is generated, and may later
/// drive grouping in the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Personal,
    Newsletter,
    CodeReview,
    Calendar,
    Receipt,
    Shipping,
    Security,
    Spam,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BodyFormat {
    Plain,
    Markdown,
    /// A real message: [`MailStore::raw`] has its bytes.
    Rfc822,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub mime_type: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: MessageId,
    pub thread: ThreadId,
    pub mailbox: MailboxId,
    pub from: ContactId,
    pub to: Vec<ContactId>,
    pub cc: Vec<ContactId>,
    pub subject: String,
    /// The start of the body's first paragraph, as plain text.
    pub snippet: String,
    pub received_at: Timestamp,
    pub flags: Flags,
    pub attachments: Vec<Attachment>,
    pub category: Category,
    pub format: BodyFormat,
    pub in_reply_to: Option<MessageId>,
    /// Seeds the lazily generated body; see [`MailStore::body`].
    pub(crate) body_seed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: ThreadId,
    pub subject: String,
    /// Oldest first.
    pub messages: Vec<MessageId>,
}

/// An in-memory mailbox: everything the UI reads, with per-folder indexes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailStore {
    now: Timestamp,
    me: ContactId,
    pub(crate) mailboxes: Vec<Mailbox>,
    pub(crate) contacts: Vec<Contact>,
    pub(crate) threads: Vec<Thread>,
    pub(crate) messages: Vec<Message>,
    /// Per mailbox (by index), newest first.
    pub(crate) by_mailbox: Vec<Vec<MessageId>>,
    /// Bytes of imported messages.
    pub(crate) raw: std::collections::BTreeMap<MessageId, crate::import::RawMessage>,
}

impl MailStore {
    pub(crate) fn new(
        now: Timestamp,
        me: ContactId,
        mut mailboxes: Vec<Mailbox>,
        contacts: Vec<Contact>,
        threads: Vec<Thread>,
        messages: Vec<Message>,
    ) -> Self {
        let mut by_mailbox = vec![Vec::new(); mailboxes.len()];
        for message in &messages {
            by_mailbox[message.mailbox.index()].push(message.id);
        }
        for (mailbox, ids) in mailboxes.iter_mut().zip(&mut by_mailbox) {
            ids.sort_by_key(|id| {
                let m = &messages[id.index()];
                (std::cmp::Reverse(m.received_at), m.id)
            });
            mailbox.total = ids.len() as u32;
            mailbox.unread = ids
                .iter()
                .filter(|id| !messages[id.index()].flags.seen)
                .count() as u32;
        }
        Self {
            now,
            me,
            mailboxes,
            contacts,
            threads,
            messages,
            by_mailbox,
            raw: Default::default(),
        }
    }

    /// The moment the data was generated relative to; use it as "now" for
    /// relative dates so screenshots stay stable.
    pub fn now(&self) -> Timestamp {
        self.now
    }

    pub fn me(&self) -> &Contact {
        self.contact(self.me)
    }

    /// Set the account owner's address. `None` clears it, so the UI shows no
    /// address instead of a placeholder.
    pub fn set_me_address(&mut self, address: Option<&str>) {
        let email = address.map(str::trim).unwrap_or("");
        self.contacts[self.me.index()].email = email.to_owned();
    }

    /// All folders, parents before their children, in display order.
    pub fn mailboxes(&self) -> &[Mailbox] {
        &self.mailboxes
    }

    pub fn mailbox(&self, id: MailboxId) -> &Mailbox {
        &self.mailboxes[id.index()]
    }

    pub fn mailbox_by_role(&self, role: MailboxRole) -> &Mailbox {
        self.mailboxes
            .iter()
            .find(|m| m.role == Some(role))
            .expect("every role has a mailbox")
    }

    /// Direct children of `parent` (top-level folders for `None`).
    pub fn children(&self, parent: Option<MailboxId>) -> impl Iterator<Item = &Mailbox> {
        self.mailboxes.iter().filter(move |m| m.parent == parent)
    }

    /// 0 for a top-level folder.
    pub fn depth(&self, id: MailboxId) -> usize {
        let mut depth = 0;
        let mut current = self.mailbox(id).parent;
        while let Some(parent) = current {
            depth += 1;
            current = self.mailbox(parent).parent;
        }
        depth
    }

    pub fn contacts(&self) -> &[Contact] {
        &self.contacts
    }

    pub fn contact(&self, id: ContactId) -> &Contact {
        &self.contacts[id.index()]
    }

    pub fn threads(&self) -> &[Thread] {
        &self.threads
    }

    pub fn thread(&self, id: ThreadId) -> &Thread {
        &self.threads[id.index()]
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn message(&self, id: MessageId) -> &Message {
        &self.messages[id.index()]
    }

    /// Messages in one folder, newest first.
    pub fn messages_in(&self, mailbox: MailboxId) -> &[MessageId] {
        &self.by_mailbox[mailbox.index()]
    }

    /// The full body, generated on demand (the same text every call).
    pub fn body(&self, id: MessageId) -> String {
        crate::body::render(self, self.message(id))
    }

    /// False once [`Self::destroy`] has removed it.
    pub fn exists(&self, id: MessageId) -> bool {
        self.messages_in(self.message(id).mailbox)
            .binary_search_by(|probe| self.order(*probe).cmp(&self.order(id)))
            .is_ok()
    }

    /// Sort key for a folder: newest first, then by id.
    fn order(&self, id: MessageId) -> (std::cmp::Reverse<Timestamp>, MessageId) {
        (std::cmp::Reverse(self.message(id).received_at), id)
    }

    /// Mark read or unread. Returns whether anything changed.
    pub fn set_seen(&mut self, id: MessageId, seen: bool) -> bool {
        let message = &mut self.messages[id.index()];
        if message.flags.seen == seen {
            return false;
        }
        message.flags.seen = seen;
        let mailbox = &mut self.mailboxes[message.mailbox.index()];
        if seen {
            mailbox.unread -= 1;
        } else {
            mailbox.unread += 1;
        }
        true
    }

    /// Star or unstar. Returns whether anything changed.
    pub fn set_flagged(&mut self, id: MessageId, flagged: bool) -> bool {
        let flags = &mut self.messages[id.index()].flags;
        std::mem::replace(&mut flags.flagged, flagged) != flagged
    }

    /// Move to another folder. Returns whether it moved.
    pub fn move_to(&mut self, id: MessageId, to: MailboxId) -> bool {
        let from = self.message(id).mailbox;
        if from == to || !self.exists(id) {
            return false;
        }
        self.unlink(id);
        self.messages[id.index()].mailbox = to;
        self.link(id);
        true
    }

    /// Delete for good: it leaves every folder and [`Self::exists`] turns
    /// false. Its record stays, so ids held elsewhere still resolve. Returns
    /// whether it was there to delete.
    pub fn destroy(&mut self, id: MessageId) -> bool {
        if !self.exists(id) {
            return false;
        }
        self.unlink(id);
        true
    }

    /// Take `id` out of its folder's index and counts.
    pub(crate) fn unlink(&mut self, id: MessageId) {
        let m = self.message(id);
        let (mailbox, seen, key) = (m.mailbox, m.flags.seen, self.order(id));
        let ids = &self.by_mailbox[mailbox.index()];
        let ix = ids
            .binary_search_by(|probe| self.order(*probe).cmp(&key))
            .expect("message is in its folder");
        self.by_mailbox[mailbox.index()].remove(ix);
        let mailbox = &mut self.mailboxes[mailbox.index()];
        mailbox.total -= 1;
        mailbox.unread -= u32::from(!seen);
    }

    /// Put `id` into its folder's index and counts, in order.
    pub(crate) fn link(&mut self, id: MessageId) {
        let m = self.message(id);
        let (mailbox, seen, key) = (m.mailbox, m.flags.seen, self.order(id));
        let ids = &self.by_mailbox[mailbox.index()];
        let ix = ids
            .binary_search_by(|probe| self.order(*probe).cmp(&key))
            .unwrap_err();
        self.by_mailbox[mailbox.index()].insert(ix, id);
        let mailbox = &mut self.mailboxes[mailbox.index()];
        mailbox.total += 1;
        mailbox.unread += u32::from(!seen);
    }
}
