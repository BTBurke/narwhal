//! Deterministic synthetic mail for UI work: a folder tree, contacts (some
//! with ATproto identities) and ~50k messages over two years, generated from
//! a seed.
//!
//! ```
//! let store = fixtures::generate(&fixtures::GenerateOptions::default());
//! let inbox = store.mailbox_by_role(fixtures::MailboxRole::Inbox);
//! let newest = store.messages_in(inbox.id)[0];
//! println!("{}", store.body(newest));
//! ```

mod body;
mod corpus;
mod generate;
mod import;
mod model;

pub use generate::{DEFAULT_NOW, GenerateOptions, add_folder_tree, empty, generate};
pub use import::{ImportedMessage, RawMessage};
pub use model::*;

use rand::seq::IndexedRandom;
use rand_chacha::ChaCha8Rng;

pub(crate) fn pick<'a, T>(rng: &mut ChaCha8Rng, items: &'a [T]) -> &'a T {
    items.choose(rng).expect("word banks are not empty")
}
