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

use fixtures::{MailboxId, MailboxRole, MessageId};
use gpui_kit::*;

use crate::commands::{self, ArgKind, Cmd, Run, Step};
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
            Err(err) => self.notify_user(err, cx),
        }
    }

    /// Run a message window's pipeline here, on its message (`id`) rather
    /// than the selection. A picker it opens (move to folder…) opens in
    /// this window, which comes to the front for it.
    pub(crate) fn run_for(
        &mut self,
        id: MessageId,
        steps: Vec<Step>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.target_override = Some(id);
        self.run_steps(steps, window, cx);
        if self.palette_mode.is_some() {
            window.activate_window();
        }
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
                    cx.notify();
                    return;
                }
                Err(err) => {
                    self.notify_user(format!("{}: {err}", step.cmd.name()), cx);
                    break;
                }
            }
        }
        self.settle(cx);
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
                ArgKind::None => unreachable!(),
            };
            self.open_palette(mode, window, cx);
            return Ok(Flow::Paused);
        }
        use Cmd::*;
        match step.cmd {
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
                self.toggle_settings(cx);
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
            SendReport => {
                self.open_problem_dialog(cx);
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
            Quit => {
                cx.quit();
                Ok(Flow::Continue)
            }
        }
    }

    /// Show a short message in the status bar, and log it.
    pub(crate) fn notify_user(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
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
        } else if self.onboarding.is_some() {
            self.onboarding_dismiss(window, cx);
        } else if self.welcome.is_some() {
            self.welcome_dismiss(window, cx);
        } else if self.connection_open {
            self.close_connection_details(cx);
        } else if self.settings_open {
            self.close_settings(cx);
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
        let (remote, local): (Vec<MessageId>, Vec<MessageId>) = ids
            .into_iter()
            .filter(|&id| self.store.exists(id))
            .partition(|&id| self.account.as_ref().is_some_and(|a| a.owns(id)));

        if !local.is_empty() {
            let store = Rc::make_mut(&mut self.store);
            let mut changed = false;
            for id in local {
                changed |= match edit {
                    Edit::Seen(seen) => store.set_seen(id, seen),
                    Edit::Flagged(flagged) => store.set_flagged(id, flagged),
                    Edit::Move(to) => store.move_to(id, to),
                    Edit::Delete => store.destroy(id),
                };
            }
            if changed {
                self.store_changed();
            }
        }

        if remote.is_empty() {
            return Ok(Flow::Continue);
        }
        let change = match edit {
            Edit::Seen(seen) => comail::intent::Change::keyword("$seen", seen),
            Edit::Flagged(flagged) => comail::intent::Change::keyword("$flagged", flagged),
            Edit::Move(to) => {
                let folder = self
                    .account
                    .as_ref()
                    .and_then(|account| account.folder_id(to))
                    .ok_or("that folder isn't in your comail mailbox")?;
                comail::intent::Change::move_to(folder)
            }
            Edit::Delete => comail::intent::Change::delete(),
        };
        let mut queued = 0;
        let mut failed = None;
        for id in remote {
            // Nothing to write when it's already so: every write is two
            // permanent records.
            let message = self.store.message(id);
            let already = match edit {
                Edit::Seen(seen) => message.flags.seen == seen,
                Edit::Flagged(flagged) => message.flags.flagged == flagged,
                Edit::Move(to) => message.mailbox == to,
                Edit::Delete => false,
            };
            if already {
                continue;
            }
            let account = self.account.as_mut().expect("partitioned by account");
            match account.submit(id, &change) {
                Ok(()) => queued += 1,
                Err(reason) => failed = Some(reason),
            }
        }
        if queued > 0 {
            if let Some(account) = &self.account {
                account.push();
            }
            self.reproject_now();
        }
        match failed {
            Some(reason) => Err(reason),
            None => Ok(Flow::Continue),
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

    /// `Some(true)` collapses (or goes to the parent if already collapsed or
    /// a leaf), `Some(false)` expands (or goes to the first child), `None`
    /// toggles.
    fn fold_folder(&mut self, collapse: Option<bool>, cx: &mut Context<Self>) -> StepResult {
        let id = self.folder.ok_or("no folder open")?;
        let first_child = self.store.children(Some(id)).next().map(|m| m.id);
        let collapsed = self.collapsed.contains(&id);
        match (collapse, first_child) {
            (None, Some(_)) => self.toggle_collapsed(id, cx),
            (Some(true), Some(_)) if !collapsed => self.toggle_collapsed(id, cx),
            (Some(true), _) => {
                if let Some(parent) = self.store.mailbox(id).parent {
                    self.select_folder(parent, cx);
                }
            }
            (Some(false), Some(_)) if collapsed => self.toggle_collapsed(id, cx),
            (Some(false), Some(child)) => self.select_folder(child, cx),
            (_, None) => {}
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
