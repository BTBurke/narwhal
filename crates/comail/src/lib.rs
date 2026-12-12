//! comail's mailbox, as records in the user's `email.atmos.mailbox/primary`
//! space: their keys, comail's rules for them, the mailbox they add up to,
//! and the records to write for each change.
//!
//! The format is described in `docs/comail.md`. No network and no gpui here:
//! callers fetch the records and write the batches.
//!
//! ```no_run
//! # let (did, items): (&str, Vec<serde_json::Value>) = unimplemented!();
//! let entries = items.iter().map(comail::Entry::from_list_item).collect::<Result<Vec<_>, _>>()?;
//! let mailbox = comail::Mailbox::reduce(did, entries);
//! let inbox = mailbox.folder(comail::Role::Inbox).unwrap();
//! for (state, message) in mailbox.messages_in(&inbox.folder_id) {
//!     println!("{} {:?}", message.raw.link.cid, state.keywords);
//! }
//! # Ok::<(), comail::Invalid>(())
//! ```

mod encode;
pub mod ids;
pub mod intent;
pub mod records;
pub mod reduce;
pub mod snapshot;
pub mod sync;
pub mod validate;

pub use encode::blob_cid;
pub use ids::{Role, mailbox_space};
pub use intent::{Batch, Change};
pub use records::{BlobRef, Entry, Message, Record};
pub use reduce::{FolderState, Mailbox, MessageState, Problem};
pub use snapshot::Snapshot;

/// A record, batch or graph that breaks comail's rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid(String);

impl Invalid {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Invalid {}
