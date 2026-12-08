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
        let mailbox = MailboxId(self.mailboxes.len() as u32);
        self.mailboxes.push(Mailbox {
            id: mailbox,
            parent,
            name: folder.to_owned(),
            role: None,
            total: 0,
            unread: 0,
        });
        self.by_mailbox.push(Vec::new());
        for m in messages {
            let from = self.contact_for(&m.from, ContactKind::Automated);
            let to =
                m.to.iter()
                    .map(|addr| self.contact_for(addr, ContactKind::Person))
                    .collect();
            let id = MessageId(self.messages.len() as u32);
            let thread = ThreadId(self.threads.len() as u32);
            self.threads.push(Thread {
                id: thread,
                subject: m.subject.clone(),
                messages: vec![id],
            });
            self.messages.push(Message {
                id,
                thread,
                mailbox,
                from,
                to,
                cc: Vec::new(),
                subject: m.subject,
                snippet: m.snippet,
                received_at: m.received_at,
                flags: m.flags,
                attachments: m.attachments,
                category: Category::Newsletter,
                format: BodyFormat::Rfc822,
                in_reply_to: None,
                body_seed: 0,
            });
            self.raw.insert(id, RawMessage(m.raw));
            self.link(id);
        }
        mailbox
    }

    /// The original bytes of an imported message.
    pub fn raw(&self, id: MessageId) -> Option<Arc<[u8]>> {
        self.raw.get(&id).map(|r| r.0.clone())
    }

    fn contact_for(
        &mut self,
        (name, email): &(Option<String>, String),
        kind: ContactKind,
    ) -> ContactId {
        if let Some(c) = self
            .contacts
            .iter()
            .find(|c| c.email.eq_ignore_ascii_case(email))
        {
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
