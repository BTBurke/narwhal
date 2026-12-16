//! The empty-trash confirmation dialog: a modal over the window asking before
//! permanently deleting every message in Trash.
//!
//! It opens from the `empty-trash` command or the Trash bar's "Empty Trash"
//! button. Cancel is the default (Esc, and Enter unless the delete button has
//! focus); Tab, Shift+Tab and the left and right arrows move between the two
//! buttons, and Enter presses the one with focus. Confirming deletes whatever is in Trash at that moment through the
//! normal `permanent-delete` write path and says how many in the status bar.

use fixtures::MailStore;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::shell::{Pane, Shell};
use crate::shell_commands::{Flow, StepResult, trash_messages};
use crate::theme::{ActiveTokens as _, TextRole as _};

const WIDTH: f32 = 420.;

/// The dialog's title.
pub const TITLE: &str = "Empty Trash?";

/// How many messages the dialog would delete, or `None` when Trash is empty:
/// the command does nothing then (and the Trash bar's button is disabled).
pub(crate) fn empty_trash_count(store: &MailStore) -> Option<usize> {
    let count = trash_messages(store).len();
    (count > 0).then_some(count)
}

/// "These N messages will be permanently deleted. This can't be undone."
pub(crate) fn sentence(count: usize) -> String {
    match count {
        1 => "This 1 message will be permanently deleted. This can't be undone.".into(),
        n => format!("These {n} messages will be permanently deleted. This can't be undone."),
    }
}

impl Shell {
    /// The `empty-trash` command and the Trash bar's button: open the
    /// confirmation with Trash's count at this moment. An empty Trash does
    /// nothing.
    pub(crate) fn open_empty_trash(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> StepResult {
        let Some(count) = empty_trash_count(&self.store) else {
            return Ok(Flow::Continue);
        };
        self.settings_open = false;
        self.empty_trash = Some(count);
        self.empty_trash_cancel_focus.focus(window, cx);
        cx.notify();
        Ok(Flow::Continue)
    }

    /// Cancel, Esc, or a click on the scrim: close without deleting.
    pub(crate) fn dismiss_empty_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.empty_trash = None;
        self.pane_focus(Pane::List).focus(window, cx);
        cx.notify();
    }

    /// Esc cancels; Enter presses the button with focus (Cancel unless the
    /// delete button has it); ← and → switch buttons, as Tab and Shift+Tab do
    /// through the focus trap. Other keys fall through.
    fn empty_trash_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = event.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return;
        }
        let on_delete = self.empty_trash_delete_focus.is_focused(window);
        match event.keystroke.key.as_str() {
            "escape" => self.dismiss_empty_trash(window, cx),
            "enter" if on_delete => self.confirm_empty_trash(window, cx),
            "enter" => self.dismiss_empty_trash(window, cx),
            "left" | "right" => {
                if on_delete {
                    self.empty_trash_cancel_focus.focus(window, cx);
                } else {
                    self.empty_trash_delete_focus.focus(window, cx);
                }
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The modal and its scrim; `None` while it is closed.
    pub(crate) fn render_empty_trash_dialog(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let count = self.empty_trash?;
        // Cancel is the default: ringed whenever the delete button isn't.
        let on_delete = self.empty_trash_delete_focus.is_focused(window);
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
        let danger = t.colors.status.critical;
        let accent = t.colors.border.focus;

        let label = |caption: &'static str, colour: Hsla| {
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

        let cancel = h_flex()
            .track_focus(&self.empty_trash_cancel_focus)
            .id("empty-trash-cancel")
            .cursor_pointer()
            .rounded(row_radius)
            .border_1()
            .border_color(if on_delete {
                transparent_black()
            } else {
                accent
            })
            .hover(move |s| s.bg(hover))
            .child(label("Cancel", secondary))
            .on_click(cx.listener(|this, _, window, cx| this.dismiss_empty_trash(window, cx)));
        let delete = h_flex()
            .track_focus(&self.empty_trash_delete_focus)
            .id("empty-trash-delete")
            .tab_index(0)
            .cursor_pointer()
            .rounded(row_radius)
            .bg(button)
            .border_1()
            .border_color(danger)
            .hover(move |s| s.bg(hover))
            .focus(move |s| s.border_color(accent))
            .child(label("Delete permanently", danger))
            .on_click(cx.listener(|this, _, window, cx| this.confirm_empty_trash(window, cx)));

        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("empty-trash-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(scrim)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.dismiss_empty_trash(window, cx)),
                        ),
                )
                .child(
                    h_flex()
                        .absolute()
                        .inset_0()
                        .items_center()
                        .justify_center()
                        .child(
                            v_flex()
                                .track_focus(&self.empty_trash_focus)
                                .id("empty-trash-dialog")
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
                                .key_context("EmptyTrash")
                                .on_key_down(cx.listener(Self::empty_trash_key))
                                .child(
                                    div()
                                        .text_role(&ui.heading)
                                        .font_weight(ui.heading.strong())
                                        .text_color(text)
                                        .child(TITLE),
                                )
                                .child(
                                    div()
                                        .text_role(&ui.body)
                                        .text_color(secondary)
                                        .child(sentence(count)),
                                )
                                .child(
                                    h_flex()
                                        .pt_2()
                                        .gap_2()
                                        .justify_end()
                                        .child(cancel)
                                        .child(delete),
                                )
                                // Tab and Shift+Tab cycle the two buttons.
                                .focus_trap("empty-trash-trap", &self.empty_trash_focus),
                        ),
                ),
        )
    }
}
