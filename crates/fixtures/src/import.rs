//! Real messages next to the synthetic ones: the app parses `.eml` files
//! and adds them here as a folder, keeping the raw bytes for the reader.

use std::sync::Arc;

use jiff::Timestamp;

use crate::model::*;

/// One parsed message to add. The store keeps `raw` and hands it back from
/// [`MailStore::raw`]; it never parses it.
#[derive(Clone, Debug)]
pub struct ImportedMessage {
    pub from: (Option<String>, String),
    pub to: Vec<(Option<String>, String)>,
    pub cc: Vec<(Option<String>, String)>,
    pub subject: String,
    pub snippet: String,
    pub received_at: Timestamp,
    pub attachments: Vec<Attachment>,
    pub flags: Flags,
    pub raw: Arc<[u8]>,
}

/// Raw RFC 5322 bytes; `Debug` shows only the size.
#[derive(Clone, PartialEq, Eq)]
pub struct RawMessage(pub Arc<[u8]>);

impl std::fmt::Debug for RawMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RawMessage({} bytes)", self.0.len())
    }
}

impl MailStore {
    /// Add a top-level folder holding these messages, each its own thread.
    /// Returns the folder.
    pub fn import(&mut self, folder: &str, messages: Vec<ImportedMessage>) -> MailboxId {
        self.import_into(None, folder, messages)
    }

    /// Add a folder under `parent` (or at the top) holding these messages,
    /// each its own thread. Returns the folder.
    pub fn import_into(
        &mut self,
        parent: Option<MailboxId>,
        folder: &str,
        messages: Vec<ImportedMessage>,
    ) -> MailboxId {
        let mailbox = self.add_mailbox(parent, folder, None);
        for message in messages {
            self.insert_message(mailbox, message);
        }
        mailbox
    }

    /// Add an empty folder under `parent` (or at the top), with an optional
    /// special role. Used by the account projection, which keeps one folder's
    /// id across re-projections.
    pub fn add_mailbox(
        &mut self,
        parent: Option<MailboxId>,
        name: &str,
        role: Option<MailboxRole>,
    ) -> MailboxId {
        let id = MailboxId(self.mailboxes.len() as u32);
        self.mailboxes.push(Mailbox {
            id,
            parent,
            name: name.to_owned(),
            role,
            total: 0,
            unread: 0,
        });
        self.by_mailbox.push(Vec::new());
        id
    }

    /// Rename a folder, move it under another parent, or give it a role.
    pub fn update_mailbox(
        &mut self,
        id: MailboxId,
        parent: Option<MailboxId>,
        name: &str,
        role: Option<MailboxRole>,
    ) {
        let mailbox = &mut self.mailboxes[id.index()];
        mailbox.parent = parent;
        mailbox.name = name.to_owned();
        mailbox.role = role;
    }

    /// Add one message to a folder, its own thread. Returns its id.
    pub fn insert_message(&mut self, mailbox: MailboxId, message: ImportedMessage) -> MessageId {
        let ImportedMessage {
            from,
            to,
            cc,
            subject,
            snippet,
            received_at,
            attachments,
            flags,
            raw,
        } = message;
        let from = self.contact_for(&from, ContactKind::Automated);
        let to = self.recipients(&to);
        let cc = self.recipients(&cc);
        let id = MessageId(self.messages.len() as u32);
        let thread = ThreadId(self.threads.len() as u32);
        self.threads.push(Thread {
            id: thread,
            subject: subject.clone(),
            messages: vec![id],
        });
        self.messages.push(Message {
            id,
            thread,
            mailbox,
            from,
            to,
            cc,
            subject,
            snippet,
            received_at,
            flags,
            attachments,
            category: Category::Newsletter,
            format: BodyFormat::Rfc822,
            in_reply_to: None,
            body_seed: 0,
        });
        self.raw.insert(id, RawMessage(raw));
        self.link(id);
        id
    }

    /// Replace an existing message's contents in place, keeping its id. Its
    /// thread, folder, flags, headers, body and contacts all follow the new
    /// message. A destroyed message is brought back.
    pub fn replace_message(&mut self, id: MessageId, mailbox: MailboxId, message: ImportedMessage) {
        if self.exists(id) {
            self.unlink(id);
        }
        let ImportedMessage {
            from,
            to,
            cc,
            subject,
            snippet,
            received_at,
            attachments,
            flags,
            raw,
        } = message;
        let from = self.contact_for(&from, ContactKind::Automated);
        let to = self.recipients(&to);
        let cc = self.recipients(&cc);
        let thread = self.messages[id.index()].thread;
        self.threads[thread.index()].subject = subject.clone();
        let message = &mut self.messages[id.index()];
        message.mailbox = mailbox;
        message.from = from;
        message.to = to;
        message.cc = cc;
        message.subject = subject;
        message.snippet = snippet;
        message.received_at = received_at;
        message.flags = flags;
        message.attachments = attachments;
        message.format = BodyFormat::Rfc822;
        message.in_reply_to = None;
        self.raw.insert(id, RawMessage(raw));
        self.link(id);
    }

    /// The original bytes of an imported message.
    pub fn raw(&self, id: MessageId) -> Option<Arc<[u8]>> {
        self.raw.get(&id).map(|r| r.0.clone())
    }

    fn recipients(&mut self, addresses: &[(Option<String>, String)]) -> Vec<ContactId> {
        addresses
            .iter()
            .map(|address| self.contact_for(address, ContactKind::Person))
            .collect()
    }

    fn contact_for(
        &mut self,
        (name, email): &(Option<String>, String),
        kind: ContactKind,
    ) -> ContactId {
        if let Some(c) = self.contacts.iter_mut().find(|c| {
            c.email.eq_ignore_ascii_case(email) && !(email.is_empty() && c.kind == ContactKind::Me)
        }) {
            // First seen as a bare address (someone we wrote to), and now
            // with a name.
            if let Some(name) = name
                && c.name == c.email
            {
                c.name = name.clone();
            }
            return c.id;
        }
        let id = ContactId(self.contacts.len() as u32);
        self.contacts.push(Contact {
            id,
            name: name.clone().unwrap_or_else(|| email.clone()),
            email: email.clone(),
            kind,
            atproto: None,
        });
        id
    }
}
