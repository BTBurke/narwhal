//! Live updates: what the sync worker waits on besides its poll timer.
//!
//! The relay that will deliver them is a Durable Object per install
//! (`docs/signing-in.md`, "Live updates"; issue b29e760), not built yet. Until
//! then [`SignIn::notices`] gives a handle that never yields: the worker
//! falls back to polling `listRepoOps`.

use tokio::sync::mpsc;

use crate::client::SignIn;
use crate::error::{Error, Result};

/// What the app will receive over the live-update connection.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Notice {
    /// The connection (re)opened. Catch up from the cursor: notices sent while
    /// it was down are lost.
    Connected,
    /// The connection closed; [`Notice::Connected`] follows when it reopens.
    Disconnected,
    /// The space is at this revision.
    Space {
        /// The space that changed.
        space: String,
        /// Its revision.
        rev: String,
    },
    /// The space host says the space was deleted. Confirm it with
    /// `authorizeSpaceSync` (a sync does) before dropping anything.
    SpaceDeleted {
        /// The space.
        space: String,
    },
}

/// A live-update connection. For now a quiet one: see the module docs.
pub struct Notices {
    events: mpsc::UnboundedReceiver<std::result::Result<Notice, Error>>,
    // Held so `next` waits instead of ending: an ended stream stops the worker.
    _sender: mpsc::UnboundedSender<std::result::Result<Notice, Error>>,
}

impl std::fmt::Debug for Notices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notices").finish_non_exhaustive()
    }
}

/// Feeds a [`Notices`] made by [`Notices::manual`].
pub type NoticeSender = mpsc::UnboundedSender<std::result::Result<Notice, Error>>;

impl Notices {
    /// A connection fed by hand: for tests of what the worker does with a
    /// notice, until the relay delivers real ones.
    pub fn manual() -> (NoticeSender, Notices) {
        let (sender, events) = mpsc::unbounded_channel();
        let notices = Notices {
            events,
            _sender: sender.clone(),
        };
        (sender, notices)
    }

    /// The next event, or `None` once the connection has stopped.
    pub async fn next(&mut self) -> Option<Result<Notice>> {
        self.events.recv().await
    }

    /// End the connection.
    pub fn stop(&self) {}
}

impl SignIn {
    /// The live-update connection for the account in use.
    pub fn notices(self: &std::sync::Arc<Self>) -> Result<Notices> {
        let (sender, events) = mpsc::unbounded_channel();
        Ok(Notices {
            events,
            _sender: sender,
        })
    }
}
