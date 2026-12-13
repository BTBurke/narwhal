//! "Sign in…" and "Sign out": the account's lifetime inside a running app.
//!
//! Signing in runs `signin`'s OAuth flow on a background thread; the
//! authorization URL comes back here to open in the browser. On success the
//! (empty) mailbox is replaced by the account's projection and its sync
//! worker starts. Signing out stops the worker, forgets the stored sign-in
//! and deletes the account's local store (`docs/local-store.md`).

use std::rc::Rc;

use gpui_kit::*;
use tokio::sync::{mpsc, oneshot};

use crate::shell::Shell;
use crate::shell_commands::{Flow, StepResult};

impl Shell {
    pub(crate) fn sign_in(&mut self, handle: &str, cx: &mut Context<Self>) -> StepResult {
        let config = self
            .comail
            .as_ref()
            .ok_or("signing in needs a sign-in server (MAIL_SERVER_URL)")?;
        if self.account_busy {
            return Err("a sign-in or sign-out is already running".into());
        }
        if self.account.is_some() {
            return Err("already signed in: sign out first".into());
        }
        let handle = handle.trim().trim_start_matches('@');
        if handle.is_empty() {
            return Err("type your handle, e.g. alice.example.com".into());
        }

        let (urls, mut url) = mpsc::unbounded_channel();
        let (done, result) = oneshot::channel();
        config.sign_in(handle.to_owned(), urls, done);
        self.account_busy = true;
        self.notify_user(format!("Signing in as {handle}…"), cx);

        cx.spawn(async move |this, cx| {
            // The URL comes first, unless the sign-in fails before it.
            if let Some(url) = url.recv().await {
                let opened = this.update(cx, |this, cx| {
                    cx.open_url(&url);
                    this.notify_user("Finish signing in in your browser", cx);
                });
                if opened.is_err() {
                    return;
                }
            }
            let result = result
                .await
                .unwrap_or_else(|_| Err("the sign-in stopped".to_owned()));
            this.update(cx, |this, cx| this.signed_in(result, cx)).ok();
        })
        .detach();
        Ok(Flow::Continue)
    }

    fn signed_in(&mut self, result: Result<signin::SignedIn, String>, cx: &mut Context<Self>) {
        self.account_busy = false;
        let signed = match result {
            Ok(signed) => signed,
            Err(reason) => {
                self.notify_user(format!("Sign-in failed: {reason}"), cx);
                return;
            }
        };
        let Some(config) = &self.comail else {
            return;
        };
        let mut account = match config.account(signed) {
            Ok(account) => account,
            Err(reason) => {
                self.notify_user(format!("Signed in, but {reason}"), cx);
                return;
            }
        };
        let mut store = fixtures::empty();
        if let Err(error) = account.project(&mut store) {
            self.notify_user(format!("the local mail could not be read: {error}"), cx);
        }
        self.replace_store(store);
        self.attach_account(account.start(), cx);
        self.notify_user("Signed in: syncing your mail", cx);
        cx.notify();
    }

    pub(crate) fn sign_out(&mut self, cx: &mut Context<Self>) -> StepResult {
        let config = self
            .comail
            .as_ref()
            .ok_or("there is no sign-in server (MAIL_SERVER_URL)")?;
        if self.account_busy {
            return Err("a sign-in or sign-out is already running".into());
        }
        let session = self.account.take().ok_or("not signed in")?;
        let (done, result) = oneshot::channel();
        config.sign_out(session, done);
        self.account_busy = true;
        self.body_requests = None;
        self.requested_bodies.clear();
        self.replace_store(fixtures::empty());

        cx.spawn(async move |this, cx| {
            let result = result
                .await
                .unwrap_or_else(|_| Err("the sign-out stopped".to_owned()));
            this.update(cx, |this, cx| {
                this.account_busy = false;
                match result {
                    Ok(()) => this.notify_user("Signed out; the local mail is deleted", cx),
                    Err(reason) => this.notify_user(format!("Sign-out failed: {reason}"), cx),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
        Ok(Flow::Continue)
    }

    /// Show another mailbox: the reader, the selection and the open folder
    /// belonged to the old one.
    fn replace_store(&mut self, store: fixtures::MailStore) {
        self.folder = store
            .mailboxes()
            .iter()
            .find(|mailbox| mailbox.role == Some(fixtures::MailboxRole::Inbox))
            .or_else(|| store.mailboxes().first())
            .map(|mailbox| mailbox.id);
        self.store = Rc::new(store);
        self.selection = Default::default();
        self.mail = None;
        self.store_changed();
    }
}
