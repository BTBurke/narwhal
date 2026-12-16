//! The welcome dialog: with a sign-in server and nobody signed in, the app
//! opens on "Welcome to Narwhal Mail" and a handle box instead of a notice
//! pointing at the palette.
//!
//! It starts the same flow as the palette's "Sign in…" (browser, loopback,
//! a new attempt cancels one still waiting). Enter or "Sign in" starts it; a
//! failure shows under the box, so the user can fix the handle and try
//! again. "Not now" (Esc) closes it; the title bar's "Sign in" button (which
//! stands where the account is while nobody is signed in) brings it back, and
//! so does a sign-out.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shell::{Pane, Shell};
use crate::theme::{ActiveTokens as _, TextRole as _};

const WIDTH: f32 = 420.;

pub const TITLE: &str = "Welcome to Narwhal Mail";
const INTRO: &str = "Sign in with your Atmosphere account: the handle you use on Bluesky or \
                     another atproto app. Your browser opens to finish signing in.";

/// The open dialog's handle box.
pub(crate) struct Welcome {
    input: Entity<InputState>,
    _enter: Subscription,
}

impl Shell {
    /// Whether the dialog belongs on screen: a sign-in server, nobody signed
    /// in, no sign-out still running, and not closed with "Not now".
    pub(crate) fn welcome_wanted(&self) -> bool {
        self.comail.is_some()
            && self.account.is_none()
            && self.onboarding.is_none()
            && !self.account_busy
            && !self.welcome_dismissed
    }

    /// The title bar's "Sign in" button: the dialog again, until someone
    /// signs in.
    pub(crate) fn open_welcome(&mut self, cx: &mut Context<Self>) {
        self.welcome_dismissed = false;
        self.settings_open = false;
        self.palette_mode = None;
        cx.notify();
    }

    /// Start signing in with the handle in the box. A handle the flow
    /// refuses (an empty one) shows under the box.
    fn welcome_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(welcome) = &self.welcome else {
            return;
        };
        let handle = welcome.input.read(cx).value().to_string();
        self.welcome_error = None;
        if let Err(reason) = self.sign_in(&handle, cx) {
            // The palette's reasons are lower case; here it's a sentence.
            let reason = reason.to_string();
            let mut chars = reason.chars();
            let sentence: String = chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default();
            self.welcome_error = Some(sentence.into());
        }
        // Keep typing in the box: a mistyped handle is fixed in place.
        if let Some(welcome) = &self.welcome {
            welcome
                .input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    /// "Not now" and Esc (the `dismiss` command, after the palette and the
    /// problem dialog): close it for this run. A sign-in already waiting for
    /// the browser carries on.
    pub(crate) fn welcome_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.welcome_dismissed = true;
        self.welcome = None;
        self.pane_focus(Pane::List).focus(window, cx);
        cx.notify();
    }

    /// The modal and its scrim; `None` when it doesn't belong on screen.
    /// The problem dialog, when open, goes over it and keeps the keys.
    pub(crate) fn render_welcome_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.welcome_wanted() {
            self.welcome = None;
            return None;
        }
        let welcome = self.welcome.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("alice.bsky.social"));
            let _enter = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.welcome_submit(window, cx);
                }
            });
            Welcome { input, _enter }
        });
        let input = welcome.input.clone();
        if !self.problems.is_open()
            && self.palette_mode.is_none()
            && !input.read(cx).focus_handle(cx).contains_focused(window, cx)
        {
            input.update(cx, |input, cx| input.focus(window, cx));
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
        let danger = t.colors.status.critical;

        // While the browser is open: say so; "Sign in" again starts over.
        let waiting = self.sign_in_cancel.is_some();
        let status: Option<(SharedString, Hsla)> = match (&self.welcome_error, waiting) {
            (Some(error), _) => Some((error.clone(), danger)),
            (None, true) => Some(("Finish signing in in your browser…".into(), secondary)),
            (None, false) => None,
        };

        let label = |caption: &'static str, primary: bool| {
            div()
                .h(px(30.))
                .px_3()
                .flex()
                .items_center()
                .justify_center()
                .rounded(row_radius)
                .text_role(&ui.body)
                .text_color(if primary { text } else { secondary })
                .child(caption)
        };
        let not_now = h_flex()
            .id("welcome-not-now")
            .cursor_pointer()
            .rounded(row_radius)
            .hover(move |s| s.bg(hover))
            .child(label("Not now", false))
            .on_click(cx.listener(|this, _, window, cx| this.welcome_dismiss(window, cx)));
        let sign_in = h_flex()
            .id("welcome-sign-in")
            .cursor_pointer()
            .rounded(row_radius)
            .bg(button)
            .border_1()
            .border_color(accent)
            .child(label(if waiting { "Start over" } else { "Sign in" }, true))
            .on_click(cx.listener(|this, _, window, cx| this.welcome_submit(window, cx)));

        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("welcome-scrim")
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
                                .id("welcome-dialog")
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
                                .key_context("Welcome")
                                .child(
                                    div()
                                        .text_role(&ui.heading)
                                        .font_weight(ui.heading.strong())
                                        .text_color(text)
                                        .child(TITLE),
                                )
                                .child(div().text_role(&ui.body).text_color(secondary).child(INTRO))
                                .child(Input::new(&input))
                                .when_some(status, |dialog, (status, colour)| {
                                    dialog.child(
                                        div()
                                            .text_role(&ui.caption)
                                            .text_color(colour)
                                            .child(status),
                                    )
                                })
                                .child(
                                    h_flex()
                                        .pt_2()
                                        .gap_2()
                                        .justify_end()
                                        .child(not_now)
                                        .child(sign_in),
                                ),
                        ),
                ),
        )
    }
}
