//! What each command does to the shell, and how a pipeline runs.
//!
//! A pipeline's steps run in order. Message steps act on the selection;
//! messages they move out of the open folder stay selected (and so stay the
//! target) until the pipeline ends. Then [`Shell::settle`] drops them and,
//! if nothing is left selected, selects the message that now sits where the
//! cursor was, so `e` walks down the list.
//!
//! A step that needs an argument it wasn't given opens a picker in the
//! palette and the pipeline pauses; picking runs the rest. A step that
//! can't run stops the pipeline and says why in the status bar.

use std::rc::Rc;
use std::time::Duration;

use fixtures::{MailStore, MailboxId, MailboxRole, MessageId};
use gpui_kit::*;

use crate::account::Session;
use crate::commands::{self, ArgKind, Cmd, Run, Step};
use crate::compose_window::{Draft, Kind, original};
use crate::keymap::Keymap;
use crate::message_list::selection::ClickKind;
use crate::palette::PaletteMode;
use crate::shell::{Pane, Shell};
use crate::theme::{AppTheme, AppearanceSetting, TEXT_SCALE_STEP};

const NOTICE_TIME: Duration = Duration::from_secs(4);
/// One press of j/k in the reader.
const LINE: f32 = 48.;

/// How a step ended.
pub enum Flow {
    Continue,
    /// A picker opened; it runs the rest of the pipeline.
    Paused,
}

pub(crate) type StepResult = Result<Flow, String>;

/// A change to the selected messages.
#[derive(Clone, Copy, Debug)]
enum Edit {
    Seen(bool),
    Flagged(bool),
    Move(MailboxId),
    /// For good: a comail tombstone for an account's message.
    Delete,
}

impl Shell {
    /// The [`Run`] action: from a key, or picked in the palette.
    pub(crate) fn run_action(&mut self, run: &Run, window: &mut Window, cx: &mut Context<Self>) {
        // Picking in the palette ends it, before the steps move focus.
        self.close_palette(false, window, cx);
        let keymap = self.keymap.clone();
        match commands::parse(&run.pipeline, &|name| keymap.user(name)) {
            Ok(steps) => self.run_steps(steps, window, cx),
            Err(err) => self.notify_error(err, cx),
        }
    }

    /// Run a message window's pipeline here, on its message (`id`) rather
    /// than the selection.
    pub(crate) fn run_for(
        &mut self,
        id: MessageId,
        steps: Vec<Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.target_override = Some(id);
        self.run_steps(steps, window, cx);
    }

    /// Whether this window now shows something for the user to answer or
    /// type into: what a command handed over from a message window opened
    /// here, so this window should come to the front for it (and the message
    /// window says so).
    pub(crate) fn wants_user(&self, window: &Window, cx: &App) -> bool {
        self.palette_mode.is_some()
            || self.problems.is_open()
            || self.empty_trash.is_some()
            || self.modal().is_some()
            || self.onboarding.is_some()
            || self.welcome_wanted()
            || self.settings_open
            || self.connection_open
            || self.account_menu_open
            || self.search.focused(window, cx)
    }

    /// Open the message under the cursor in a window of its own.
    pub(crate) fn open_message_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> StepResult {
        let id = self.selection.primary().ok_or("no message selected")?;
        let shell = cx.entity();
        let main = window.window_handle();
        cx.defer(move |cx| crate::message_window::MessageWindow::open(&shell, id, main, cx));
        Ok(Flow::Continue)
    }

    pub(crate) fn run_steps(
        &mut self,
        steps: Vec<Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settle_from.is_none() {
            self.settle_from = self.cursor_position().map(|ix| (self.folder, ix));
        }
        for (i, step) in steps.iter().enumerate() {
            match self.exec(step, &steps[i + 1..], window, cx) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Paused) => {
                    // Said now: the picker may never finish the pipeline.
                    self.say_results();
                    cx.notify();
                    return;
                }
                Err(err) => {
                    self.results.clear();
                    self.notify_error(format!("{}: {err}", step.cmd.name()), cx);
                    break;
                }
            }
        }
        self.say_results();
        self.settle(cx);
    }

    /// Say what the pipeline's steps did, once, so a pipeline speaks once.
    fn say_results(&mut self) {
        if self.quiet {
            self.results.clear();
        } else if !self.results.is_empty() {
            let said = std::mem::take(&mut self.results).join(". ");
            self.announcer.polite(said);
        }
    }

    /// End of a pipeline: drop selected messages that left the folder, and
    /// move to the next one if that emptied the selection.
    pub(crate) fn settle(&mut self, cx: &mut Context<Self>) {
        self.target_override = None;
        let from = self.settle_from.take();
        let Some(folder) = self.folder else {
            return;
        };
        let store = self.store.clone();
        // A search keeps what is still among its results (they were run
        // again when the mail changed); a folder what is still in it.
        let searching = self.search.results.is_some();
        let order: std::collections::HashSet<MessageId> = if searching {
            self.list_order().iter().copied().collect()
        } else {
            Default::default()
        };
        self.selection.retain(|id| {
            store.exists(id)
                && if searching {
                    order.contains(&id)
                } else {
                    store.message(id).mailbox == folder
                }
        });
        if let Some((Some(was), ix)) = from
            && was == folder
            && self.selection.len() == 0
        {
            let order = self.list_order();
            if let Some(&id) = order.get(ix.min(order.len().saturating_sub(1))) {
                self.select_message(id, ClickKind::Replace);
            }
        }
        cx.notify();
    }

    fn exec(
        &mut self,
        step: &Step,
        rest: &[Step],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> StepResult {
        let arg = step.arg.as_deref();
        if arg.is_none() && step.cmd.spec().arg != ArgKind::None {
            let mode = match step.cmd.spec().arg {
                ArgKind::Folder => PaletteMode::Folders {
                    cmd: step.cmd,
                    rest: rest.to_vec(),
                },
                ArgKind::Theme => PaletteMode::Themes {
                    rest: rest.to_vec(),
                },
                ArgKind::Handle => PaletteMode::Handle {
                    rest: rest.to_vec(),
                },
                ArgKind::Account => {
                    if self.mail_accounts().is_empty() {
                        return Err("no mail account: sign in first".into());
                    }
                    PaletteMode::Accounts {
                        rest: rest.to_vec(),
                    }
                }
                ArgKind::None => unreachable!(),
            };
            self.open_palette(mode, window, cx);
            return Ok(Flow::Paused);
        }
        use Cmd::*;
        match step.cmd {
            Reply => self.respond(Kind::Reply, window, cx),
            ReplyAll => self.respond(Kind::ReplyAll, window, cx),
            Forward => self.respond(Kind::Forward, window, cx),
            MarkRead => self.edit_targets(Edit::Seen(true)),
            MarkUnread => self.edit_targets(Edit::Seen(false)),
            ToggleRead => {
                let unread = self
                    .targets()?
                    .iter()
                    .any(|&id| !self.store.message(id).flags.seen);
                self.edit_targets(Edit::Seen(unread))
            }
            Star => self.edit_targets(Edit::Flagged(true)),
            Unstar => self.edit_targets(Edit::Flagged(false)),
            ToggleStar => {
                let all = self
                    .targets()?
                    .iter()
                    .all(|&id| self.store.message(id).flags.flagged);
                self.edit_targets(Edit::Flagged(!all))
            }
            MoveToArchive => self.move_targets(self.role(MailboxRole::Archive)),
            MoveToInbox | NotSpam => self.move_targets(self.role(MailboxRole::Inbox)),
            MoveToTrash => self.move_targets(self.role(MailboxRole::Trash)),
            ReportSpam => self.move_targets(self.role(MailboxRole::Spam)),
            MoveToFolder => {
                let to = self.find_folder_arg(arg.unwrap_or_default())?;
                self.move_targets(to)
            }
            PermanentDelete => self.edit_targets(Edit::Delete),
            EmptyTrash => self.open_empty_trash(window, cx),

            NextMessage => self.step_cursor(1, ClickKind::Replace),
            PreviousMessage => self.step_cursor(-1, ClickKind::Replace),
            FirstMessage => self.jump_cursor(false),
            LastMessage => self.jump_cursor(true),
            ExtendDown => self.step_cursor(1, ClickKind::Extend),
            ExtendUp => self.step_cursor(-1, ClickKind::Extend),
            ToggleSelected => {
                let id = self
                    .selection
                    .cursor()
                    .ok_or("no message under the cursor")?;
                self.select_message(id, ClickKind::Toggle);
                Ok(Flow::Continue)
            }
            SelectAll => {
                let order = self.list_order().to_vec();
                self.selection.select_all(&order);
                Ok(Flow::Continue)
            }
            ClearSelection => {
                self.selection.clear();
                Ok(Flow::Continue)
            }

            GoToInbox => self.go_to(self.role(MailboxRole::Inbox), cx),
            GoToArchive => self.go_to(self.role(MailboxRole::Archive), cx),
            GoToSent => self.go_to(self.role(MailboxRole::Sent), cx),
            GoToDrafts => self.go_to(self.role(MailboxRole::Drafts), cx),
            GoToSpam => self.go_to(self.role(MailboxRole::Spam), cx),
            GoToTrash => self.go_to(self.role(MailboxRole::Trash), cx),
            GoToFolder => {
                let to = self.find_folder_arg(arg.unwrap_or_default())?;
                self.go_to(to, cx)
            }
            NextFolder => self.step_folder(1, cx),
            PreviousFolder => self.step_folder(-1, cx),
            CollapseFolder => self.fold_folder(Some(true), cx),
            ExpandFolder => self.fold_folder(Some(false), cx),
            ToggleFolder => self.fold_folder(None, cx),

            FocusFolders => self.focus_pane(Pane::Folders, window, cx),
            FocusList => self.focus_pane(Pane::List, window, cx),
            FocusReader => self.focus_pane(Pane::Reader, window, cx),
            FocusNextPane => self.cycle_pane(1, window, cx),
            FocusPreviousPane => self.cycle_pane(-1, window, cx),
            FocusSearch => {
                self.focus_search(window, cx);
                Ok(Flow::Continue)
            }
            OpenMessage => self.open_message_window(window, cx),

            ScrollDown => self.scroll_reader(|_| LINE),
            ScrollUp => self.scroll_reader(|_| -LINE),
            PageDown => self.scroll_reader(|page| page),
            PageUp => self.scroll_reader(|page| -page),
            ScrollToTop => self.scroll_reader(|_| f32::NEG_INFINITY),
            ScrollToBottom => self.scroll_reader(|_| f32::INFINITY),

            ToggleSidebar => {
                self.toggle_sidebar(window, cx);
                Ok(Flow::Continue)
            }
            ToggleDensity => {
                self.toggle_density(cx);
                Ok(Flow::Continue)
            }
            TextLarger => {
                self.set_text_scale(self.layout.text_scale + TEXT_SCALE_STEP, cx);
                Ok(Flow::Continue)
            }
            TextSmaller => {
                self.set_text_scale(self.layout.text_scale.saturating_sub(TEXT_SCALE_STEP), cx);
                Ok(Flow::Continue)
            }
            TextReset => {
                self.set_text_scale(100, cx);
                Ok(Flow::Continue)
            }
            CycleTheme => {
                let theme = cx.global::<AppTheme>();
                let next = theme.setting().next(theme.os());
                self.set_appearance(next, cx);
                Ok(Flow::Continue)
            }
            SetTheme => {
                let value = match arg.unwrap_or_default().to_ascii_lowercase().as_str() {
                    "system" => AppearanceSetting::System,
                    "light" => AppearanceSetting::Light,
                    "dark" => AppearanceSetting::Dark,
                    other => return Err(format!("no theme `{other}` (system, light or dark)")),
                };
                self.set_appearance(value, cx);
                Ok(Flow::Continue)
            }
            ViewSettings => {
                self.toggle_settings(window, cx);
                Ok(Flow::Continue)
            }
            // Shows the status bar widget's details: connection, sync, server,
            // pending writes, last error and next retry.
            ConnectionDetails => {
                self.toggle_connection_details(cx);
                Ok(Flow::Continue)
            }

            SignIn => self.sign_in(arg.unwrap_or_default(), cx),
            SignOut => self.sign_out(cx),
            ForgetComputer => self.forget_computer(cx),
            SignInAgain => {
                if self.account.is_none() {
                    return Err("not signed in: use “Sign in…” with your handle".into());
                }
                self.sign_in_again(cx);
                Ok(Flow::Continue)
            }
            SwitchAccount => {
                self.switch_account(arg.unwrap_or_default(), cx)?;
                Ok(Flow::Continue)
            }
            SendErrorReport => {
                self.open_problem_dialog(mailsync::ReportType::Error, cx);
                Ok(Flow::Continue)
            }
            SendFeedback => {
                self.open_problem_dialog(mailsync::ReportType::Feedback, cx);
                Ok(Flow::Continue)
            }

            CommandPalette => {
                self.open_palette(PaletteMode::Commands, window, cx);
                Ok(Flow::Paused)
            }
            Dismiss => {
                self.dismiss(window, cx);
                Ok(Flow::Continue)
            }
            ReloadConfig => {
                self.reload_config(cx);
                Ok(Flow::Continue)
            }
            Compose => {
                self.may_write()?;
                self.open_compose(Default::default(), window, cx);
                Ok(Flow::Continue)
            }
            SendMessage | AttachFile => Err("only in a compose window".into()),
            CheckForUpdates => {
                self.check_for_update(true, cx);
                Ok(Flow::Continue)
            }
            Quit => {
                if self.may_quit(cx) {
                    cx.quit();
                }
                Ok(Flow::Continue)
            }
        }
    }

    /// Show a short message in the status bar, say it to screen readers,
    /// and log it.
    pub(crate) fn notify_user(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        self.announcer.polite(text.clone());
        self.show_notice(text, cx);
    }

    /// [`Self::notify_user`] for something that went wrong: screen readers
    /// say it at once, interrupting.
    pub(crate) fn notify_error(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        self.announcer.assertive(text.clone());
        self.show_notice(text, cx);
    }

    fn show_notice(&mut self, text: SharedString, cx: &mut Context<Self>) {
        tracing::info!(notice = %text, "notice");
        self.notice = Some(text);
        self.notice_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_TIME).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub(crate) fn reload_config(&mut self, cx: &mut Context<Self>) {
        let keymap = Keymap::load();
        let mut errors = keymap.errors.clone();
        errors.extend(keymap.install(Some(&self.keymap), cx));
        self.keymap = Rc::new(keymap);
        if self.account.is_some() {
            self.reproject(cx);
        }
        match errors.first() {
            None => self.notify_user("Settings reloaded", cx),
            Some(first) if errors.len() == 1 => self.notify_user(first.clone(), cx),
            Some(first) => {
                for e in &errors[1..] {
                    tracing::warn!(error = %e, "settings");
                }
                self.notify_user(format!("{first} (and {} more)", errors.len() - 1), cx)
            }
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_mode.is_some() {
            self.close_palette(true, window, cx);
        } else if self.problems.is_open() {
            self.dismiss_problem(window, cx);
        } else if self.empty_trash.is_some() {
            self.dismiss_empty_trash(window, cx);
        } else if let Some(dialog) = self.modal() {
            dialog.put_off(window, cx);
        } else if self.onboarding.is_some() {
            self.onboarding_dismiss(window, cx);
        } else if self.sign_in.is_some() {
            self.welcome_dismiss(window, cx);
        } else if self.account_menu_open {
            self.close_account_menu(window, cx);
        } else if self.connection_open {
            self.close_connection_details(cx);
        } else if self.settings_open {
            self.close_settings(window, cx);
        } else if self.dismiss_search(window, cx) {
        } else if self.sidebar_overlay {
            self.sidebar_overlay = false;
            if self.focused_pane(window, cx) == Some(Pane::Folders) {
                self.list_focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    // Messages.

    fn role(&self, role: MailboxRole) -> MailboxId {
        self.store.mailbox_by_role(role).id
    }

    /// Delete every message in Trash through the normal write path: the same
    /// change `permanent-delete` queues, one write per message present when
    /// the dialog is confirmed. Tells the user how many were deleted.
    pub(crate) fn confirm_empty_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.empty_trash.take().is_none() {
            return;
        }
        self.pane_focus(Pane::List).focus(window, cx);
        let ids = trash_messages(&self.store);
        let count = ids.len();
        let result = self.edit_ids(ids, Edit::Delete);
        self.settle(cx);
        match result {
            Ok(_) => {
                let noun = if count == 1 { "message" } else { "messages" };
                self.notify_user(format!("Permanently deleted {count} {noun} from Trash"), cx);
            }
            Err(reason) => self.notify_user(format!("empty-trash: {reason}"), cx),
        }
    }

    fn may_write(&self) -> Result<(), String> {
        if self.comail.is_some() && self.account.is_none() {
            return Err("sign in to write mail".into());
        }
        Ok(())
    }

    /// A compose window that answers the target, or passes it on.
    fn respond(&mut self, kind: Kind, window: &Window, cx: &mut Context<Self>) -> StepResult {
        self.may_write()?;
        let [id] = self.targets()?[..] else {
            return Err("select one message only".into());
        };
        let Some(original) = original(&self.store, id) else {
            // Moves it to the front of the downloads.
            self.request_body(id);
            return Err("the message is still downloading; try again in a moment".into());
        };
        let mut draft = Draft::respond(kind, original, &self.store.me().email);
        if kind.is_reply() {
            let account = self.account.as_ref();
            draft.answers = account.and_then(|a| a.logical_id(id)).map(str::to_owned);
        }
        self.open_compose(draft, window, cx);
        Ok(Flow::Continue)
    }

    fn targets(&self) -> Result<Vec<MessageId>, String> {
        if let Some(id) = self.target_override {
            return Ok(vec![id]);
        }
        let ids = self.selection.ids();
        if ids.is_empty() {
            return Err("no message selected".into());
        }
        Ok(ids)
    }

    /// Apply `edit` to every selected message that still exists. A comail
    /// account's messages are changed through its store: the change is queued
    /// there, the view is re-read from it (confirmed state with pending
    /// changes on top), and the worker pushes it. Other mail (synthetic,
    /// `.eml`) is changed in memory.
    fn edit_targets(&mut self, edit: Edit) -> StepResult {
        let ids = self.targets()?;
        self.edit_ids(ids, edit)
    }

    /// Apply `edit` to exact messages, for commands that choose their own
    /// targets (`empty-trash`) as well as the selection.
    fn edit_ids(&mut self, ids: Vec<MessageId>, edit: Edit) -> StepResult {
        let result = self.edit_result(edit, ids.len());
        let outcome = {
            let store = Rc::make_mut(&mut self.store);
            apply_edit(store, self.account.as_mut(), ids, edit)
        };
        if outcome.changed {
            self.store_changed();
        }
        if outcome.queued {
            if let Some(account) = &self.account {
                account.push();
            }
            self.reproject_now();
        }
        match outcome.failed {
            Some(reason) => Err(reason),
            None => {
                self.results.push(result);
                Ok(Flow::Continue)
            }
        }
    }

    /// What an edit of `count` messages did, in words: most of them only
    /// change the list, which a screen reader doesn't notice.
    fn edit_result(&self, edit: Edit, count: usize) -> String {
        use crate::announcer::edit_result as said;
        match edit {
            Edit::Seen(true) => said("Marked", count, "as read"),
            Edit::Seen(false) => said("Marked", count, "as unread"),
            Edit::Flagged(true) => said("Starred", count, ""),
            Edit::Flagged(false) => said("Unstarred", count, ""),
            Edit::Delete => said("Deleted", count, "permanently"),
            Edit::Move(to) => {
                let mailbox = self.store.mailbox(to);
                match mailbox.role {
                    Some(MailboxRole::Archive) => said("Archived", count, ""),
                    Some(MailboxRole::Spam) => said("Reported", count, "as spam"),
                    _ => said("Moved", count, &format!("to {}", mailbox.name)),
                }
            }
        }
    }

    fn move_targets(&mut self, to: MailboxId) -> StepResult {
        self.edit_targets(Edit::Move(to))
    }

    /// A folder by path (`Projects/Atmosphere`) or by a name only one folder
    /// has. Case doesn't matter.
    fn find_folder_arg(&self, arg: &str) -> Result<MailboxId, String> {
        let want = arg.trim().trim_matches('/').to_lowercase();
        let mailboxes = self.store.mailboxes();
        if let Some(m) = mailboxes.iter().find(|m| {
            crate::shell::folder_path(&self.store, m.id)
                .join("/")
                .to_lowercase()
                == want
        }) {
            return Ok(m.id);
        }
        let mut by_name = mailboxes.iter().filter(|m| m.name.to_lowercase() == want);
        match (by_name.next(), by_name.next()) {
            (Some(m), None) => Ok(m.id),
            (Some(_), Some(_)) => Err(format!(
                "more than one folder is called `{arg}`; give its path"
            )),
            _ => Err(format!("no folder `{arg}`")),
        }
    }

    // Selection.

    /// Where the cursor is in the open folder.
    fn cursor_position(&self) -> Option<usize> {
        let id = self.selection.cursor()?;
        self.list_order().iter().position(|&m| m == id)
    }

    fn select_message(&mut self, id: MessageId, kind: ClickKind) {
        let before = self.selection.primary();
        let order = self.list_order().to_vec();
        self.selection.click(id, kind, &order);
        if self.selection.primary() != before {
            self.reader.scroll_to_top();
        }
        self.reveal = Some(id);
    }

    fn step_cursor(&mut self, by: isize, kind: ClickKind) -> StepResult {
        let len = self.list_order().len();
        if len == 0 {
            return Err("nothing in the list".into());
        }
        let ix = match self.cursor_position() {
            Some(ix) => ix.saturating_add_signed(by).min(len - 1),
            None => 0,
        };
        let id = self.list_order()[ix];
        self.select_message(id, kind);
        Ok(Flow::Continue)
    }

    fn jump_cursor(&mut self, last: bool) -> StepResult {
        let order = self.list_order();
        let id = if last { order.last() } else { order.first() };
        let id = *id.ok_or("nothing in the list")?;
        self.select_message(id, ClickKind::Replace);
        Ok(Flow::Continue)
    }

    // Folders.

    fn go_to(&mut self, id: MailboxId, cx: &mut Context<Self>) -> StepResult {
        self.reveal_folder(id);
        self.select_folder(id, cx);
        Ok(Flow::Continue)
    }

    /// Unfold the folder's ancestors so the sidebar shows it.
    fn reveal_folder(&mut self, id: MailboxId) {
        let mut parent = self.store.mailbox(id).parent;
        while let Some(p) = parent {
            self.collapsed.remove(&p);
            parent = self.store.mailbox(p).parent;
        }
    }

    fn step_folder(&mut self, by: isize, cx: &mut Context<Self>) -> StepResult {
        let visible = self.visible_folders();
        let ix = self
            .folder
            .and_then(|f| visible.iter().position(|&m| m == f));
        let next = match ix {
            Some(ix) => ix.saturating_add_signed(by).min(visible.len() - 1),
            None => 0,
        };
        self.select_folder(visible[next], cx);
        Ok(Flow::Continue)
    }

    /// `Some(true)` collapses, `Some(false)` expands, `None` toggles the
    /// open folder. Only state: moving between folders and panes is the
    /// navigation keys' job.
    fn fold_folder(&mut self, collapse: Option<bool>, cx: &mut Context<Self>) -> StepResult {
        let id = self.folder.ok_or("no folder open")?;
        let first_child = self.store.children(Some(id)).next().map(|m| m.id);
        let collapsed = self.collapsed.contains(&id);
        match (collapse, first_child) {
            (None, Some(_)) => self.toggle_collapsed(id, cx),
            (Some(true), Some(_)) if !collapsed => self.toggle_collapsed(id, cx),
            (Some(false), Some(_)) if collapsed => self.toggle_collapsed(id, cx),
            _ => {}
        }
        Ok(Flow::Continue)
    }

    // Focus.

    fn focus_pane(
        &mut self,
        pane: Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> StepResult {
        if pane == Pane::Folders && !self.sidebar_open(window) {
            self.toggle_sidebar(window, cx);
        }
        // No reading pane in a narrow window: the message opens in its own.
        if pane == Pane::Reader && !self.reader_docked(window) {
            return self.open_message_window(window, cx);
        }
        self.pane_focus(pane).focus(window, cx);
        // Focus moved by a command (a key, or the palette): show where.
        self.keyboard_mode = true;
        cx.notify();
        Ok(Flow::Continue)
    }

    fn cycle_pane(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) -> StepResult {
        let mut panes = vec![Pane::List];
        if self.reader_docked(window) {
            panes.push(Pane::Reader);
        }
        if self.sidebar_open(window) {
            panes.insert(0, Pane::Folders);
        }
        let ix = self
            .focused_pane(window, cx)
            .and_then(|p| panes.iter().position(|&q| q == p))
            .unwrap_or(0);
        let next = (ix as isize + by).rem_euclid(panes.len() as isize) as usize;
        self.focus_pane(panes[next], window, cx)
    }

    // Reading.

    /// Scroll the reader by `by(page height)` pixels, down positive.
    fn scroll_reader(&mut self, by: impl Fn(f32) -> f32) -> StepResult {
        self.reader.scroll_by(by);
        Ok(Flow::Continue)
    }
}

/// Every message in the Trash folder right now, newest first. `empty-trash`
/// targets exactly these, never the open folder's selection.
pub(crate) fn trash_messages(store: &MailStore) -> Vec<MessageId> {
    let trash = store.mailbox_by_role(MailboxRole::Trash).id;
    store.messages_in(trash).to_vec()
}

struct EditOutcome {
    changed: bool,
    queued: bool,
    failed: Option<String>,
}

/// Apply one edit to specific messages. Comail messages are queued in the
/// account's store; synthetic and `.eml` messages are changed in memory.
fn apply_edit(
    store: &mut MailStore,
    mut account: Option<&mut Session>,
    ids: Vec<MessageId>,
    edit: Edit,
) -> EditOutcome {
    let (remote, local): (Vec<MessageId>, Vec<MessageId>) = ids
        .into_iter()
        .filter(|&id| store.exists(id))
        .partition(|&id| account.as_ref().is_some_and(|a| a.owns(id)));

    let mut changed = false;
    for id in local {
        changed |= match edit {
            Edit::Seen(seen) => store.set_seen(id, seen),
            Edit::Flagged(flagged) => store.set_flagged(id, flagged),
            Edit::Move(to) => store.move_to(id, to),
            Edit::Delete => store.destroy(id),
        };
    }

    if remote.is_empty() {
        return EditOutcome {
            changed,
            queued: false,
            failed: None,
        };
    }
    let change = match edit {
        Edit::Seen(seen) => comail::intent::Change::keyword("$seen", seen),
        Edit::Flagged(flagged) => comail::intent::Change::keyword("$flagged", flagged),
        Edit::Move(to) => {
            let Some(folder) = account
                .as_ref()
                .and_then(|account| account.folder_id(to))
                .map(str::to_owned)
            else {
                return EditOutcome {
                    changed,
                    queued: false,
                    failed: Some("that folder isn't in your comail mailbox".into()),
                };
            };
            comail::intent::Change::move_to(folder)
        }
        Edit::Delete => comail::intent::Change::delete(),
    };
    let mut queued = 0;
    let mut failed = None;
    for id in remote {
        // Nothing to write when it's already so: every write is two
        // permanent records.
        let message = store.message(id);
        let already = match edit {
            Edit::Seen(seen) => message.flags.seen == seen,
            Edit::Flagged(flagged) => message.flags.flagged == flagged,
            Edit::Move(to) => message.mailbox == to,
            Edit::Delete => false,
        };
        if already {
            continue;
        }
        let account = account.as_mut().expect("partitioned by account");
        match account.submit(id, &change) {
            Ok(()) => queued += 1,
            Err(reason) => failed = Some(reason),
        }
    }
    EditOutcome {
        changed,
        queued: queued > 0,
        failed,
    }
}

#[cfg(test)]
mod tests {
    use super::{Edit, apply_edit, trash_messages};
    use atproto_space::commit::Commit;
    use atproto_space::set_hash::{LtHash, SetHash as _, record_element_bytes};
    use comail::{Entry, Record};
    use fixtures::MailboxRole;
    use mailcache::Cache;
    use std::collections::HashSet;
    use tempfile::tempdir;

    use crate::account::Session;
    use crate::empty_trash_dialog::empty_trash_count;

    const DID: &str = "did:plc:emptytreshtest1234567890abcd";
    const CREATED_AT: &str = "2026-12-01T09:00:00Z";

    fn record_cid(record: &Record) -> String {
        atproto_dasl::atproto_json::compute_cid(&record.to_value())
            .expect("record encodes")
            .to_string()
    }

    fn snapshot(entries: &[Entry], rev: &str) -> comail::Snapshot {
        let mut set_hash = LtHash::empty();
        let mut with_cids = Vec::new();
        for entry in entries {
            let cid = record_cid(&entry.record);
            set_hash.add(&record_element_bytes(
                entry.record.collection(),
                &entry.rkey,
                &cid,
            ));
            with_cids.push((entry.clone(), cid));
        }
        comail::Snapshot {
            commit: Commit {
                ver: 1,
                repo: DID.to_owned(),
                space: comail::mailbox_space(DID),
                rev: rev.to_owned(),
                data: set_hash.digest(),
            },
            set_hash,
            entries: with_cids,
        }
    }

    fn entries_of(batch: &comail::Batch) -> Vec<Entry> {
        batch
            .writes
            .iter()
            .map(|(rkey, record)| Entry {
                rkey: rkey.clone(),
                record: record.clone(),
            })
            .collect()
    }

    fn merge(entries: &mut Vec<Entry>, batch: &comail::Batch) {
        for (rkey, record) in &batch.writes {
            if let Some(entry) = entries.iter_mut().find(|entry| {
                entry.rkey == *rkey && entry.record.collection() == record.collection()
            }) {
                entry.record = record.clone();
            } else {
                entries.push(Entry {
                    rkey: rkey.clone(),
                    record: record.clone(),
                });
            }
        }
    }

    fn raw_message(seq: usize, to: &str) -> Vec<u8> {
        format!(
            "From: Friend <friend@example.com>\r\n\
             To: {to}\r\n\
             Subject: Test {seq}\r\n\
             Date: Tue, 08 Dec 2026 14:00:00 +0000\r\n\
             Message-ID: <{seq}@example.com>\r\n\
             \r\n\
             Body {seq}.\r\n"
        )
        .into_bytes()
    }

    #[test]
    fn empty_trash_on_empty_trash_does_nothing() {
        let mut store = fixtures::empty();
        assert!(trash_messages(&store).is_empty());
        assert_eq!(empty_trash_count(&store), None);
        let targets = trash_messages(&store);
        let outcome = apply_edit(&mut store, None, targets, Edit::Delete);
        assert!(!outcome.changed);
        assert!(!outcome.queued);
        assert!(outcome.failed.is_none());
        assert!(store.messages().is_empty());
    }

    #[test]
    fn empty_trash_targets_the_trash_not_the_selection() {
        let mut store = fixtures::generate(&fixtures::GenerateOptions {
            seed: 9,
            message_count: 1000,
            ..Default::default()
        });
        let trash = store.mailbox_by_role(MailboxRole::Trash).id;
        for id in store.messages_in(trash).to_vec() {
            store.destroy(id);
        }
        assert!(trash_messages(&store).is_empty());

        let inbox = store.mailbox_by_role(MailboxRole::Inbox).id;
        let selected = store.messages_in(inbox)[0];
        let kept = store.messages_in(inbox)[1];
        let archive = store.mailbox_by_role(MailboxRole::Archive).id;
        let archived = store.messages_in(archive)[0];
        store.move_to(selected, trash);
        store.move_to(archived, trash);

        let targets = trash_messages(&store);
        assert_eq!(targets.len(), 2);
        assert!(targets.contains(&selected));
        assert!(targets.contains(&archived));
        assert!(!targets.contains(&kept));
        assert_eq!(empty_trash_count(&store), Some(2));

        let outcome = apply_edit(&mut store, None, targets, Edit::Delete);
        assert!(outcome.failed.is_none());
        assert!(!store.exists(selected));
        assert!(!store.exists(archived));
        assert!(store.exists(kept));
    }

    #[test]
    fn confirming_empty_trash_queues_one_delete_per_trash_message() {
        let mut entries = entries_of(&comail::intent::standard_folders(DID, CREATED_AT).unwrap());
        let trash_id = comail::ids::standard_folder_id(DID, comail::Role::Trash);
        let mut logicals = Vec::new();
        for seq in 0..3 {
            let raw = raw_message(seq, "Me <me@comail.at>");
            let at = format!("2026-12-0{}T10:00:00Z", seq + 1);
            let batch =
                comail::intent::store_inbound(DID, &raw, comail::BlobRef::for_message(&raw), &at)
                    .unwrap();
            let logical = match &batch.writes[0].1 {
                Record::Message(message) => message.logical_message_id.clone(),
                _ => unreachable!("an inbound store writes the message first"),
            };
            merge(&mut entries, &batch);
            logicals.push(logical);
        }
        for (ix, logical) in logicals.iter().take(2).enumerate() {
            let mailbox = comail::Mailbox::reduce(DID, entries.iter().cloned());
            let op = format!("move-trash-{ix}");
            let at = format!("2026-12-0{}T12:00:00Z", ix + 4);
            let change = comail::intent::change(
                DID,
                &mailbox.messages[logical],
                &op,
                &comail::Change::move_to(trash_id.clone()),
                &at,
                "snapshot",
            )
            .unwrap();
            merge(&mut entries, &change);
        }

        let dir = tempdir().unwrap();
        let mut cache = Cache::open(dir.path(), DID).unwrap();
        cache
            .replace_all(&snapshot(&entries, "3rev000000000"))
            .unwrap();
        let mut session = Session::for_test(cache);
        let mut store = fixtures::empty();
        session.project(&mut store, None).unwrap();

        let trash = store.mailbox_by_role(MailboxRole::Trash).id;
        let targets = trash_messages(&store);
        assert_eq!(targets.len(), 2);
        assert_eq!(
            store
                .messages_in(store.mailbox_by_role(MailboxRole::Inbox).id)
                .len(),
            1
        );

        let outcome = apply_edit(
            &mut store,
            Some(&mut session),
            targets.clone(),
            Edit::Delete,
        );
        assert!(outcome.queued);
        assert!(outcome.failed.is_none());

        let pending = session.report_data().pending;
        assert_eq!(pending.len(), targets.len());
        assert!(pending.iter().all(|note| note.change == "delete"));
        assert_eq!(
            pending
                .iter()
                .map(|note| note.logical.clone())
                .collect::<HashSet<_>>()
                .len(),
            targets.len()
        );

        session.project(&mut store, None).unwrap();
        assert!(store.messages_in(trash).is_empty());
    }
}
