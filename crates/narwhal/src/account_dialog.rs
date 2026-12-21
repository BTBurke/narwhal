//! Adding an account, and losing one (`docs/signing-in.md`, "Adding an
//! account").
//!
//! Signing in only proves who the user is. Then the app looks for comail's
//! mailbox space (`email.atmos.mailbox/primary`); later it also reads our own
//! settings record there. A mailbox the user hasn't added yet is offered
//! ("Add your comail mailbox?", with an optional address); adding it records
//! the account (today a file next to its store, later the settings record)
//! and starts the import. With no mailbox it says why; other account
//! kinds (JMAP, IMAP) will be offered there. Those steps are part of the
//! sign-in screen (`sign_in_screen.rs`), which takes their words and buttons
//! from [`Onboarding::copy`].
//!
//! When an added mailbox stops being reachable for good (its space is gone,
//! the account moved or was deactivated), the worker stops and the dialog
//! offers to remove the account: forget the sign-in and delete the local
//! store, so the next sign-in starts from scratch. It never happens without
//! the user: removing discards changes not yet sent.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mailsync::fault::unavailable;
use signin::SignedIn;
use tokio::sync::oneshot;
use tracing::{info, warn};

use crate::shell::{Pane, Shell};
use crate::theme::{ActiveTokens as _, TextRole as _};

const WIDTH: f32 = 440.;

/// What a step's button does.
pub(crate) type Action = fn(&mut Shell, &mut Window, &mut Context<Shell>);
/// A button: its element id, caption and action.
pub(crate) type DialogButton = (&'static str, &'static str, Action);
/// The primary button; with no action it is shown disabled (not built yet).
pub(crate) type PrimaryButton = (&'static str, &'static str, Option<Action>);

/// Where adding an account stands, or why an added one stopped.
pub(crate) enum Onboarding {
    /// Signed in; looking for the mailbox.
    Looking { signed: SignedIn },
    /// The mailbox is there and not added yet: ask.
    Found { signed: SignedIn, space: String },
    /// No usable mailbox; `kind` is one of [`unavailable`].
    Missing {
        signed: SignedIn,
        kind: &'static str,
    },
    /// The lookup itself failed (offline, a server down).
    Failed { signed: SignedIn, reason: String },
    /// An added mailbox can't be reached any more: offer to remove it.
    Unavailable { kind: String, pending: u64 },
    /// The session lapsed (revoked, or its grant ran out): sign the same
    /// account in again, a handle or DID already known, with no typing.
    SignInAgain { subject: String },
}

/// One step's words and buttons.
pub(crate) struct Copy {
    pub title: &'static str,
    pub body: String,
    pub secondary: Option<DialogButton>,
    pub primary: Option<PrimaryButton>,
}

/// The optional address box of "Add your comail mailbox?".
pub(crate) struct AddressBox {
    input: Entity<InputState>,
    _enter: Subscription,
}

impl Onboarding {
    /// What this step says, and its buttons.
    pub(crate) fn copy(&self) -> Copy {
        let (title, body, secondary, primary): (
            &'static str,
            String,
            Option<DialogButton>,
            Option<PrimaryButton>,
        ) = match self {
            Onboarding::Looking { .. } => (
                "Looking for your mailbox",
                "Checking your account for a mailbox…".to_owned(),
                Some(("account-cancel", "Cancel", |this, _, cx| {
                    this.onboarding_sign_out(cx)
                })),
                None,
            ),
            Onboarding::Found { .. } => (
                "Add your comail mailbox?",
                "Your account has a comail mailbox. Add it to download your mail to this \
                 device."
                    .to_owned(),
                Some(("account-cancel", "Cancel", |this, _, cx| {
                    this.onboarding_sign_out(cx)
                })),
                Some((
                    "account-add",
                    "Add mailbox",
                    Some(|this, _, cx| this.onboarding_add(cx)),
                )),
            ),
            Onboarding::Missing { kind, .. } => (
                "No comail mailbox",
                format!(
                    "{} Narwhal reads comail mailboxes today; other kinds of account, such as \
                     JMAP (Fastmail) and IMAP, are coming.",
                    unavailable::sentence(kind)
                ),
                Some(("account-sign-out", "Sign out", |this, _, cx| {
                    this.onboarding_sign_out(cx)
                })),
                Some(("account-other", "Add another account…", None)),
            ),
            Onboarding::Failed { reason, .. } => (
                "Couldn’t look for your mailbox",
                format!("{}. Check your connection and try again.", sentence(reason)),
                Some(("account-sign-out", "Sign out", |this, _, cx| {
                    this.onboarding_sign_out(cx)
                })),
                Some((
                    "account-retry",
                    "Try again",
                    Some(|this, _, cx| {
                        if let Some(Onboarding::Failed { signed, .. }) = this.onboarding.take() {
                            this.discover_account(signed, cx);
                        }
                    }),
                )),
            ),
            Onboarding::Unavailable { kind, pending } => (
                "Mailbox unavailable",
                format!(
                    "{} If you moved your account to another host or the mailbox was removed, \
                     remove the account and sign in again. Removing it deletes the mail stored \
                     on this device{}.",
                    unavailable::sentence(kind),
                    match pending {
                        0 => String::new(),
                        1 => " and 1 change that hasn't been sent".to_owned(),
                        n => format!(" and {n} changes that haven't been sent"),
                    }
                ),
                Some(("account-not-now", "Not now", |this, window, cx| {
                    this.onboarding_dismiss(window, cx)
                })),
                Some((
                    "account-remove",
                    "Remove account",
                    Some(|this, _, cx| this.onboarding_remove(cx)),
                )),
            ),
            Onboarding::SignInAgain { subject } => (
                "Sign in again",
                format!(
                    "Narwhal is no longer signed in as {subject}. It may have been signed out \
                     from your account’s settings, or the sign-in ran out. Your mail is still \
                     on this computer."
                ),
                Some(("account-not-now", "Not now", |this, window, cx| {
                    this.onboarding_dismiss(window, cx)
                })),
                Some((
                    "account-sign-in-again",
                    "Sign in",
                    Some(|this, _, cx| this.sign_in_again(cx)),
                )),
            ),
        };
        Copy {
            title,
            body,
            secondary,
            primary,
        }
    }
}

impl Shell {
    /// After a sign-in (or a restored one at startup): an added account opens
    /// at once; otherwise look for its mailbox.
    pub(crate) fn after_sign_in(&mut self, signed: SignedIn, cx: &mut Context<Self>) {
        let Some(config) = &self.comail else {
            return;
        };
        match config.added(&signed.did) {
            Some(added) => {
                self.added_address = added.address;
                self.open_account(signed, cx);
            }
            None => self.discover_account(signed, cx),
        }
    }

    /// Look for `signed`'s comail mailbox and show what was found.
    pub(crate) fn discover_account(&mut self, signed: SignedIn, cx: &mut Context<Self>) {
        let Some(config) = &self.comail else {
            return;
        };
        info!(did = %signed.did, "looking for the comail mailbox");
        let (done, found) = oneshot::channel();
        config.discover(signed.did.clone(), done);
        self.onboarding = Some(Onboarding::Looking {
            signed: signed.clone(),
        });
        self.onboarding_error = None;
        self.onboarding_attempt += 1;
        let attempt = self.onboarding_attempt;
        cx.spawn(async move |this, cx| {
            let result = found
                .await
                .unwrap_or_else(|_| Err("the lookup stopped".to_owned()));
            this.update(cx, |this, cx| {
                // Cancelled, or a newer lookup replaced this one.
                if this.onboarding_attempt != attempt
                    || !matches!(this.onboarding, Some(Onboarding::Looking { .. }))
                {
                    return;
                }
                this.onboarding = Some(match result {
                    Ok(mailsync::Probe::Found { space }) => Onboarding::Found { signed, space },
                    Ok(mailsync::Probe::Missing(kind)) => Onboarding::Missing { signed, kind },
                    Err(reason) => Onboarding::Failed { signed, reason },
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// "Add mailbox": record the account with the address given, if any, and
    /// start importing.
    fn onboarding_add(&mut self, cx: &mut Context<Self>) {
        let Some(Onboarding::Found { signed, space }) = &self.onboarding else {
            return;
        };
        let address = self
            .address_box
            .as_ref()
            .map(|address| address.input.read(cx).value().trim().to_owned())
            .filter(|address| !address.is_empty());
        if let Some(address) = &address
            && !plausible_address(address)
        {
            self.onboarding_error = Some("That doesn't look like an email address.".into());
            cx.notify();
            return;
        }
        let Some(config) = &self.comail else {
            return;
        };
        if let Err(reason) = config.add(&signed.did, space, address.clone()) {
            warn!(reason = %reason, "the account could not be added");
            self.onboarding_error = Some(sentence(&reason).into());
            cx.notify();
            return;
        }
        let signed = signed.clone();
        self.close_onboarding();
        self.added_address = address;
        self.open_account(signed, cx);
    }

    /// "Cancel" or "Sign out" before an account is added: forget the sign-in
    /// (and, when there is no mailbox, any old local store for it), and
    /// welcome again.
    fn onboarding_sign_out(&mut self, cx: &mut Context<Self>) {
        let (signed, delete_store) = match self.onboarding.take() {
            Some(Onboarding::Looking { signed } | Onboarding::Failed { signed, .. }) => {
                (signed, false)
            }
            Some(Onboarding::Found { signed, .. }) => (signed, false),
            Some(Onboarding::Missing { signed, .. }) => (signed, true),
            other => {
                self.onboarding = other;
                return;
            }
        };
        self.close_onboarding();
        let Some(config) = &self.comail else {
            return;
        };
        info!("declined to add an account; forgetting the sign-in");
        let (done, result) = oneshot::channel();
        config.forget(&signed.did, delete_store, done);
        self.account_busy = true;
        self.status.reset_signed_out();
        cx.spawn(async move |this, cx| {
            let result = result
                .await
                .unwrap_or_else(|_| Err("forgetting the sign-in stopped".to_owned()));
            this.update(cx, |this, cx| {
                this.account_busy = false;
                this.welcome_dismissed = false;
                match result {
                    Ok(()) => this.notify_user("Signed out", cx),
                    Err(reason) => this.notify_user(format!("Sign-out failed: {reason}"), cx),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// "Remove account": sign out of the unreachable account (forget the
    /// sign-in, delete the local store); the welcome dialog follows.
    fn onboarding_remove(&mut self, cx: &mut Context<Self>) {
        self.close_onboarding();
        if let Err(reason) = self.sign_out(cx) {
            self.notify_user(format!("Couldn't remove the account: {reason}"), cx);
        }
    }

    /// Esc (the `dismiss` command): the dialog's way back. Before an account
    /// is added that is signing out again; for an unreachable one, "Not now".
    pub(crate) fn onboarding_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.onboarding {
            Some(Onboarding::Unavailable { .. }) => {
                self.close_onboarding();
                cx.notify();
            }
            Some(Onboarding::SignInAgain { .. }) => {
                // A sign-in waiting for the browser stops with it.
                self.sign_in_cancel = None;
                self.close_onboarding();
                self.notify_user("Not signed in: run “Sign in again” to sync", cx);
                cx.notify();
            }
            Some(_) => self.onboarding_sign_out(cx),
            None => return,
        }
        self.pane_focus(Pane::List).focus(window, cx);
    }

    /// The session lapsed: offer to sign the same account in again, and
    /// look it up meanwhile so the browser opens straight away.
    pub(crate) fn session_lapsed(&mut self, cx: &mut Context<Self>) {
        let Some(subject) = self
            .account
            .as_ref()
            .map(|account| account.sign_in_subject())
        else {
            return;
        };
        warn!("the session lapsed; offering to sign in again");
        if let Some(config) = &self.comail {
            config.look_up(subject.clone());
        }
        self.onboarding_error = None;
        self.onboarding = Some(Onboarding::SignInAgain { subject });
        cx.notify();
    }

    /// "Sign in" in the dialog, or the palette's "Sign in again".
    pub(crate) fn sign_in_again(&mut self, cx: &mut Context<Self>) {
        let subject = match &self.onboarding {
            Some(Onboarding::SignInAgain { subject }) => subject.clone(),
            _ => match self.account.as_ref() {
                Some(account) => {
                    let subject = account.sign_in_subject();
                    self.onboarding = Some(Onboarding::SignInAgain {
                        subject: subject.clone(),
                    });
                    subject
                }
                None => return,
            },
        };
        self.onboarding_error = None;
        if let Err(reason) = self.sign_in(&subject, cx) {
            self.onboarding_error = Some(sentence(&reason.to_string()).into());
        }
        cx.notify();
    }

    /// The worker found the added mailbox unreachable for good.
    pub(crate) fn mailbox_unavailable(&mut self, kind: String, cx: &mut Context<Self>) {
        let pending = self
            .account
            .as_ref()
            .map(|account| account.pending_count())
            .unwrap_or(0);
        warn!(kind = %kind, pending, "the mailbox is unavailable");
        self.onboarding = Some(Onboarding::Unavailable { kind, pending });
        cx.notify();
    }

    fn close_onboarding(&mut self) {
        self.onboarding = None;
        self.onboarding_error = None;
        self.address_box = None;
    }

    /// The box for "Add your comail mailbox?"'s optional address, made when
    /// first asked for.
    pub(crate) fn address_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        self.address_box
            .get_or_insert_with(|| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("you@example.com"));
                let _enter = cx.subscribe_in(&input, window, |this, _, event, _, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.onboarding_add(cx);
                    }
                });
                AddressBox { input, _enter }
            })
            .input
            .clone()
    }

    /// The modal and its scrim, when an added mailbox can't be reached any
    /// more; the steps before that are on the sign-in screen. The problem
    /// dialog, when open, goes over it.
    pub(crate) fn render_account_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let mut copy = match self.onboarding.as_ref()? {
            step @ (Onboarding::Unavailable { .. } | Onboarding::SignInAgain { .. }) => step.copy(),
            _ => return None,
        };
        if matches!(self.onboarding, Some(Onboarding::SignInAgain { .. })) {
            if self.sign_in_cancel.is_some() {
                // Running: say where it is, and the button waits.
                copy.body = match &self.sign_in_progress {
                    Some(signin::Progress::WaitingForBrowser) => {
                        "Finish signing in in your browser.".to_owned()
                    }
                    step => crate::sign_in_screen::progress_line(step.as_ref()).to_string(),
                };
                copy.primary = Some(("account-sign-in-again", "Signing in…", None));
            } else if let Some(error) = &self.onboarding_error {
                copy.body = error.to_string();
                copy.primary = Some((
                    "account-sign-in-again",
                    "Try again",
                    Some(|this, _, cx| this.sign_in_again(cx)),
                ));
            }
        }

        // Keys need a home: Esc closes the dialog through the shell's
        // `dismiss`.
        if window.focused(cx).is_none() {
            self.pane_focus(Pane::List).focus(window, cx);
        }
        let t = cx.tokens();
        let (raised, border, scrim) = (
            t.colors.surface.raised,
            t.colors.border.default,
            t.colors.surface.scrim,
        );
        let radius = t.shape.radius_lg;
        let row_radius = t.shape.radius_sm;
        let ui = t.typography.ui.clone();
        let text = t.colors.text.primary;
        let secondary = t.colors.text.secondary;
        let hover = t.colors.state.hover;
        let button = t.colors.surface.muted;
        let accent = t.colors.border.focus;

        let label = move |caption: &'static str, colour: Hsla| {
            div()
                .h(px(30.))
                .px_3()
                .flex()
                .items_center()
                .justify_center()
                .rounded(row_radius)
                .text_role(&ui.body)
                .text_color(colour)
                .child(caption)
        };
        let buttons = h_flex()
            .pt_2()
            .gap_2()
            .justify_end()
            .when_some(copy.secondary, |row, (id, caption, action)| {
                row.child(
                    h_flex()
                        .id(id)
                        .cursor_pointer()
                        .rounded(row_radius)
                        .hover(move |s| s.bg(hover))
                        .child(label(caption, secondary))
                        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx))),
                )
            })
            .when_some(copy.primary, |row, (id, caption, action)| match action {
                Some(action) => row.child(
                    h_flex()
                        .id(id)
                        .cursor_pointer()
                        .rounded(row_radius)
                        .bg(button)
                        .border_1()
                        .border_color(accent)
                        .child(label(caption, text))
                        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx))),
                ),
                // Not built yet: shown, so the way forward is visible.
                None => row.child(
                    h_flex()
                        .id(id)
                        .rounded(row_radius)
                        .border_1()
                        .border_color(border)
                        .opacity(0.6)
                        .child(label(caption, secondary)),
                ),
            });

        let ui = t.typography.ui.clone();
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("account-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(scrim),
                )
                .child(
                    h_flex()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .child(
                            v_flex()
                                .id("account-dialog")
                                .occlude()
                                .w(px(WIDTH))
                                .max_w_full()
                                .mx_4()
                                .p_5()
                                .gap_3()
                                .rounded(radius)
                                .bg(raised)
                                .border_1()
                                .border_color(border)
                                .shadow_lg()
                                .key_context("AccountDialog")
                                .child(
                                    div()
                                        .text_role(&ui.heading)
                                        .font_weight(ui.heading.strong())
                                        .text_color(text)
                                        .child(copy.title),
                                )
                                .child(
                                    div()
                                        .text_role(&ui.body)
                                        .text_color(secondary)
                                        .child(copy.body),
                                )
                                .child(buttons),
                        ),
                ),
        )
    }
}

/// Good enough to catch a typo: one `@` with text on both sides and a dot
/// after it, no spaces.
fn plausible_address(address: &str) -> bool {
    match address.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && !domain.contains('@')
                && !address.contains(char::is_whitespace)
        }
        None => false,
    }
}

/// A reason as a sentence: capitalised.
pub(crate) fn sentence(reason: &str) -> String {
    let mut chars = reason.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::plausible_address;

    #[test]
    fn plausible_addresses() {
        assert!(plausible_address("alice@example.com"));
        assert!(plausible_address("a.b+tag@mail.example.org"));
        assert!(!plausible_address("alice"));
        assert!(!plausible_address("@example.com"));
        assert!(!plausible_address("alice@localhost"));
        assert!(!plausible_address("alice@example.com."));
        assert!(!plausible_address("alice @example.com"));
        assert!(!plausible_address("a@b@example.com"));
    }
}
