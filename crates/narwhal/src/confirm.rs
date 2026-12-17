//! A small modal question over a window: a title, a sentence or two, and a
//! row of buttons. Esc and a click on the scrim answer nothing (`None`);
//! Enter presses the button with focus, the first one to begin with; Tab,
//! Shift+Tab and the left and right arrows move between the buttons. A link
//! under the text (Tab reaches it) opens in the browser and answers nothing.

use std::rc::Rc;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::theme::{ActiveTokens as _, TextRole as _};

const WIDTH: f32 = 440.;

/// Called with the button's index, or `None` when the question was put off.
type Answer = Rc<dyn Fn(Option<usize>, &mut Window, &mut App)>;

pub(crate) struct Confirm {
    title: SharedString,
    /// One paragraph each.
    text: Vec<SharedString>,
    /// The caption, whether it destroys something, and its focus.
    buttons: Vec<(SharedString, bool, FocusHandle)>,
    /// The caption, the address, and its focus.
    link: Option<(SharedString, String, FocusHandle)>,
    focus: FocusHandle,
    answer: Answer,
}

impl Confirm {
    /// The first button is the safe one: it has focus when the dialog opens.
    pub(crate) fn new(
        title: impl Into<SharedString>,
        text: Vec<SharedString>,
        buttons: &[(&'static str, bool)],
        answer: impl Fn(Option<usize>, &mut Window, &mut App) + 'static,
        cx: &mut App,
    ) -> Self {
        Self {
            title: title.into(),
            text,
            buttons: buttons
                .iter()
                .map(|(caption, danger)| {
                    let focus = cx.focus_handle().tab_stop(true);
                    ((*caption).into(), *danger, focus)
                })
                .collect(),
            link: None,
            focus: cx.focus_handle(),
            answer: Rc::new(answer),
        }
    }

    pub(crate) fn with_link(
        mut self,
        caption: impl Into<SharedString>,
        url: String,
        cx: &mut App,
    ) -> Self {
        self.link = Some((caption.into(), url, cx.focus_handle().tab_stop(true)));
        self
    }

    /// Change what it says, keeping the buttons and their focus.
    pub(crate) fn set_text(&mut self, text: Vec<SharedString>) {
        self.text = text;
    }

    /// Keep the keyboard in the dialog: call while rendering its window.
    pub(crate) fn hold_focus(&self, window: &mut Window, cx: &mut App) {
        if !self.focus.contains_focused(window, cx)
            && let Some((_, _, first)) = self.buttons.first()
        {
            first.focus(window, cx);
        }
    }

    /// Esc, where `dismiss` is bound to it: the window's own command then
    /// gets the key before the dialog does. Answers once the caller is done,
    /// since the answer updates the same view.
    pub(crate) fn put_off(&self, window: &mut Window, cx: &mut App) {
        let answer = self.answer.clone();
        window.defer(cx, move |window, cx| answer(None, window, cx));
    }

    pub(crate) fn render(&self, window: &Window, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let c = t.colors.clone();
        let ui = t.typography.ui.clone();
        let (radius, button_radius) = (t.shape.radius_lg, t.shape.radius_sm);

        let buttons = self
            .buttons
            .iter()
            .enumerate()
            .map(|(ix, (caption, danger, focus))| {
                let answer = self.answer.clone();
                let ring = if focus.is_focused(window) {
                    c.border.focus
                } else if *danger {
                    c.status.critical
                } else {
                    transparent_black()
                };
                let (hover, text) = (
                    c.state.hover,
                    if *danger {
                        c.status.critical
                    } else {
                        c.text.primary
                    },
                );
                h_flex()
                    .track_focus(focus)
                    .id(("confirm-button", ix))
                    .role(Role::Button)
                    .aria_label(caption.clone())
                    .h(px(32.))
                    .px_3()
                    .items_center()
                    .rounded(button_radius)
                    .border_1()
                    .border_color(ring)
                    .bg(c.surface.muted)
                    .text_role(&ui.body)
                    .text_color(text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(caption.clone())
                    .on_click(move |_, window, cx| answer(Some(ix), window, cx))
            })
            .collect::<Vec<_>>();

        let handles: Vec<FocusHandle> = self.buttons.iter().map(|b| b.2.clone()).collect();
        let answer = self.answer.clone();
        let link = self.link.as_ref().map(|(_, _, focus)| focus.clone());
        let keys = move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            let m = event.keystroke.modifiers;
            if m.control || m.alt || m.platform || m.function {
                return;
            }
            let at = handles
                .iter()
                .position(|h| h.is_focused(window))
                .unwrap_or(0);
            let step = |by: usize| &handles[(at + by) % handles.len()];
            match event.keystroke.key.as_str() {
                "escape" => answer(None, window, cx),
                // gpui turns Enter on the focused link into its click.
                "enter" if link.as_ref().is_some_and(|l| l.is_focused(window)) => {}
                "enter" => answer(Some(at), window, cx),
                "left" => step(handles.len() - 1).focus(window, cx),
                "right" => step(1).focus(window, cx),
                _ => return,
            }
            window.refresh();
            cx.stop_propagation();
        };
        let later = self.answer.clone();

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("confirm-scrim")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(c.surface.scrim)
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        later(None, window, cx)
                    }),
            )
            .child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .child(
                        v_flex()
                            .track_focus(&self.focus)
                            .id("confirm")
                            .role(Role::Dialog)
                            .aria_label(self.title.clone())
                            .aria_description(
                                self.text
                                    .iter()
                                    .map(|text| text.as_ref())
                                    .collect::<Vec<&str>>()
                                    .join(" "),
                            )
                            .occlude()
                            .w(px(WIDTH))
                            .max_w_full()
                            .mx_4()
                            .p_5()
                            .gap_3()
                            .rounded(radius)
                            .bg(c.surface.raised)
                            .border_1()
                            .border_color(c.border.default)
                            .shadow_lg()
                            .key_context("Confirm")
                            .on_key_down(keys)
                            .child(
                                div()
                                    .text_role(&ui.heading)
                                    .font_weight(ui.heading.strong())
                                    .text_color(c.text.primary)
                                    .child(self.title.clone()),
                            )
                            .children(self.text.iter().map(|text| {
                                div()
                                    .text_role(&ui.body)
                                    .text_color(c.text.secondary)
                                    .child(text.clone())
                            }))
                            .children(self.link.clone().map(|(caption, url, focus)| {
                                let ring = if focus.is_focused(window) {
                                    c.border.focus
                                } else {
                                    transparent_black()
                                };
                                h_flex().child(
                                    div()
                                        .track_focus(&focus)
                                        .id("confirm-link")
                                        .role(Role::Link)
                                        .aria_label(caption.clone())
                                        // The ring's room, without moving the text in.
                                        .mx(px(-5.))
                                        .px_1()
                                        .rounded(button_radius)
                                        .border_1()
                                        .border_color(ring)
                                        .text_role(&ui.body)
                                        .text_color(c.text.link)
                                        .underline()
                                        .cursor_pointer()
                                        .child(caption)
                                        .on_click(move |_, _, cx| cx.open_url(&url)),
                                )
                            }))
                            .child(h_flex().pt_2().gap_2().justify_end().children(buttons))
                            .focus_trap("confirm-trap", &self.focus),
                    ),
            )
            .into_any_element()
    }
}
