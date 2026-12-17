//! A message in a window of its own: double-click a message, or open it
//! (`open-message`, Enter) when the window is too narrow for a reading pane.
//!
//! The window shares the main window's store and write path: its message
//! commands (archive, move, delete, read, star) run in the main window with
//! this message as their target, so they are queued and confirmed by sync
//! like any other change. The window closes when its message leaves the
//! folder it was opened from or is deleted, by a command here, one in the
//! main window, or sync, and by the platform's own close (its button or
//! shortcut). Esc never closes it: it closes the open picker, if any.
//! One window per message: opening it again raises it.
//!
//! The command palette, the folder picker and the theme list open here,
//! over this window. Other app-wide commands run in the main window. When
//! one leaves something there for the user (a dialog, the search box), the
//! main window is asked to come to the front and this window's bar says
//! "Continued in the main window": a compositor may refuse the raise
//! (Wayland does without an activation token), and then the notice is all
//! that shows. Folder, list and pane commands belong to the main window and
//! do nothing here.

use std::cell::Cell;

use fixtures::{MailStore, MailboxId, MessageId};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::command::{Command, CommandGroup, CommandState};
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use tracing::debug;

use crate::band::Band;
use crate::commands::{self, Cmd, Run, Step};
use crate::keymap::Keymap;
use crate::reader::{ReaderState, ToolbarContext, render_message};
use crate::shell::Shell;
use crate::spoken::{ReadingCaret, reading_document};
use crate::theme::{ActiveTokens as _, TextRole as _};

/// Scroll step for the line-scroll commands, as in the reading pane.
const LINE: f32 = 40.;
/// How long a notice stays in the bar.
const NOTICE_TIME: std::time::Duration = std::time::Duration::from_secs(4);

pub(crate) struct MessageWindow {
    shell: WeakEntity<Shell>,
    /// The main window, where this window's message commands run.
    main: AnyWindowHandle,
    id: MessageId,
    /// The folder the message was in when opened; it closes when it leaves.
    folder: MailboxId,
    reader: ReaderState,
    /// The shell's body version for `id` the open body was parsed from.
    body_version: u64,
    focus: FocusHandle,
    /// This message's caret, for screen readers.
    reading_caret: ReadingCaret,
    /// Set once the window asked to close, so it asks only once.
    closing: Cell<bool>,
    /// The message this window last marked read on showing it.
    auto_read: Option<MessageId>,
    /// A picker open over this window: its state, what it lists, and the
    /// rest of the pipeline to run after the pick.
    picker: Option<(Entity<CommandState>, Picker, Vec<Step>)>,
    /// A few seconds of text in the bar, and the timer that clears it.
    notice: Option<(SharedString, Task<()>)>,
    _observe: Subscription,
}

impl MessageWindow {
    /// Open `id` in a window, or raise the window that already shows it.
    pub(crate) fn open(shell: &Entity<Shell>, id: MessageId, main: AnyWindowHandle, cx: &mut App) {
        let open = shell.read(cx).message_windows.clone();
        let mut live = Vec::new();
        let mut raised = false;
        for (handle, view) in open {
            // A closed window's view is gone.
            let Some(shows) = view.upgrade().map(|v| v.read(cx).id) else {
                continue;
            };
            if shows == id && !raised {
                raised = handle
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok();
            }
            live.push((handle, view));
        }
        if !raised {
            match Self::open_new(shell, id, main, cx) {
                Ok((handle, view)) => live.push((handle, view.downgrade())),
                Err(err) => tracing::warn!(error = %err, "could not open a message window"),
            }
        }
        debug!(
            message = id.0,
            raised,
            windows = live.len(),
            "open message window"
        );
        shell.update(cx, |shell, _| shell.message_windows = live);
    }

    fn open_new(
        shell: &Entity<Shell>,
        id: MessageId,
        main: AnyWindowHandle,
        cx: &mut App,
    ) -> anyhow::Result<(AnyWindowHandle, Entity<MessageWindow>)> {
        let store = shell.read(cx).store.clone();
        let title: SharedString = match store.message(id).subject.trim() {
            "" => "(no subject)".into(),
            s => s.to_owned().into(),
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(860.), px(900.)),
                cx,
            ))),
            window_min_size: Some(size(px(420.), px(320.))),
            app_id: Some("at.narwhal.Narwhal".into()),
            window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
            titlebar: Some(TitlebarOptions {
                title: Some(title),
                traffic_light_position: Some(point(px(16.), px(23.))),
                ..gpui_kit::component::TitleBar::title_bar_options()
            }),
            ..gpui_kit::component::TitleBar::window_options()
        };
        let shell = shell.clone();
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                let observe = cx.observe(&shell, |_, _, cx| cx.notify());
                let folder = shell.read(cx).store.message(id).mailbox;
                MessageWindow {
                    shell: shell.downgrade(),
                    main,
                    id,
                    folder,
                    reader: ReaderState::default(),
                    body_version: 0,
                    focus,
                    reading_caret: ReadingCaret::default(),
                    closing: Cell::new(false),
                    auto_read: None,
                    picker: None,
                    notice: None,
                    _observe: observe,
                }
            })
        })
    }

    fn close(&self, window: &mut Window) {
        if !self.closing.replace(true) {
            window.remove_window();
        }
    }

    /// Show the next (`by` = 1) or previous message in this window's folder.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let store = shell.read(cx).store.clone();
        let ids = store.messages_in(self.folder);
        let Some(ix) = ids.iter().position(|&m| m == self.id) else {
            return;
        };
        let Some(&next) = ix.checked_add_signed(by).and_then(|ix| ids.get(ix)) else {
            return;
        };
        self.id = next;
        self.reader = ReaderState::default();
        self.body_version = 0;
        window.set_window_title(store.message(next).subject.trim());
        cx.notify();
    }

    fn run_action(&mut self, run: &Run, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let keymap = shell.read(cx).keymap.clone();
        let steps = match commands::parse(&run.pipeline, &|name| keymap.user(name)) {
            Ok(steps) => steps,
            Err(_) => return,
        };
        // Esc closes an open picker and nothing else: the window itself
        // closes only the platform's way (its close button or shortcut).
        if steps.first().is_some_and(|step| step.cmd == Cmd::Dismiss) {
            self.close_picker(window, cx);
            return;
        }
        // A pick (or any other command) ends an open picker.
        self.picker = None;
        for (i, step) in steps.iter().enumerate() {
            use Cmd::*;
            match step.cmd {
                // Pick here, in this window: handing a picker to the main
                // window needs it raised, which a compositor may refuse
                // (nothing would seem to happen).
                MoveToFolder if step.arg.is_none() => {
                    self.open_picker(Picker::Folders, steps[i + 1..].to_vec(), window, cx);
                    return;
                }
                SetTheme if step.arg.is_none() => {
                    self.open_picker(Picker::Themes, steps[i + 1..].to_vec(), window, cx);
                    return;
                }
                CommandPalette => {
                    self.open_picker(Picker::Commands, Vec::new(), window, cx);
                    return;
                }
                ScrollDown => self.reader.scroll_by(|_| LINE),
                ScrollUp => self.reader.scroll_by(|_| -LINE),
                PageDown => self.reader.scroll_by(|page| page),
                PageUp => self.reader.scroll_by(|page| -page),
                ScrollToTop => self.reader.scroll_by(|_| f32::NEG_INFINITY),
                ScrollToBottom => self.reader.scroll_by(|_| f32::INFINITY),
                NextMessage => self.step(1, window, cx),
                PreviousMessage => self.step(-1, window, cx),
                // Handled above: never closes the window.
                Dismiss => {}
                // The rest of the pipeline runs in the main window, on this
                // message: a chain like [report-spam, permanent-delete]
                // stays one pipeline.
                cmd if is_message_command(cmd) => {
                    self.hand_over(&shell, Some(self.id), steps[i..].to_vec(), window, cx);
                    return;
                }
                cmd if is_app_command(cmd) => {
                    self.hand_over(&shell, None, steps[i..].to_vec(), window, cx);
                    return;
                }
                // Folder, list and pane commands belong to the main window.
                _ => {}
            }
        }
        cx.notify();
    }
}

/// What a picker over the window lists.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Picker {
    /// `move-to-folder`'s folders.
    Folders,
    /// `set-theme`'s themes.
    Themes,
    /// The command palette: the commands that do something here.
    Commands,
}

/// App-wide commands, run in the main window but not about its folder,
/// list or panes.
fn is_app_command(cmd: Cmd) -> bool {
    use Cmd::*;
    matches!(
        cmd,
        FocusSearch
            | TextLarger
            | TextSmaller
            | TextReset
            | CycleTheme
            | SetTheme
            | ViewSettings
            | ConnectionDetails
            | SignIn
            | SignOut
            | SwitchAccount
            | SendReport
            | ReloadConfig
            | Quit
    )
}

/// Whether the palette here lists `cmd`: it does something in this window.
fn works_here(cmd: Cmd) -> bool {
    use Cmd::*;
    is_message_command(cmd)
        || is_app_command(cmd)
        || matches!(
            cmd,
            NextMessage
                | PreviousMessage
                | ScrollDown
                | ScrollUp
                | PageDown
                | PageUp
                | ScrollToTop
                | ScrollToBottom
        )
}

/// Commands that act on the selected messages.
fn is_message_command(cmd: Cmd) -> bool {
    commands::COMMANDS
        .iter()
        .any(|spec| spec.cmd == cmd && spec.group == "Messages")
}

impl Render for MessageWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(shell) = self.shell.upgrade() else {
            self.close(window);
            return div().into_any_element();
        };
        let (store, version, keymap) = {
            let shell = shell.read(cx);
            (
                shell.store.clone(),
                shell.body_versions.get(&self.id).copied().unwrap_or(0),
                shell.keymap.clone(),
            )
        };
        // Archived, moved or deleted, here or elsewhere: nothing left to show.
        if !store.exists(self.id) || store.message(self.id).mailbox != self.folder {
            debug!(
                message = self.id.0,
                "message left its folder: closing its window"
            );
            self.close(window);
            return div().into_any_element();
        }
        // A body arrived or changed since this one was parsed.
        if version != self.body_version {
            self.body_version = version;
            self.reader.mail = None;
            self.reader.body = None;
        }

        // Shown here for the first time: mark it read, once, so "Mark as
        // unread" sticks while the window stays on it.
        if self.auto_read != Some(self.id) {
            self.auto_read = Some(self.id);
            if !store.message(self.id).flags.seen {
                let (id, main, shell) = (self.id, self.main, shell.clone());
                cx.defer(move |cx| {
                    main.update(cx, |_, window, cx| {
                        shell.update(cx, |shell, cx| {
                            shell.run_for(id, vec![Step::new(Cmd::MarkRead)], window, cx)
                        })
                    })
                    .ok();
                });
            }
        }
        let mut wanted = Vec::new();
        let message = render_message(
            &store,
            &mut self.reader,
            self.id,
            &ToolbarContext {
                focus: self.focus.clone(),
                keymap: keymap.clone(),
            },
            &mut |id| wanted.push(id),
            cx,
        );
        if !wanted.is_empty() {
            shell.update(cx, |shell, _| {
                for id in wanted {
                    shell.request_body(id);
                }
            });
        }

        let picker = self.render_picker(&store, &keymap, cx);
        let t = cx.tokens();
        let (bg, fg) = (t.colors.surface.app, t.colors.text.primary);
        let font = crate::theme::font(&t.typography.fonts.ui, cx);
        let ui = t.typography.ui.clone();
        // The subject heads the message; the band says where it's from.
        let title: SharedString = store.mailbox(self.folder).name.clone().into();
        let subject: SharedString = match store.message(self.id).subject.as_str() {
            "" => "(no subject)".into(),
            subject => subject.to_owned().into(),
        };

        v_flex()
            .id("message-window")
            .key_context("Window")
            .on_action(cx.listener(Self::run_action))
            .size_full()
            .bg(bg)
            .text_color(fg)
            .font_family(font)
            .child(
                Band::new().child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .px_4()
                        .gap_3()
                        .text_role(&ui.body)
                        .child(div().truncate().child(title))
                        .child(div().flex_1())
                        // Spoken as it appears, without moving focus.
                        .children(self.notice.as_ref().map(|(text, _)| {
                            div()
                                .flex_none()
                                .text_role(&ui.caption)
                                .child(LiveRegion::new("notice", text.clone()))
                        })),
                ),
            )
            .child(
                div().flex_1().min_h_0().key_context("Mail").child(
                    // Focus sits here, so the message view's keys apply
                    // as well as the mail and window ones above it.
                    // An id and a role, so focus lands on the message for
                    // screen readers, as in the main window's reader.
                    reading_document(
                        "message",
                        Some(self.id),
                        subject,
                        &self.focus,
                        &self.reading_caret,
                        window,
                        cx,
                    )
                    .size_full()
                    .key_context("MessageView")
                    .track_focus(&self.focus)
                    .child(message),
                ),
            )
            .children(picker)
            .into_any_element()
    }
}

impl MessageWindow {
    /// Run `steps` in the main window (on this message, for message
    /// commands). If they leave something there for the user, ask for the
    /// main window to come forward and say so here, as the raise may be
    /// refused.
    fn hand_over(
        &mut self,
        shell: &Entity<Shell>,
        target: Option<MessageId>,
        steps: Vec<Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waiting = self
            .main
            .update(cx, |_, window, cx| {
                shell.update(cx, |shell, cx| {
                    match target {
                        Some(id) => shell.run_for(id, steps, window, cx),
                        None => shell.run_steps(steps, window, cx),
                    }
                    let waiting = shell.wants_user(window, cx);
                    if waiting {
                        window.activate_window();
                    }
                    waiting
                })
            })
            .unwrap_or(false);
        if waiting {
            self.show_notice("Continued in the main window", window, cx);
        }
    }

    fn show_notice(&mut self, text: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let clear = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(NOTICE_TIME).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        });
        self.notice = Some((text.into(), clear));
        cx.notify();
    }

    fn open_picker(
        &mut self,
        kind: Picker,
        rest: Vec<Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        self.picker = Some((state, kind, rest));
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    /// The picker over the window, as the main palette lists the same
    /// things: folders but the message's own, the themes, or the commands
    /// that work here. A row runs its pipeline (and the rest of the one that
    /// opened it) back through [`Self::run_action`].
    fn render_picker(
        &self,
        store: &MailStore,
        keymap: &Keymap,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (state, kind, rest) = self.picker.as_ref()?;
        let then = |step: Step| {
            let mut steps = vec![step];
            steps.extend(rest.iter().cloned());
            commands::join(&steps)
        };
        let (groups, placeholder): (Vec<CommandGroup>, &str) = match kind {
            Picker::Folders => {
                let items = crate::shell::folder_choices(store)
                    .into_iter()
                    .filter(|folder| folder.id != self.folder)
                    .map(|folder| {
                        let pipeline = then(Step::with_arg(Cmd::MoveToFolder, folder.path.clone()));
                        crate::palette::folder_row(keymap, &folder, &pipeline, false)
                    });
                (vec![CommandGroup::new().items(items)], "Move to folder…")
            }
            Picker::Themes => {
                let setting = cx.global::<crate::theme::AppTheme>().setting();
                let items = crate::palette::THEMES.iter().map(|(title, arg, value)| {
                    let pipeline = then(Step::with_arg(Cmd::SetTheme, *arg));
                    crate::palette::row(keymap, (*title).into(), None, &pipeline, setting == *value)
                });
                (vec![CommandGroup::new().items(items)], "Switch theme…")
            }
            Picker::Commands => {
                let mut groups: Vec<CommandGroup> = Vec::new();
                let mut heading = "";
                for spec in commands::COMMANDS.iter().filter(|s| works_here(s.cmd)) {
                    if spec.group != heading {
                        heading = spec.group;
                        groups.push(CommandGroup::new().label(heading));
                    }
                    let item = crate::palette::row(
                        keymap,
                        spec.title.into(),
                        Some(spec.name.into()),
                        spec.name,
                        false,
                    );
                    let last = groups.pop().expect("a group was pushed");
                    groups.push(last.item(item));
                }
                if !keymap.commands.is_empty() {
                    groups.push(CommandGroup::new().label("Your commands").items(
                        keymap.commands.iter().map(|c| {
                            crate::palette::row(
                                keymap,
                                c.title.clone().into(),
                                Some(format!("{} · {}", c.name, c.pipeline).into()),
                                &c.name,
                                false,
                            )
                        }),
                    ));
                }
                (groups, "Type a command…")
            }
        };
        let this = cx.entity().downgrade();
        let palette = groups
            .into_iter()
            .fold(Command::new(state), Command::group)
            .placeholder(placeholder)
            .bordered(false)
            .large()
            .max_h(px(420.))
            .on_cancel(move |window, cx| {
                this.update(cx, |this, cx| this.close_picker(window, cx))
                    .ok();
            });
        let this = cx.entity().downgrade();
        Some(crate::palette::overlay(
            palette,
            move |window, cx| {
                this.update(cx, |this, cx| this.close_picker(window, cx))
                    .ok();
            },
            cx,
        ))
    }
}

impl Focusable for MessageWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::{is_app_command, is_message_command, works_here};
    use crate::commands::{COMMANDS, Cmd};

    /// Every command is handled in a message window in exactly one way:
    /// on its message (in the main window), app-wide, here, or not at all
    /// (folder, list and pane commands). The palette lists all but the last.
    #[test]
    fn every_command_has_one_place_in_a_message_window() {
        let local = |cmd: Cmd| {
            use Cmd::*;
            matches!(
                cmd,
                NextMessage
                    | PreviousMessage
                    | ScrollDown
                    | ScrollUp
                    | PageDown
                    | PageUp
                    | ScrollToTop
                    | ScrollToBottom
                    | CommandPalette
                    | Dismiss
            )
        };
        let main_only = ["Selection", "Folders", "Focus", "View", "Reading"];
        for spec in COMMANDS {
            let cmd = spec.cmd;
            let places = [is_message_command(cmd), is_app_command(cmd), local(cmd)]
                .iter()
                .filter(|&&p| p)
                .count();
            assert!(places <= 1, "{} is handled two ways", spec.name);
            if places == 0 {
                assert!(
                    main_only.contains(&spec.group),
                    "{} ({}) does nothing in a message window",
                    spec.name,
                    spec.group
                );
            }
            assert_eq!(
                works_here(cmd),
                places == 1 && !matches!(cmd, Cmd::CommandPalette | Cmd::Dismiss),
                "{}",
                spec.name
            );
        }
    }
}
