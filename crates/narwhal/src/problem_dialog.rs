//! The report dialog: a modal over the window for an error report or
//! feedback (`docs/reports.md`).
//!
//! Its state, sentences and report building are [`crate::problems`], which has
//! no gpui; this file draws them and handles the buttons. It is keyboard
//! driven like the rest of the app: the text box takes the keys, Enter is a
//! new line, Ctrl+Enter (Cmd+Enter on macOS) sends, Tab moves to the log box,
//! Esc or the × in the corner closes it, and the buttons take the mouse. One dialog at a
//! time; faults arriving while it is open join the report being built.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{
    Enter, Escape, IndentInline, OutdentInline, Textarea, TextareaState,
};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mailsync::ReportType;
use tracing::warn;

use crate::problems;
use crate::shell::{Pane, Shell};
use crate::theme::{ActiveTokens as _, TextRole as _};

const WIDTH: f32 = 520.;
const TEXT_HEIGHT: f32 = 140.;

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

    /// "Send": build the report, write it to the reports directory, then send
    /// it to the install service. A send that fails keeps the file for the
    /// next successful sync.
    pub(crate) fn send_problem_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.problem_text(cx);
        if !self.problems.can_send(&message) {
            self.notify_user("Write something first: feedback can't go empty.", cx);
            return;
        }
        let Some((id, path, json)) = self.build_problem_report(&message) else {
            self.dismiss_problem(window, cx);
            return;
        };
        let short: String = id.chars().take(8).collect();
        let what = match self.problems.report_type() {
            ReportType::Error => "Report",
            ReportType::Feedback => "Feedback",
        };
        self.problems.sent();
        self.problem_message = None;
        self.return_focus(window, cx);
        let Some(config) = &self.comail else {
            // Synthetic mail: no service to send to. The file stays.
            self.notify_user(format!("{what} saved as {}.", path.display()), cx);
            return;
        };
        let sent = config.send_report(json);
        self.notify_user(format!("Sending the {}…", what.to_lowercase()), cx);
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
                    this.notify_user(format!("{what} sent (id {id}). Thank you."), cx);
                }
                Err(reason) => {
                    warn!(reason = %reason, "the report is saved for the next sync");
                    this.notify_user(
                        format!("{what} saved; Narwhal will send it when it can reach the server."),
                        cx,
                    );
                }
            })
            .ok();
        })
        .detach();
    }

    /// What the user typed in the open dialog.
    fn problem_text(&self, cx: &App) -> String {
        self.problem_message
            .as_ref()
            .map(|(_, text)| text.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// "Preview report": write the report and open the file.
    pub(crate) fn show_problem_report(&mut self, cx: &mut Context<Self>) {
        let message = self.problem_text(cx);
        let Some((_id, path, _json)) = self.build_problem_report(&message) else {
            return;
        };
        cx.open_url(&format!("file://{}", path.display()));
    }

    /// The × (and Esc): close the dialog. Nothing is written or sent.
    pub(crate) fn dismiss_problem(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.problems.dismiss();
        self.problem_message = None;
        self.return_focus(window, cx);
    }

    /// The palette's "Send an error report…" and "Send feedback…": the same
    /// dialog with no new fault.
    pub(crate) fn open_problem_dialog(&mut self, report_type: ReportType, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.empty_trash = None;
        self.problems.open_manual(report_type);
        cx.notify();
    }

    /// The open dialog's text box, made when it opens and again when it
    /// switches type (keeping the text), and focused while nothing in the
    /// dialog is. Called from render, which has the window.
    pub(crate) fn hold_problem_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.problems.is_open() {
            return;
        }
        let report_type = self.problems.report_type();
        if self
            .problem_message
            .as_ref()
            .is_none_or(|(made_for, _)| *made_for != report_type)
        {
            let kept = self.problem_text(cx);
            let placeholder = self.problems.placeholder();
            let text = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder));
            text.update(cx, |text, cx| text.set_value(kept, window, cx));
            self.problem_message = Some((report_type, text));
        }
        if !self.problem_focus.contains_focused(window, cx)
            && let Some((_, text)) = &self.problem_message
        {
            text.update(cx, |text, cx| text.focus(window, cx));
        }
    }

    /// Send the reports a failed send left on disk, once per successful sync,
    /// quietly.
    pub(crate) fn flush_reports(&mut self, cx: &mut Context<Self>) {
        if self.reports_flushing {
            return;
        }
        let Some(config) = &self.comail else {
            return;
        };
        let Some(dir) = problems::reports_dir() else {
            return;
        };
        if mailsync::report::queued_reports(&dir).is_empty() {
            return;
        }
        self.reports_flushing = true;
        let sending = config.flush_reports();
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
    fn build_problem_report(&self, message: &str) -> Option<(String, std::path::PathBuf, String)> {
        let data = self.account.as_ref().map(|account| account.report_data());
        let from = self
            .account
            .as_ref()
            .map(|account| account.report_sender())
            .unwrap_or_default();
        let report = self
            .problems
            .report(data.as_ref(), problems::log_tail, from, message)?;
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

    /// Ctrl+Enter (Cmd+Enter) sends; a plain Enter is the text box's.
    fn problem_enter(&mut self, enter: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if enter.secondary {
            cx.stop_propagation();
            self.send_problem_report(window, cx);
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
        let text_box = self.problem_message.as_ref().map(|(_, text)| text.clone());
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

        let title = self.problems.title();
        let sentence = self.problems.sentence();
        let include_log = self.problems.include_log();
        let what_goes = problems::what_goes(include_log);
        let can_send = self.problems.can_send(&self.problem_text(cx));
        let send_caption = match self.problems.report_type() {
            ReportType::Error => "Send report",
            ReportType::Feedback => "Send feedback",
        };
        let send_keys = if cfg!(target_os = "macos") {
            "⌘↩"
        } else {
            "Ctrl+Enter"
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

        let close = Button::new("problem-close")
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .accessibility_label("Close")
            .tab_stop(false)
            .on_click(cx.listener(|this, _, window, cx| this.dismiss_problem(window, cx)));
        let show = h_flex()
            .id("problem-show")
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(label("Preview report", false))
            .on_click(cx.listener(|this, _, _window, cx| this.show_problem_report(cx)));
        let send = h_flex()
            .id("problem-send")
            .rounded(row_radius)
            .bg(button)
            .border_1()
            .border_color(accent)
            .when(can_send, |send| send.cursor_pointer())
            .when(!can_send, |send| send.opacity(0.5))
            .child(label(send_caption, true))
            .on_click(cx.listener(|this, _, window, cx| this.send_problem_report(window, cx)));
        let log_box = Checkbox::new("problem-include-log")
            .label("Include Narwhal's log")
            .checked(include_log)
            .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                this.problems.set_include_log(*checked);
                cx.notify();
            }));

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
                                .capture_action(cx.listener(Self::problem_enter))
                                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                                    cx.stop_propagation();
                                    this.dismiss_problem(window, cx);
                                }))
                                .child(
                                    h_flex()
                                        .items_start()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_role(&ui.heading)
                                                .font_weight(ui.heading.strong())
                                                .text_color(text)
                                                .child(title),
                                        )
                                        .child(close),
                                )
                                .child(div().text_role(&ui.body).text_color(text).child(sentence))
                                .children(text_box.map(|text_box| {
                                    div()
                                        .h(px(TEXT_HEIGHT))
                                        // Tab moves on to the log box, as in
                                        // every other field.
                                        .capture_action(cx.listener(
                                            |_, _: &IndentInline, window, cx| {
                                                window.focus_next(cx);
                                                cx.stop_propagation();
                                            },
                                        ))
                                        .capture_action(cx.listener(
                                            |_, _: &OutdentInline, window, cx| {
                                                window.focus_prev(cx);
                                                cx.stop_propagation();
                                            },
                                        ))
                                        .child(
                                            Textarea::new(&text_box)
                                                .aria_label("Your message")
                                                .h(relative(1.)),
                                        )
                                }))
                                .child(log_box)
                                .child(
                                    div()
                                        .text_role(&ui.caption)
                                        .text_color(secondary)
                                        .child(what_goes),
                                )
                                .child(
                                    h_flex()
                                        .pt_2()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_role(&ui.caption)
                                                .text_color(secondary)
                                                .child(format!("{send_keys} sends")),
                                        )
                                        .child(show)
                                        .child(send),
                                ),
                        ),
                ),
        )
    }
}
