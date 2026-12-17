//! "Sign in…" and "Sign out": the account's lifetime inside a running app.
//!
//! Signing in runs `signin`'s OAuth flow on a background thread; the
//! authorization URL comes back here to open in the browser. "Sign in…"
//! always starts from scratch: one still waiting for the browser is
//! cancelled (nothing is stored before a sign-in completes). On success the
//! mailbox becomes the account's projection and its sync worker starts; an
//! active session is replaced, its worker stopped first. Its local store
//! stays (stores are per DID): switching accounts only changes which store
//! the app reads and writes. Only "Sign out" deletes one. Signing out stops the worker, forgets the stored sign-in
//! and deletes the account's local store (`docs/local-store.md`).

use std::rc::Rc;

use gpui_kit::*;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::shell::Shell;
use crate::shell_commands::{Flow, StepResult};

impl Shell {
    pub(crate) fn sign_in(&mut self, handle: &str, cx: &mut Context<Self>) -> StepResult {
        let config = self
            .comail
            .as_ref()
            .ok_or("signing in needs a sign-in server (MAIL_SERVER_URL)")?;
        if self.account_busy {
            return Err("the previous session is still stopping; try again in a moment".into());
        }
        let handle = handle.trim().trim_start_matches('@');
        if handle.is_empty() {
            return Err("type your handle, e.g. alice.example.com".into());
        }

        // A sign-in still waiting for the browser (a mistyped handle, a
        // closed tab) is cancelled: dropping its sender stops it.
        let (urls, mut url) = mpsc::unbounded_channel();
        let (done, result) = oneshot::channel();
        let (cancel, cancelled) = oneshot::channel();
        config.sign_in(handle.to_owned(), urls, done, cancelled);
        self.sign_in_attempt += 1;
        let attempt = self.sign_in_attempt;
        self.sign_in_cancel = Some(cancel);
        self.status.signing_in();
        self.notify_user(format!("Signing in as {handle}…"), cx);

        cx.spawn(async move |this, cx| {
            // The URL comes first, unless the sign-in fails before it.
            if let Some(url) = url.recv().await {
                let opened = this.update(cx, |this, cx| {
                    if this.sign_in_attempt == attempt {
                        cx.open_url(&url);
                        this.notify_user("Finish signing in in your browser", cx);
                    }
                });
                if opened.is_err() {
                    return;
                }
            }
            let result = result
                .await
                .unwrap_or_else(|_| Err("the sign-in stopped".to_owned()));
            this.update(cx, |this, cx| {
                // A later "Sign in…" replaced this one.
                if this.sign_in_attempt == attempt {
                    this.signed_in(result, cx);
                }
            })
            .ok();
        })
        .detach();
        Ok(Flow::Continue)
    }

    fn signed_in(&mut self, result: Result<signin::SignedIn, String>, cx: &mut Context<Self>) {
        self.sign_in_cancel = None;
        let signed = match result {
            Ok(signed) => signed,
            Err(reason) => {
                warn!(reason = %reason, "sign-in failed");
                if self.account.is_some() {
                    self.status.sign_in_restored();
                } else {
                    self.status.sign_in_failed();
                }
                self.welcome_error = Some(if reason.starts_with("request failed") {
                    // The details (a URL, the socket's error) are in the log.
                    "Couldn’t reach the sign-in server. Check your connection and try again.".into()
                } else {
                    format!("Sign-in failed: {reason}").into()
                });
                self.notify_user(format!("Sign-in failed: {reason}"), cx);
                return;
            }
        };
        info!(did = %signed.did, "signed in");
        self.welcome_error = None;
        let Some(config) = &self.comail else {
            return;
        };
        let Some(old) = self.account.take() else {
            self.after_sign_in(signed, cx);
            return;
        };
        // Signed in again over an active session: the new one replaces it,
        // once the old worker has stopped (they share the sign-in client).
        info!("replacing the active session with the new sign-in");
        let (done, stopped) = oneshot::channel();
        config.replace(old, done);
        self.account_busy = true;
        self.body_requests = None;
        self.requested_bodies.clear();
        self.replace_store(fixtures::empty());
        cx.spawn(async move |this, cx| {
            let result = stopped
                .await
                .unwrap_or_else(|_| Err("the old session didn't stop".to_owned()));
            this.update(cx, |this, cx| {
                this.account_busy = false;
                if let Err(reason) = result {
                    this.notify_user(format!("Replacing the old session: {reason}"), cx);
                }
                this.after_sign_in(signed, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Show `signed`'s mailbox and start its worker.
    pub(crate) fn open_account(&mut self, signed: signin::SignedIn, cx: &mut Context<Self>) {
        let Some(config) = &self.comail else {
            return;
        };
        let mut account = match config.account(signed) {
            Ok(account) => account,
            Err(reason) => {
                warn!(reason = %reason, "signed in but the account could not be opened");
                if self.account.is_some() {
                    self.status.sign_in_restored();
                } else {
                    self.status.sign_in_failed();
                }
                self.notify_user(format!("Signed in, but {reason}"), cx);
                return;
            }
        };
        let mut store = fixtures::empty();
        let address = self
            .keymap
            .address
            .clone()
            .or_else(|| self.added_address.clone());
        if let Err(error) = account.project(&mut store, address.as_deref()) {
            warn!(error = %error, "the local mail could not be read");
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
            return Err("a sign-out is already running".into());
        }
        if self.account.is_none() && self.sign_in_cancel.take().is_some() {
            // Not signed in yet: "Sign out" cancels the sign-in instead.
            self.sign_in_attempt += 1;
            info!("sign-in cancelled");
            self.status.sign_in_failed();
            self.notify_user("Sign-in cancelled", cx);
            return Ok(Flow::Continue);
        }
        let session = self.account.take().ok_or("not signed in")?;
        info!("sign-out started");
        self.added_address = None;
        self.status.reset_signed_out();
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
                    Ok(()) => {
                        info!("sign-out done");
                        // Nobody is signed in: welcome again.
                        this.welcome_dismissed = false;
                        this.notify_user("Signed out; the local mail is deleted", cx)
                    }
                    Err(reason) => {
                        warn!(reason = %reason, "sign-out failed");
                        this.notify_user(format!("Sign-out failed: {reason}"), cx)
                    }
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
        self.reader.mail = None;
        self.store_changed();
    }
}
