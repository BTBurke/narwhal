//! The problem dialog: a modal over the window asking the user to send a
//! report (`docs/reports.md`).
//!
//! Its state, sentences and report building are [`crate::problems`], which has
//! no gpui; this file draws them and handles the three buttons. It is keyboard
//! driven like the rest of the app: Enter sends, Esc closes ("Not now"), and
//! the buttons take the mouse. One dialog at a time; faults arriving while it
//! is open join the report being built.

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use tracing::warn;

use crate::problems;
use crate::shell::{Pane, Shell};
use crate::theme::{ActiveTokens as _, TextRole as _};

const WIDTH: f32 = 480.;

/// The dialog's title, the same for every fault.
pub const TITLE: &str = "Narwhal hit a problem";

impl Shell {
    /// A fault from the sync worker: open the dialog for a kind not shown yet,
    /// or join the open report.
    pub(crate) fn fault(&mut self, fault: mailsync::Fault, cx: &mut Context<Self>) {
        if self.problems.on_fault(&fault, mailsync::report::now()) {
            // The dialog is on top and takes the keys: no menu or palette over
            // it.
            self.settings_open = false;
            self.palette_mode = None;
            self.empty_trash = None;
        }
        cx.notify();
    }

    /// "Send report": build the report, write it beside the account's mail,
    /// then send it with the account's session. A send that fails keeps the
    /// file for the next successful sync.
    pub(crate) fn send_problem_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, path, json)) = self.build_problem_report() else {
            self.dismiss_problem(window, cx);
            return;
        };
        let short: String = id.chars().take(8).collect();
        let Some(account) = &self.account else {
            // No account, so no session to send with: keep the file.
            self.problems.sent();
            self.return_focus(window, cx);
            self.notify_user(
                "Report saved; Narwhal will send it when it can reach the server.",
                cx,
            );
            return;
        };
        let sent = account.send_report(json);
        self.problems.sent();
        self.return_focus(window, cx);
        self.notify_user("Sending the report…", cx);
        cx.spawn(async move |this, cx| {
            let result = sent
                .await
                .unwrap_or_else(|_| Err("the report stopped".to_owned()));
            this.update(cx, |this, cx| match result {
                Ok(server_id) => {
                    let _ = std::fs::remove_file(&path);
                    let id: String = if server_id.is_empty() {
                        short
                    } else {
                        server_id.chars().take(8).collect()
                    };
                    this.notify_user(format!("Report sent (id {id}). Thank you."), cx);
                }
                Err(reason) => {
                    warn!(reason = %reason, "the report is saved for the next sync");
                    this.notify_user(
                        "Report saved; Narwhal will send it when it can reach the server.",
                        cx,
                    );
                }
            })
            .ok();
        })
        .detach();
    }

    /// "Show report": write the report and open the file.
    pub(crate) fn show_problem_report(&mut self, cx: &mut Context<Self>) {
        let Some((_id, path, _json)) = self.build_problem_report() else {
            return;
        };
        cx.open_url(&format!("file://{}", path.display()));
    }

    /// "Not now" (and Esc): close the dialog. Nothing is written or sent.
    pub(crate) fn dismiss_problem(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.problems.dismiss();
        self.return_focus(window, cx);
    }

    /// The palette's "Send a report…": the same dialog with no new fault.
    pub(crate) fn open_problem_dialog(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.empty_trash = None;
        self.problems.open_manual();
        cx.notify();
    }

    /// Send the reports a failed send left on disk, once per successful sync,
    /// quietly.
    pub(crate) fn flush_reports(&mut self, cx: &mut Context<Self>) {
        if self.reports_flushing {
            return;
        }
        let Some(account) = &self.account else {
            return;
        };
        let Some(dir) = problems::reports_dir() else {
            return;
        };
        if mailsync::report::queued_reports(&dir).is_empty() {
            return;
        }
        self.reports_flushing = true;
        let sending = account.flush_reports();
        cx.spawn(async move |this, cx| {
            let result = sending
                .await
                .unwrap_or_else(|_| Err("the reports stopped".to_owned()));
            this.update(cx, |this, _| {
                this.reports_flushing = false;
                if let Err(reason) = result {
                    // Offline is normal; the next sync tries again.
                    tracing::debug!(reason = %reason, "queued reports wait for the server");
                }
            })
            .ok();
        })
        .detach();
    }

    /// Build the open dialog's report and write it to the reports directory.
    fn build_problem_report(&self) -> Option<(String, std::path::PathBuf, String)> {
        let data = self.account.as_ref().map(|account| account.report_data());
        let report = self.problems.report(data.as_ref(), problems::log_tail())?;
        let id = report.report_id.clone();
        let json = report.json();
        let dir = problems::reports_dir()?;
        match mailsync::report::write_report(&dir, &id, &json) {
            Ok(path) => Some((id, path, json)),
            Err(error) => {
                warn!(error = %error, "the report could not be written");
                None
            }
        }
    }

    /// Focus back where a key press goes next; the list, as the palette does.
    fn return_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pane_focus(Pane::List).focus(window, cx);
        cx.notify();
    }

    /// Enter sends, Esc closes; other keys fall through.
    fn problem_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" => self.send_problem_report(window, cx),
            "escape" => self.dismiss_problem(window, cx),
            _ => {}
        }
    }

    /// The modal and its scrim; `None` while it is closed.
    pub(crate) fn render_problem_dialog(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.problems.is_open() {
            return None;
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

        let sentence = self.problems.sentence();
        let ask = problems::ASK;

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
            .id("problem-not-now")
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(label("Not now", false))
            .on_click(cx.listener(|this, _, window, cx| this.dismiss_problem(window, cx)));
        let show = h_flex()
            .id("problem-show")
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(label("Show report", false))
            .on_click(cx.listener(|this, _, _window, cx| this.show_problem_report(cx)));
        let send = h_flex()
            .id("problem-send")
            .cursor_pointer()
            .rounded(row_radius)
            .bg(button)
            .border_1()
            .border_color(accent)
            .child(label("Send report", true))
            .on_click(cx.listener(|this, _, window, cx| this.send_problem_report(window, cx)));

        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("problem-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(scrim)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.dismiss_problem(window, cx)),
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
                                .id("problem-dialog")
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
                                .track_focus(&self.problem_focus)
                                .key_context("Problem")
                                .on_key_down(cx.listener(Self::problem_key))
                                .child(
                                    div()
                                        .text_role(&ui.heading)
                                        .font_weight(ui.heading.strong())
                                        .text_color(text)
                                        .child(TITLE),
                                )
                                .child(div().text_role(&ui.body).text_color(text).child(sentence))
                                .child(div().text_role(&ui.body).text_color(secondary).child(ask))
                                .child(
                                    h_flex()
                                        .pt_2()
                                        .gap_2()
                                        .justify_end()
                                        .child(not_now)
                                        .child(show)
                                        .child(send),
                                ),
                        ),
                ),
        )
    }
}
