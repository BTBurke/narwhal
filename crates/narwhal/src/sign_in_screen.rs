//! The sign-in screen: with a sign-in server and nobody signed in, the whole
//! window is the way in, and nothing of the mailbox shows.
//!
//! It is one screen for every step (`docs/signing-in.md`): the handle, the
//! wait for the browser, the lookup, "Add your comail mailbox?" and what went
//! wrong. The words sit in the sky, the box and its button just above the
//! water, the small print in the water; behind them `sign_in_scene.rs` draws
//! the narwhal, which acts each step out.
//!
//! The handle starts the same flow as the palette's "Sign in…" (browser,
//! loopback, a new attempt cancels one still waiting). A failure takes the
//! line over the box, so the user can fix the handle and try again. "Not now"
//! (Esc) closes the screen; the title bar's "Sign in" button brings it back,
//! and so does a sign-out.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, window_paddings};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use signin::Progress;

use crate::account_dialog::{Action, DialogButton, Onboarding, PrimaryButton, sentence};
use crate::assets::SIGN_IN_WORDMARK;
use crate::band::Band;
use crate::shell::{Pane, Shell};
use crate::sign_in_scene::{self, Layout, Pose, Scene};
use crate::theme::color::alpha;
use crate::theme::{ActiveTokens as _, TextRole as _};

/// The wordmark, width over height.
const WORDMARK_ASPECT: f32 = 773. / 151.18;

/// What outlives a step while the screen is up.
pub(crate) struct SignInScreen {
    handle: Entity<InputState>,
    scene: Scene,
    /// Holds the keys in a step with no box to type in.
    focus: FocusHandle,
    primary: FocusHandle,
    secondary: FocusHandle,
    _enter: Subscription,
}

/// What the screen shows now.
struct Step {
    headline: SharedString,
    line: SharedString,
    /// Replaces the line: it is about the box right below.
    error: Option<SharedString>,
    /// The box, and what it is for, to a screen reader.
    field: Option<(Entity<InputState>, &'static str)>,
    primary: Option<PrimaryButton>,
    /// In the water.
    note: Option<&'static str>,
    secondary: Option<DialogButton>,
    pose: Pose,
    /// Something is running that ends by itself soon.
    busy: bool,
}

impl Shell {
    /// Whether the handle step belongs on screen: a sign-in server, nobody
    /// signed in, no sign-out still running, and not closed with "Not now".
    pub(crate) fn welcome_wanted(&self) -> bool {
        self.comail.is_some()
            && self.account.is_none()
            && self.onboarding.is_none()
            && !self.account_busy
            && !self.welcome_dismissed
    }

    /// Whether the screen is up, at any step. It also stays while a
    /// cancelled sign-in is being forgotten, rather than show an empty
    /// mailbox for a moment.
    fn sign_in_screen_wanted(&self) -> bool {
        self.welcome_wanted()
            || matches!(&self.onboarding, Some(step) if !matches!(step, Onboarding::Unavailable { .. } | Onboarding::SignInAgain { .. }))
            || (self.sign_in.is_some() && self.account_busy && self.account.is_none())
    }

    /// Whether the user is in the middle of signing in: typing a handle, or
    /// waiting for the browser.
    pub(crate) fn signing_in(&self, cx: &App) -> bool {
        let typed = |screen: &SignInScreen| !screen.handle.read(cx).value().is_empty();
        self.sign_in_cancel.is_some() || self.sign_in.as_ref().is_some_and(typed)
    }

    /// The title bar's "Sign in" button: the screen again, until someone
    /// signs in.
    pub(crate) fn open_welcome(&mut self, cx: &mut Context<Self>) {
        self.welcome_dismissed = false;
        self.settings_open = false;
        self.palette_mode = None;
        cx.notify();
    }

    /// Start signing in with the handle in the box. A handle the flow
    /// refuses (an empty one) shows over the box.
    fn welcome_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(screen) = &self.sign_in else {
            return;
        };
        let input = screen.handle.clone();
        let handle = input.read(cx).value().to_string();
        self.welcome_error = None;
        if let Err(reason) = self.sign_in(&handle, cx) {
            // The palette's reasons are lower case; here it's a sentence.
            self.welcome_error = Some(sentence(&reason.to_string()).into());
        }
        // Keep typing in the box: a mistyped handle is fixed in place.
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// "Not now" and Esc (the `dismiss` command, after the palette and the
    /// problem dialog): close it for this run. A sign-in already waiting for
    /// the browser carries on.
    pub(crate) fn welcome_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.welcome_dismissed = true;
        self.sign_in = None;
        self.pane_focus(Pane::List).focus(window, cx);
        cx.notify();
    }

    /// The words, box and buttons of the step sign-in is at.
    fn sign_in_step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Step> {
        if !matches!(self.onboarding, Some(Onboarding::Found { .. })) {
            self.address_box = None;
        }
        let Some(onboarding) = &self.onboarding else {
            let handle = self.sign_in.as_ref()?.handle.clone();
            // While the browser is open: say so; the button starts over.
            let waiting = self.sign_in_cancel.is_some();
            let submit: Action = |this, window, cx| this.welcome_submit(window, cx);
            // Before the browser opens there are a few seconds of network:
            // say what is happening, in plain words.
            let (headline, line, caption, busy): (&str, SharedString, &str, bool) = if waiting {
                match &self.sign_in_progress {
                    Some(Progress::WaitingForBrowser) => (
                        "Finish in your browser",
                        "Waiting for you to approve the sign-in there…".into(),
                        "Start over",
                        false,
                    ),
                    step => (
                        "Signing you in",
                        progress_line(step.as_ref()),
                        "Start over",
                        true,
                    ),
                }
            } else {
                (
                    "You’ve got mail",
                    "Sign in with your Atmosphere account".into(),
                    "Sign in",
                    false,
                )
            };
            return Some(Step {
                headline: headline.into(),
                line,
                error: self.welcome_error.clone(),
                field: Some((handle, "Your Atmosphere handle")),
                primary: Some(("welcome-sign-in", caption, Some(submit))),
                note: Some("Your browser opens to finish signing in. We never see your password."),
                secondary: Some(("welcome-not-now", "Not now", |this, window, cx| {
                    this.welcome_dismiss(window, cx)
                })),
                pose: if busy { Pose::LOOKING } else { Pose::WAITING },
                busy,
            });
        };
        let copy = onboarding.copy();
        let (pose, busy, found) = match onboarding {
            Onboarding::Looking { .. } => (Pose::LOOKING, true, false),
            Onboarding::Found { .. } => (Pose::FOUND, false, true),
            Onboarding::Failed { .. } => (Pose::WAITING, false, false),
            Onboarding::Missing { .. }
            | Onboarding::Unavailable { .. }
            | Onboarding::SignInAgain { .. } => (Pose::NO_MAIL, false, false),
        };
        let field = found.then(|| {
            (
                self.address_input(window, cx),
                "Your email address (optional)",
            )
        });
        Some(Step {
            headline: copy.title.into(),
            line: copy.body.into(),
            error: self.onboarding_error.clone(),
            field,
            primary: copy.primary,
            note: found.then_some(
                "Optional: leave it empty and Narwhal guesses your address from your mail.",
            ),
            secondary: copy.secondary,
            pose,
            busy,
        })
    }

    /// The screen, title bar included; `None` when it doesn't belong.
    /// The problem dialog and the palette go over it and keep the keys.
    pub(crate) fn render_sign_in_screen(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.sign_in_screen_wanted() {
            self.sign_in = None;
            return None;
        }
        if self.sign_in.is_none() {
            let handle = cx.new(|cx| InputState::new(window, cx).placeholder("alice.bsky.social"));
            let _enter = cx.subscribe_in(&handle, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.welcome_submit(window, cx);
                }
            });
            self.sign_in = Some(SignInScreen {
                handle,
                scene: Scene::new(),
                focus: cx.focus_handle(),
                primary: cx.focus_handle().tab_stop(true),
                secondary: cx.focus_handle().tab_stop(true),
                _enter,
            });
        }
        let step = self.sign_in_step(window, cx)?;
        let covered =
            self.problems.is_open() || self.palette_mode.is_some() || self.modal().is_some();
        let screen = self.sign_in.as_mut()?;
        let (primary_focus, secondary_focus) = (screen.primary.clone(), screen.secondary.clone());
        let root_focus = screen.focus.clone();

        // The keys start in the box, else on the way forward.
        let in_field = step
            .field
            .as_ref()
            .is_some_and(|(input, _)| input.read(cx).focus_handle(cx).contains_focused(window, cx));
        let on_button = (step.primary.is_some() && primary_focus.is_focused(window))
            || (step.secondary.is_some() && secondary_focus.is_focused(window));
        if !covered && !in_field && !on_button {
            match (&step.field, &step.primary) {
                (Some((input, _)), _) => {
                    let input = input.clone();
                    input.update(cx, |input, cx| input.focus(window, cx));
                }
                (None, Some((_, _, Some(_)))) => primary_focus.focus(window, cx),
                _ => root_focus.focus(window, cx),
            }
        }

        let t = cx.tokens();
        let c = t.components.sign_in.clone();
        let ui = t.typography.ui.clone();
        let display = t.typography.fonts.display.clone();
        // The user's text scale: body text is the theme's base size times it.
        let text_scale = ui.body.size / t.typography.base_size;
        let radius = t.shape.radius_lg;
        let small_radius = t.shape.radius_sm;

        let frame = window_paddings(window);
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width - frame.left - frame.right);
        let height = f32::from(viewport.height - frame.top - frame.bottom);
        let bar = f32::from(t.density.title_bar_height);

        // Sizes first, to know how much sky the words need.
        let draft = Layout::new(width, height, 0.);
        let scale = draft.scale;
        let column = draft.column.1;
        // Fredoka Bold runs about 0.56 em a letter.
        let letters = step.headline.chars().count() as f32;
        let headline = (84. * scale * text_scale)
            .min(column / (letters * 0.56))
            .max(26.);
        let line = (23. * scale).clamp(15., 26.) * text_scale;
        let field_height = (80. * scale).clamp(48., 92.) * text_scale.max(1.);
        let said = step.error.as_ref().unwrap_or(&step.line);
        let rows = (said.chars().count() as f32 * line * 0.5 / column).ceil();
        let has_row = step.field.is_some() || step.primary.is_some();
        let gap = 34. * scale;
        let words = headline * 1.1
            + 10. * scale
            + rows * line * 1.4
            + if has_row {
                26. * scale + field_height
            } else {
                0.
            }
            + gap;
        // The wordmark, under the window's own controls on a big window and
        // beside them on a small one.
        let mark = (46. * scale).max(26.);
        let mark_top = (44. * scale).max((bar - mark) / 2.);
        let layout = Layout::new(width, height, mark_top + mark + 14. + words);

        let frame = self
            .sign_in
            .as_mut()?
            .scene
            .frame(step.pose, step.busy, window, cx);
        let scene = sign_in_scene::render(layout, frame, &c);

        let (sky_text, line_color) = match &step.error {
            Some(_) => (c.sky_text, c.error),
            None => (c.sky_text, c.sky_secondary_text),
        };
        let has_field = step.field.is_some();
        let usable = matches!(step.primary, Some((_, _, Some(_))));
        let button = step.primary.map(|(id, caption, action)| {
            let focused = primary_focus.is_focused(window);
            let enabled = action.is_some();
            h_flex()
                .id(id)
                .role(Role::Button)
                .aria_label(caption)
                .h_full()
                .flex_none()
                .px(px(34. * scale))
                .items_center()
                .justify_center()
                .text_size(px(line))
                .font_weight(FontWeight::SEMIBOLD)
                .child(caption)
                // Inside the row's rounded border.
                .rounded_r(radius - px(2.))
                .when(!has_field, |button| button.rounded_l(radius - px(2.)))
                .map(|button| {
                    if enabled {
                        button
                            .track_focus(&primary_focus)
                            .bg(if focused { c.button_hover } else { c.button })
                            .text_color(c.button_text)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.button_hover))
                    } else {
                        // Not built yet: shown, so the way forward is visible.
                        button.text_color(c.sky_secondary_text)
                    }
                })
                .when(focused && has_field, |button| {
                    button.child(
                        div()
                            .absolute()
                            .inset_1()
                            .rounded(small_radius)
                            .border_2()
                            .border_color(c.focus),
                    )
                })
                .when_some(action, |button, action| {
                    button
                        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
                })
        });
        let alone_focused = !has_field && primary_focus.is_focused(window);
        let row_border = if alone_focused {
            c.focus
        } else if has_field || usable {
            c.field_border
        } else {
            alpha(c.field_border, 0.35)
        };
        let row = has_row.then(|| {
            h_flex()
                .mt(px(26. * scale))
                .h(px(field_height))
                .overflow_hidden()
                .rounded(radius)
                .border_2()
                .border_color(row_border)
                .map(|row| {
                    if has_field {
                        row.w_full().bg(c.field)
                    } else {
                        row.self_start()
                    }
                })
                .children(step.field.map(|(input, label)| {
                    div().flex_1().min_w_0().px(px(22. * scale)).child(
                        Input::new(&input)
                            .aria_label(label)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .text_size(px(line))
                            .line_height(px(line * 1.4)),
                    )
                }))
                .children(button)
        });
        let words = v_flex()
            .id("sign-in-words")
            .absolute()
            .left(px(layout.column.0))
            .w(px(layout.column.1))
            .bottom(px(height - layout.water + gap))
            .child(
                div()
                    .id("sign-in-headline")
                    .role(Role::Heading)
                    .aria_label(step.headline.clone())
                    .font_family(display)
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(headline))
                    .line_height(px(headline * 1.1))
                    .text_color(sky_text)
                    .child(step.headline),
            )
            .child(
                div()
                    .id("sign-in-line")
                    .mt(px(10. * scale))
                    .text_size(px(line))
                    .line_height(px(line * 1.4))
                    .text_color(line_color)
                    .child(step.error.unwrap_or(step.line)),
            )
            .children(row);

        // The small print stays in the water: with big text in a small window
        // it shrinks to fit between the waves and the way out.
        let small_bottom = 44. * scale;
        let small_width = width * if layout.narrow { 0.5 } else { 0.42 };
        let mut note_size = f32::from(ui.heading.size);
        let letters = step.note.map_or(0, |note| note.chars().count()) as f32;
        let room = height - layout.water - small_bottom - 32. - 8. - 20. * scale;
        while note_size > 12.
            && (letters * note_size * 0.52 / small_width).ceil() * note_size * 1.4 > room
        {
            note_size -= 1.;
        }

        let small = v_flex()
            .absolute()
            .bottom(px(small_bottom))
            .gap_2()
            .map(|small| {
                if layout.narrow {
                    // Beside the narwhal.
                    small.left(px(layout.column.0)).w(px(small_width))
                } else {
                    small
                        .right(px(64. * scale))
                        .max_w(px(small_width))
                        .items_end()
                }
            })
            .children(step.note.map(|note| {
                div()
                    .text_size(px(note_size))
                    .line_height(px(note_size * 1.4))
                    .text_color(c.sea_text)
                    .when(!layout.narrow, |note| note.text_right())
                    .child(note)
            }))
            .children(step.secondary.map(|(id, caption, action)| {
                h_flex()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(caption)
                    .track_focus(&secondary_focus)
                    .self_start()
                    .when(!layout.narrow, |button| button.self_end())
                    .h(px(32.))
                    .px_2()
                    .mx(px(-10.))
                    .items_center()
                    .rounded(small_radius)
                    .border_2()
                    .border_color(if secondary_focus.is_focused(window) {
                        c.focus
                    } else {
                        transparent_black()
                    })
                    .text_role(&ui.heading)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.sea_text)
                    .underline()
                    .cursor_pointer()
                    .hover(|s| s.text_color(c.foam))
                    .child(caption)
                    .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
            }));

        let wordmark = svg()
            .path(SIGN_IN_WORDMARK)
            .absolute()
            .left(px(if cfg!(target_os = "macos") && mark_top < 40. {
                // Clear of the traffic lights.
                92.
            } else {
                (48. * scale).max(32.)
            }))
            .top(px(mark_top))
            .w(px(mark * WORDMARK_ASPECT))
            .h(px(mark))
            .text_color(c.sky_text);

        Some(
            div()
                .id("sign-in")
                .role(Role::Main)
                .aria_label("Sign in to Narwhal")
                .track_focus(&root_focus)
                .key_context("Welcome")
                .relative()
                .size_full()
                .overflow_hidden()
                .child(scene)
                .child(wordmark)
                .child(words)
                .child(small)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .child(Band::new().overlay(c.sky_text)),
                )
                .into_any_element(),
        )
    }

    /// Debug builds: open at the step named by `NARWHAL_SIGN_IN_PREVIEW`
    /// (looking, found, missing, failed, error), to look at it without an
    /// account. The buttons are real, so use a throwaway data directory.
    #[cfg(debug_assertions)]
    pub(crate) fn preview_sign_in(&mut self) {
        let Ok(step) = std::env::var("NARWHAL_SIGN_IN_PREVIEW") else {
            return;
        };
        let signed = signin::SignedIn {
            did: "did:plc:preview".into(),
            pds: String::new(),
        };
        self.onboarding = match step.as_str() {
            "looking" => Some(Onboarding::Looking { signed }),
            "found" => Some(Onboarding::Found {
                signed,
                space: String::new(),
            }),
            "missing" => Some(Onboarding::Missing {
                signed,
                kind: mailsync::fault::unavailable::SPACE_NOT_FOUND,
            }),
            "failed" => Some(Onboarding::Failed {
                signed,
                reason: "the server didn’t answer".into(),
            }),
            "error" => {
                self.welcome_error =
                    Some("Sign-in failed: no account has the handle alise.bsky.social".into());
                None
            }
            _ => None,
        };
    }
}

/// What the sign-in screen says while a sign-in is on its way to the browser.
pub(crate) fn progress_line(step: Option<&Progress>) -> SharedString {
    match step {
        Some(Progress::SettingUp) => "Getting this computer ready…".into(),
        None | Some(Progress::FindingAccount) => "Looking up your account…".into(),
        Some(Progress::Contacting) => "Contacting your account host…".into(),
        Some(Progress::OpeningBrowser { host }) if !host.is_empty() => {
            format!("Sending you to {host} to sign in…").into()
        }
        Some(Progress::OpeningBrowser { .. }) => {
            "Sending you to your account host to sign in…".into()
        }
        Some(Progress::Finishing) => "Finishing up…".into(),
        Some(_) => "Signing you in…".into(),
    }
}
