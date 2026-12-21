//! The window: a title bar over three panes (folders, messages, reader).
//!
//! The sidebar and the list keep their widths when the window resizes; only
//! the reading pane absorbs the change, so nothing to its left reflows.
//!
//! When the window gets too small for that, space is given up in order: the
//! list narrows towards its minimum (its saved width is kept, and comes back
//! when there's room), then the sidebar steps out of the split and toggling
//! it opens it over the list instead. Neither changes the saved layout.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use fixtures::{MailStore, MailboxId, MessageId};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Icon, h_flex,
    resizable::{ResizablePanelEvent, ResizableState, h_resizable, resizable_panel},
    tooltip::Tooltip,
    v_flex, window_paddings,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tracing::{debug, error, warn};

use crate::account::{AccountEvent, Config, Session};
use crate::band::Band;
use crate::commands::{Cmd, Step};
use crate::connection_status::{ConnectionStatus, Tone as StatusTone};
use crate::keymap::Keymap;
use crate::layout_state::{
    LIST_MAX, LIST_MIN, LayoutState, READER_MAX, READER_MIN, READER_THREE_PANE, SIDEBAR_MAX,
    SIDEBAR_MIN, px_f32,
};
use crate::message_list::options::RowOptions;
use crate::message_list::selection::{ClickKind, Selection};
use crate::message_list::{Entry, ListKey};
use crate::palette::PaletteMode;
use crate::problems::Problems;
use crate::spoken::{ReadingCaret, reading_document};
use crate::theme::{ActiveTokens as _, AppearanceSetting, TextRole as _};

/// The three panes, each with its own focus and key context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Folders,
    List,
    Reader,
}

const SAVE_DELAY: Duration = Duration::from_millis(400);
/// How long after the layout sets the list width its resize events are the
/// layout's, not a drag.
const SYNC_SETTLE: Duration = Duration::from_millis(500);
/// Height of the strip above each pane that shows which one has focus.
const FOCUS_STRIP: f32 = 3.;

pub struct Shell {
    pub(crate) store: Rc<MailStore>,
    /// The sign-in server, when this launch shows comail mail.
    pub(crate) comail: Option<Config>,
    /// The signed-in account, when there is one.
    pub(crate) account: Option<Session>,
    /// A sign-out is running.
    pub(crate) account_busy: bool,
    /// Dropping it cancels the running sign-in.
    pub(crate) sign_in_cancel: Option<tokio::sync::oneshot::Sender<()>>,
    /// The step the running sign-in is at, for the sign-in screen.
    pub(crate) sign_in_progress: Option<signin::Progress>,
    /// Counts sign-ins, so a cancelled one's late result is ignored.
    pub(crate) sign_in_attempt: u64,
    /// The worker's body queue, once it is open.
    pub(crate) body_requests: Option<mailsync::BodyRequests>,
    /// Messages whose body the reader has already asked for.
    pub(crate) requested_bodies: HashSet<MessageId>,
    /// The viewport size and pane width the layout last drew at, to log
    /// when they change (the frame's insets change the panes' width too).
    laid_out_at: Option<(Size<Pixels>, f32)>,
    /// The list width the layout last applied itself (`sync_list_width`),
    /// and when, so the resize events that follow aren't saved as the
    /// user's choice.
    list_synced: Option<(f32, Instant)>,
    pub(crate) layout: LayoutState,
    panes: Entity<ResizableState>,
    pub(crate) folder: Option<MailboxId>,
    pub(crate) selection: Selection,
    /// Narrow mode only: the sidebar is open over the list.
    pub(crate) sidebar_overlay: bool,
    /// The view settings menu in the status bar is open.
    pub(crate) settings_open: bool,
    /// The connection details popover in the status bar is open.
    pub(crate) connection_open: bool,
    /// The mail account picker's menu (top of the folder list).
    pub(crate) account_menu_open: bool,
    /// Keys moved focus or navigated a pane since the last mouse press in
    /// the panes: only then does the focused pane's strip light up (like
    /// CSS `:focus-visible`, c474031).
    pub(crate) keyboard_mode: bool,
    /// The connection and sync status the status bar widget renders.
    pub(crate) status: ConnectionStatus,
    /// Refreshes the widget's relative times and retry countdown.
    status_task: Option<Task<()>>,
    pub(crate) list_state: ListState,
    pub(crate) list_key: Option<ListKey>,
    pub(crate) entries: Rc<Vec<Entry>>,
    /// Each entry's place among the messages, for assistive technology.
    pub(crate) entry_index: Rc<Vec<crate::message_list::EntryIndex>>,
    pub(crate) message_count: usize,
    /// Folder groups folded away in the sidebar.
    pub(crate) collapsed: HashSet<MailboxId>,
    /// The reading pane's scroll position and open body.
    pub(crate) reader: crate::reader::ReaderState,
    /// Messages open in windows of their own; closed ones drop out when the
    /// next one opens.
    pub(crate) message_windows: Vec<(
        AnyWindowHandle,
        WeakEntity<crate::message_window::MessageWindow>,
    )>,
    /// Messages being written; closed ones drop out when the next one opens.
    pub(crate) compose_windows: Vec<(
        AnyWindowHandle,
        WeakEntity<crate::compose_window::ComposeWindow>,
    )>,
    /// The dialog about a message that could not be sent, while it is open,
    /// and the ones it already asked about.
    pub(crate) failed_send: Option<crate::confirm::Confirm>,
    pub(crate) failed_seen: HashSet<String>,
    /// The dialog about local mail that could not be opened.
    pub(crate) open_failure: Option<crate::confirm::Confirm>,
    /// New versions, in a release build.
    pub(crate) updates: Option<crate::updates::Updates>,
    /// Quitting already said that a message is still on its way out.
    pub(crate) quit_warned: bool,
    /// Bumped for a message each time its body arrives, so a message window
    /// knows to parse it again.
    pub(crate) body_versions: HashMap<MessageId, u64>,
    /// While a message window's command runs here: the message it acts on,
    /// in place of the selection. Cleared when the pipeline ends.
    pub(crate) target_override: Option<MessageId>,
    /// The message the reading pane last marked read on opening.
    pub(crate) auto_read: Option<MessageId>,
    /// The title bar's search box, and the results that replace the folder
    /// in the list while a search is on.
    pub(crate) search: crate::search::SearchState,
    /// Bumped when the store changes, so the list rebuilds its entries.
    pub(crate) list_revision: u64,
    /// A message to scroll into view on the next frame.
    pub(crate) reveal: Option<MessageId>,
    pub(crate) keymap: Rc<Keymap>,
    pub(crate) palette: Entity<gpui_kit::component::command::CommandState>,
    pub(crate) palette_mode: Option<PaletteMode>,
    /// The pane to focus again when the palette closes.
    pub(crate) palette_return: Option<Pane>,
    /// A short message in the status bar (a failed command, a reload).
    pub(crate) notice: Option<SharedString>,
    pub(crate) notice_task: Option<Task<()>>,
    /// What screen readers hear without focus moving.
    pub(crate) announcer: crate::announcer::Announcer,
    /// What the running pipeline's steps did, said once it ends.
    pub(crate) results: Vec<String>,
    /// The running pipeline is the app's own (marking an opened message
    /// read), so its results aren't said.
    pub(crate) quiet: bool,
    /// The problem dialog: faults waiting to go in a report, and which kinds
    /// it already showed this run.
    pub(crate) problems: Problems,
    /// The dialog holds focus while it is open.
    pub(crate) problem_focus: FocusHandle,
    /// The report dialog's text box, and the type it was made for.
    pub(crate) problem_message: Option<(
        mailsync::ReportType,
        Entity<gpui_kit::component::input::TextareaState>,
    )>,
    /// The empty-trash dialog: how many messages Trash held when it opened,
    /// while the dialog is open.
    pub(crate) empty_trash: Option<usize>,
    /// The empty-trash dialog holds focus while it is open.
    pub(crate) empty_trash_focus: FocusHandle,
    /// The empty-trash dialog's buttons, tab stops inside its focus trap.
    pub(crate) empty_trash_cancel_focus: FocusHandle,
    pub(crate) empty_trash_delete_focus: FocusHandle,
    /// The open popup menu's keyboard focus (View settings or mail
    /// accounts; one at a time), its cursor, and what had the keyboard
    /// before it opened (`popup_menu.rs`).
    pub(crate) menu_focus: FocusHandle,
    pub(crate) menu_cursor: usize,
    pub(crate) menu_return: Option<FocusHandle>,
    /// The reading pane's caret, for screen readers.
    reading_caret: ReadingCaret,
    /// A background send of the reports a failed send left on disk.
    pub(crate) reports_flushing: bool,
    /// The sign-in screen, while it is up (`sign_in_screen`).
    pub(crate) sign_in: Option<crate::sign_in_screen::SignInScreen>,
    /// Adding an account after sign-in, or an added one that stopped
    /// (`account_dialog`).
    pub(crate) onboarding: Option<crate::account_dialog::Onboarding>,
    pub(crate) onboarding_error: Option<SharedString>,
    /// Bumped per mailbox lookup: a result for an older one is dropped.
    pub(crate) onboarding_attempt: u64,
    pub(crate) address_box: Option<crate::account_dialog::AddressBox>,
    /// The address given when the open account was added, if any. The
    /// config's `address` wins over it.
    pub(crate) added_address: Option<String>,
    /// Why the last sign-in from the sign-in screen failed, shown there.
    pub(crate) welcome_error: Option<SharedString>,
    /// "Not now": no sign-in screen for the rest of this run, until a
    /// sign-out leaves nobody signed in again.
    pub(crate) welcome_dismissed: bool,
    /// While a pipeline runs: the folder and position of the cursor when it
    /// started, so the next message can be selected after a move.
    pub(crate) settle_from: Option<(Option<MailboxId>, usize)>,
    focus: FocusHandle,
    pub(crate) folders_focus: FocusHandle,
    pub(crate) list_focus: FocusHandle,
    pub(crate) reader_focus: FocusHandle,
    save_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// What startup found besides an opened account.
pub struct Startup {
    /// The restored account whose mailbox the user added, started.
    pub account: Option<Session>,
    /// A stored sign-in whose mailbox isn't added yet: discovery runs once
    /// the window is open.
    pub discover: Option<signin::SignedIn>,
    /// The address given when the restored account was added.
    pub added_address: Option<String>,
    /// The restored account's local mail could not be opened.
    pub open_failure: Option<crate::store_dialog::OpenFailure>,
    /// In a release build.
    pub updates: Option<crate::updates::Updates>,
}

impl Shell {
    pub fn new(
        store: Rc<MailStore>,
        comail: Option<Config>,
        startup: Startup,
        layout: LayoutState,
        keymap: Rc<Keymap>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let panes = cx.new(|_| ResizableState::default());
        let folder = layout
            .folder
            .as_deref()
            .and_then(|path| find_folder(&store, path))
            .or_else(|| {
                store
                    .mailboxes()
                    .iter()
                    .find(|mailbox| mailbox.role == Some(fixtures::MailboxRole::Inbox))
                    .or_else(|| store.mailboxes().first())
                    .map(|mailbox| mailbox.id)
            });

        let subscriptions = vec![
            cx.subscribe_in(
                &panes,
                window,
                |this, panes, _: &ResizablePanelEvent, _, cx| {
                    this.remember_pane_sizes(panes.read(cx).sizes().clone(), cx);
                },
            ),
            cx.observe_window_appearance(window, |_, window, cx| {
                crate::theme::set_os_appearance(
                    crate::theme::os_appearance(window.appearance()),
                    cx,
                );
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                let bounds = window.bounds();
                let viewport = window.viewport_size();
                debug!(
                    state = match window.window_bounds() {
                        WindowBounds::Windowed(_) => "windowed",
                        WindowBounds::Maximized(_) => "maximized",
                        WindowBounds::Fullscreen(_) => "fullscreen",
                    },
                    width = f32::from(bounds.size.width),
                    height = f32::from(bounds.size.height),
                    viewport_width = f32::from(viewport.width),
                    viewport_height = f32::from(viewport.height),
                    scale = window.scale_factor(),
                    "window bounds changed"
                );
                this.layout.set_window_bounds(window.window_bounds());
                this.schedule_save(cx);
            }),
            cx.on_app_quit(|this, _| {
                this.layout.save();
                this.install_update();
                async {}
            }),
            // Closing the window releases this before the app quits.
            cx.on_release(|this, _| {
                this.layout.save();
                this.install_update();
            }),
        ];

        crate::reader_timing::watch_frames(window);
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            this.update(cx, |this, cx| this.may_quit(cx))
                .unwrap_or(true)
        });
        let focus = cx.focus_handle();
        let list_focus = cx.focus_handle();
        window.focus(&list_focus, cx);
        let palette = Self::new_palette(window, cx);
        let errors = keymap.errors.clone();
        // The window itself holds focus after a click outside the panes
        // (the title bar, the status bar); hand it to the list so the pane
        // keys keep working.
        let redirect = cx.on_focus(&focus, window, |this: &mut Self, window, cx| {
            this.list_focus.focus(window, cx);
        });

        let mut this = Self {
            store,
            comail,
            account: None,
            account_busy: false,
            sign_in_cancel: None,
            sign_in_progress: None,
            sign_in_attempt: 0,
            body_requests: None,
            requested_bodies: HashSet::new(),
            laid_out_at: None,
            list_synced: None,
            layout,
            panes,
            folder,
            selection: Selection::default(),
            sidebar_overlay: false,
            settings_open: false,
            connection_open: false,
            account_menu_open: false,
            keyboard_mode: false,
            status: ConnectionStatus::new(),
            status_task: None,
            list_state: ListState::new(0, ListAlignment::Top, px(200.)),
            list_key: None,
            entries: Rc::new(Vec::new()),
            entry_index: Rc::new(Vec::new()),
            message_count: 0,
            collapsed: HashSet::new(),
            reader: crate::reader::ReaderState::default(),
            message_windows: Vec::new(),
            compose_windows: Vec::new(),
            failed_send: None,
            failed_seen: HashSet::new(),
            open_failure: None,
            updates: startup.updates,
            quit_warned: false,
            body_versions: HashMap::new(),
            target_override: None,
            auto_read: None,
            search: Self::new_search(window, cx),
            list_revision: 0,
            reveal: None,
            keymap,
            palette,
            palette_mode: None,
            palette_return: None,
            notice: None,
            notice_task: None,
            announcer: Default::default(),
            results: Vec::new(),
            quiet: false,
            problems: Problems::new(),
            sign_in: None,
            onboarding: None,
            onboarding_error: None,
            onboarding_attempt: 0,
            address_box: None,
            added_address: startup.added_address,
            welcome_error: None,
            welcome_dismissed: false,
            problem_focus: cx.focus_handle(),
            problem_message: None,
            empty_trash: None,
            empty_trash_focus: cx.focus_handle(),
            empty_trash_cancel_focus: cx.focus_handle().tab_stop(true),
            empty_trash_delete_focus: cx.focus_handle().tab_stop(true),
            menu_focus: cx.focus_handle(),
            menu_cursor: 0,
            menu_return: None,
            reading_caret: ReadingCaret::default(),
            reports_flushing: false,
            settle_from: None,
            focus,
            folders_focus: cx.focus_handle(),
            list_focus,
            reader_focus: cx.focus_handle(),
            save_task: None,
            _subscriptions: subscriptions.into_iter().chain([redirect]).collect(),
        };
        if let Some(first) = errors.first() {
            for e in &errors {
                warn!(error = %e, "config");
            }
            this.notice = Some(format!("Settings: {first}").into());
        }
        if let Some(account) = startup.account {
            this.attach_account(account, cx);
        } else if let Some(signed) = startup.discover {
            // Signed in, but the mailbox isn't added yet: look for it.
            this.discover_account(signed, cx);
        } else if let Some(failure) = startup.open_failure {
            this.show_open_failure(&failure, cx);
        } else if this.comail.is_some() {
            this.notice = Some("Not signed in: use “Sign in” at the top right".into());
        }
        this.start_update_checks(cx);
        #[cfg(debug_assertions)]
        this.preview_sign_in();
        // Relative sync times (every 30 s) and the offline retry countdown
        // (every second while offline), not a per-frame timer.
        this.status_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let delay = match this.update(cx, |this, cx| {
                    cx.notify();
                    this.status.refresh_delay()
                }) {
                    Ok(delay) => delay,
                    Err(_) => break,
                };
                cx.background_executor().timer(delay).await;
            }
        }));
        this
    }

    /// The question on top, if one is open.
    pub(crate) fn modal(&self) -> Option<&crate::confirm::Confirm> {
        let update = self.updates.as_ref().and_then(|u| u.dialog.as_ref());
        self.open_failure
            .as_ref()
            .or(update)
            .or(self.failed_send.as_ref())
    }

    /// Take `account`'s events and keep it as the current account.
    pub(crate) fn attach_account(&mut self, mut account: Session, cx: &mut Context<Self>) {
        let pending = account.pending_count();
        self.status.reset_signed_in(pending);
        if let Some(events) = account.take_events() {
            cx.spawn(async move |this, cx| {
                let mut events = events;
                while let Some(event) = events.recv().await {
                    if this
                        .update(cx, |this, cx| this.account_event(event, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        self.body_requests = None;
        self.requested_bodies.clear();
        self.account = Some(account);
        self.halt_if_too_old(cx);
        // One that failed before the user could be told, or that they put off.
        self.failed_send = None;
        self.failed_seen.clear();
        self.show_failed_send(cx);
    }

    /// Show what the account's store holds now: confirmed state with the
    /// pending changes on top.
    pub(crate) fn reproject(&mut self, cx: &mut Context<Self>) {
        let Some(account) = &mut self.account else {
            return;
        };
        let address = self
            .keymap
            .address
            .clone()
            .or_else(|| self.added_address.clone());
        let store = Rc::make_mut(&mut self.store);
        if let Err(error) = account.project(store, address.as_deref()) {
            self.notify_user(format!("the local mail could not be read: {error}"), cx);
            return;
        }
        let pending = account.pending_count();
        self.status.set_pending(pending);
        self.store_changed();
        cx.notify();
    }

    /// [`Shell::reproject`] where there is no `cx` (a command step); the
    /// command's own `cx.notify()` repaints.
    pub(crate) fn reproject_now(&mut self) {
        let Some(account) = &mut self.account else {
            return;
        };
        let address = self
            .keymap
            .address
            .clone()
            .or_else(|| self.added_address.clone());
        let store = Rc::make_mut(&mut self.store);
        match account.project(store, address.as_deref()) {
            Ok(()) => {
                let pending = account.pending_count();
                self.status.set_pending(pending);
                self.store_changed();
            }
            Err(error) => error!(error = %error, "the local mail could not be read"),
        }
    }

    /// What the sync worker told us: refresh the store, the list and the
    /// reader, or say what needs attention.
    fn account_event(&mut self, event: AccountEvent, cx: &mut Context<Self>) {
        debug!(event = ?event, "mailsync event");
        match event {
            AccountEvent::Ready(requests, changes) => {
                self.body_requests = Some(requests);
                if let Some(account) = &mut self.account {
                    account.set_changes(changes);
                    // Anything queued before the worker opened.
                    account.push();
                }
                // Let the open reader ask again now that the worker is here.
                self.requested_bodies.clear();
                cx.notify();
            }
            AccountEvent::Failed(message) => self.notify_user(message, cx),
            AccountEvent::Identity(identity) => {
                if let Some(account) = &mut self.account {
                    account.set_identity(identity);
                }
                cx.notify();
            }
            AccountEvent::Sync(event) => {
                self.status.apply(&event, Instant::now());
                cx.notify();
                match event {
                    // Only a lapsed session needs the user; everything else is
                    // retried by the worker or settled by sync, and is in the log.
                    // A dropped change just shows the confirmed state again.
                    mailsync::Event::Synced { .. } => {
                        self.reproject(cx);
                        self.flush_reports(cx);
                    }
                    mailsync::Event::WriteRejected { .. }
                    | mailsync::Event::Changed
                    | mailsync::Event::WriteConfirmed { .. }
                    | mailsync::Event::WriteCorrected { .. } => self.reproject(cx),
                    // A bug: the view has already reverted if it was a write, and
                    // the dialog asks for a report.
                    mailsync::Event::Fault(fault) => self.fault(fault, cx),
                    // Gone for good (the space, the account): offer to remove it.
                    mailsync::Event::MailboxUnavailable { kind } => {
                        self.mailbox_unavailable(kind, cx)
                    }
                    mailsync::Event::BodyArrived { cid } => {
                        let Some(account) = &mut self.account else {
                            return;
                        };
                        let changed = {
                            let store = Rc::make_mut(&mut self.store);
                            account.refresh_body(store, &cid)
                        };
                        if changed.is_empty() {
                            return;
                        }
                        self.store_changed();
                        for &id in &changed {
                            *self.body_versions.entry(id).or_default() += 1;
                        }
                        let reading = self.reading();
                        if reading.is_some_and(|id| changed.contains(&id)) {
                            // The reader rebuilds from the body that just arrived.
                            self.reader.mail = None;
                            if let Some(id) = reading {
                                self.requested_bodies.remove(&id);
                            }
                        }
                        cx.notify();
                    }
                    mailsync::Event::SignInNeeded => self.session_lapsed(cx),
                    // The relay takes it from here: delivery is said when
                    // its result comes back.
                    mailsync::Event::MessageSubmitted { .. } => {
                        self.quit_warned = false;
                        self.notify_user("Message handed to comail for delivery", cx)
                    }
                    mailsync::Event::MessageDelivered { .. } => {
                        self.notify_user("Message delivered", cx)
                    }
                    mailsync::Event::MessageFailed { .. } => {
                        self.quit_warned = false;
                        self.show_failed_send(cx)
                    }
                    // Progress is only a count; the store's changes come with
                    // `BodyArrived`.
                    _ => {}
                }
            }
        }
    }

    pub(crate) fn pane_focus(&self, pane: Pane) -> &FocusHandle {
        match pane {
            Pane::Folders => &self.folders_focus,
            Pane::List => &self.list_focus,
            Pane::Reader => &self.reader_focus,
        }
    }

    /// The pane that has focus, or holds it (the palette is not a pane).
    pub(crate) fn focused_pane(&self, window: &Window, cx: &App) -> Option<Pane> {
        [Pane::Folders, Pane::List, Pane::Reader]
            .into_iter()
            .find(|&p| self.pane_focus(p).contains_focused(window, cx))
    }

    /// The store changed under the list.
    pub(crate) fn store_changed(&mut self) {
        self.list_revision += 1;
        self.refresh_search();
    }

    /// The messages the list shows, in its order: the search's results, or
    /// the open folder's.
    pub(crate) fn list_order(&self) -> &[MessageId] {
        match (&self.search.results, self.folder) {
            (Some(results), _) => &results.ids,
            (None, Some(folder)) => self.store.messages_in(folder),
            (None, None) => &[],
        }
    }

    /// Ask the sync worker for a comail message's body, once per open.
    pub(crate) fn request_body(&mut self, id: MessageId) {
        if !self.requested_bodies.insert(id) {
            return;
        }
        let Some(cid) = self
            .account
            .as_ref()
            .and_then(|account| account.body_cid(id))
            .map(str::to_owned)
        else {
            return;
        };
        if let Some(requests) = &self.body_requests {
            requests.request(cid);
        }
    }

    /// Width the panes can use: the window minus the client-side frame.
    fn pane_width(window: &Window) -> f32 {
        let frame = window_paddings(window);
        px_f32(window.viewport_size().width - frame.left - frame.right) - 2.
    }

    /// Too narrow for a reading pane beside the folders and the list: the
    /// window shows the folders and the list, and a message opens in a
    /// window of its own.
    pub(crate) fn is_narrow(&self, window: &Window) -> bool {
        Self::pane_width(window) < self.layout.sidebar_width + LIST_MIN + READER_THREE_PANE
    }

    /// Whether the reading pane is in the split right now.
    pub(crate) fn reader_docked(&self, window: &Window) -> bool {
        !self.is_narrow(window)
    }

    /// Room for the sidebar beside the list at its minimum; narrower, the
    /// sidebar opens over the list.
    fn sidebar_fits(&self, window: &Window) -> bool {
        Self::pane_width(window) >= self.layout.sidebar_width + LIST_MIN
    }

    /// Whether the sidebar is one of the split's panes right now.
    fn sidebar_docked(&self, window: &Window) -> bool {
        !self.layout.sidebar_collapsed && self.sidebar_fits(window)
    }

    /// The widest the list may be this frame while leaving the reader its
    /// minimum. Capping the range rather than resizing keeps the stored size,
    /// so the list returns to it once the window is wide enough again.
    fn list_max(&self, window: &Window) -> f32 {
        // With the sidebar docked the reader keeps its three-pane width;
        // without it, only its hard minimum.
        let (sidebar, reader) = if self.sidebar_docked(window) {
            (self.layout.sidebar_width, READER_THREE_PANE)
        } else {
            (0., READER_MIN)
        };
        (Self::pane_width(window) - sidebar - reader).clamp(LIST_MIN, LIST_MAX)
    }

    /// The list's width this frame: the saved width (capped so the reader
    /// keeps its minimum), or, when the window is wide, everything the
    /// reader can't use beyond `READER_MAX`. Extra width goes to the list,
    /// not to blank space beside the message.
    fn list_target(&self, window: &Window) -> f32 {
        let sidebar = if self.sidebar_docked(window) {
            self.layout.sidebar_width
        } else {
            0.
        };
        let fit = self.layout.list_width.min(self.list_max(window));
        fit.max(Self::pane_width(window) - sidebar - READER_MAX)
    }

    /// Put the list at its target width when the split has it elsewhere: the
    /// window grew or shrank, or it first laid out while capped. The resize
    /// event this sends doesn't overwrite the saved width
    /// (`remember_pane_sizes` skips the width recorded in `list_synced`).
    fn sync_list_width(&mut self, target: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&have) = self.panes.read(cx).sizes().get(1) else {
            return;
        };
        if (px_f32(have) - target).abs() > 0.5 {
            debug!(
                from = px_f32(have),
                to = target,
                "list width set by the layout"
            );
            self.list_synced = Some((target, Instant::now()));
            let panes = self.panes.clone();
            window.defer(cx, move |window, cx| {
                panes.update(cx, |panes, cx| {
                    panes.resize_panel(1, px(target), window, cx)
                });
            });
        }
    }

    fn remember_pane_sizes(&mut self, sizes: Vec<Pixels>, cx: &mut Context<Self>) {
        // Hidden panels keep a slot in `sizes`, so indices are stable:
        // 0 sidebar, 1 list, 2 reader. A hidden sidebar reports zero.
        if let Some(&w) = sizes.first().filter(|w| px_f32(**w) >= SIDEBAR_MIN) {
            self.layout.sidebar_width = px_f32(w).min(SIDEBAR_MAX);
        }
        // A width the layout applied itself (the window's surplus, or a cap)
        // is not one the user chose: only a drag changes the saved width.
        // The split can pass through other widths on its way to the target
        // (the reader's minimum pushes back for a frame), so any event soon
        // after the layout set it counts as the layout's.
        let synced = self.list_synced.is_some_and(|(target, at)| {
            at.elapsed() < SYNC_SETTLE
                || sizes
                    .get(1)
                    .is_some_and(|w| (px_f32(*w) - target).abs() <= 0.5)
        });
        debug!(
            sidebar = sizes.first().map_or(0., |w| px_f32(*w)),
            list = sizes.get(1).map_or(0., |w| px_f32(*w)),
            reader = sizes.get(2).map_or(0., |w| px_f32(*w)),
            synced,
            "panes resized"
        );
        // Without a reading pane (a narrow window) the list fills the
        // window: not a width to keep either.
        let reader_shown = sizes.get(2).is_some_and(|w| px_f32(*w) > 0.);
        if let Some(&w) = sizes.get(1).filter(|w| px_f32(**w) >= LIST_MIN)
            && !synced
            && reader_shown
        {
            self.layout.list_width = px_f32(w).min(LIST_MAX);
        }
        self.schedule_save(cx);
    }

    /// Writes the layout once things have been still for a moment, so a drag
    /// or a window resize saves once rather than every frame.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, _| this.layout.save()).ok();
        }));
    }

    pub(crate) fn set_keyboard_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.keyboard_mode != on {
            self.keyboard_mode = on;
            cx.notify();
        }
    }

    /// The folder list is showing, docked or over the list.
    pub(crate) fn sidebar_open(&self, window: &Window) -> bool {
        self.sidebar_docked(window) || self.sidebar_overlay
    }

    pub(crate) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Focus can't stay in a pane that is going away.
        if self.sidebar_open(window) && self.focused_pane(window, cx) == Some(Pane::Folders) {
            self.list_focus.focus(window, cx);
        }
        if !self.sidebar_fits(window) {
            self.sidebar_overlay = !self.sidebar_overlay;
        } else {
            self.layout.sidebar_collapsed = !self.layout.sidebar_collapsed;
            self.schedule_save(cx);
        }
        cx.notify();
    }

    pub(crate) fn select_folder(&mut self, id: MailboxId, cx: &mut Context<Self>) {
        self.settle_from = None;
        self.sidebar_overlay = false;
        // Picking a folder ends a search, even the folder already open.
        if self.search.results.is_some() {
            self.end_search();
            self.selection.clear();
        }
        if self.folder != Some(id) {
            self.folder = Some(id);
            self.selection.clear();
            self.layout.folder = Some(folder_path(&self.store, id));
            self.schedule_save(cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_collapsed(&mut self, id: MailboxId, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        cx.notify();
    }

    pub(crate) fn row_options(&self) -> RowOptions {
        self.layout.rows
    }

    pub(crate) fn toggle_density(&mut self, cx: &mut Context<Self>) {
        self.layout.rows.density = self.layout.rows.density.toggled();
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn set_text_scale(&mut self, percent: u16, cx: &mut Context<Self>) {
        self.layout.text_scale = crate::theme::set_text_scale(percent, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Remembers an appearance the theme module has already applied.
    pub(crate) fn set_appearance_setting(
        &mut self,
        value: AppearanceSetting,
        cx: &mut Context<Self>,
    ) {
        self.layout.appearance = value;
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn click_message(&mut self, id: MessageId, kind: ClickKind, cx: &mut Context<Self>) {
        let before = self.selection.primary();
        let order = self.list_order().to_vec();
        self.selection.click(id, kind, &order);
        if self.selection.primary() != before {
            self.reader.scroll_to_top();
        }
        cx.notify();
    }

    /// The message the reader shows, when exactly that one is in view.
    pub(crate) fn reading(&self) -> Option<MessageId> {
        self.selection.primary()
    }

    /// The reading pane's accessible name: the open message's subject, or
    /// what the pane shows instead.
    fn reader_name(&self) -> SharedString {
        match (self.selection.len(), self.reading()) {
            (n, _) if n > 1 => format!("{n} messages selected").into(),
            (_, Some(id)) => {
                let subject = &self.store.message(id).subject;
                if subject.is_empty() {
                    "(no subject)".into()
                } else {
                    subject.clone().into()
                }
            }
            (_, None) => "No message selected".into(),
        }
    }

    fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let docked = self.sidebar_docked(window);
        let t = cx.tokens();
        let tb = t.components.title_bar.clone();
        let ui = t.typography.ui.clone();
        let radius = t.shape.radius_md;

        // The brand sits over the sidebar so the search lines up with the
        // list, as in the approved comp.
        let brand_width = if docked {
            px(self.layout.sidebar_width)
        } else {
            px(0.)
        };

        let this = cx.entity().downgrade();
        let tip = match self.keymap.shortcut("compose") {
            Some(keys) => format!("New message ({keys})"),
            None => "New message".to_owned(),
        };

        Band::new()
            .on_close(move |_, cx| {
                this.update(cx, |this, cx| this.may_quit(cx))
                    .unwrap_or(true)
            })
            .child(
                h_flex()
                    .flex_none()
                    .min_w(brand_width)
                    .h_full()
                    .pl_2()
                    .pr_3()
                    .gap_1()
                    .child(h_flex().pl_1().child({
                        let (w, h) = crate::assets::BRAND_MARK_SIZE;
                        Icon::empty()
                            .path(crate::assets::BRAND_MARK)
                            .w(px(w))
                            .h(px(h))
                            .text_color(tb.icon)
                    })),
            )
            // The search spans the message list's column: as wide as the
            // list pane when the reader is beside it, else the rest of the
            // band. So it is never short on a small screen, and lines up
            // with what it searches.
            .map(|bar| {
                let column = h_flex().h_full().items_center().pr_3();
                match self.search_column_width(window, cx) {
                    Some(w) => bar
                        .child(
                            column
                                .flex_none()
                                .w(w)
                                .child(self.render_search_box(window, cx)),
                        )
                        .child(div().flex_1()),
                    None => bar.child(column.flex_1().child(self.render_search_box(window, cx))),
                }
            })
            .child(
                h_flex().flex_none().h_full().items_center().pr_3().child(
                    h_flex()
                        .id("title-compose")
                        .role(Role::Button)
                        .aria_label("New message")
                        .size(px(32.))
                        .justify_center()
                        .rounded(radius)
                        .text_color(tb.icon)
                        .cursor_pointer()
                        .hover(|s| s.bg(tb.control_hover))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(Icon::new(IconName::SquarePen).size(px(18.)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run_steps(vec![Step::new(Cmd::Compose)], window, cx)
                        })),
                ),
            )
            // Nobody signed in: the account's place is a button that brings
            // the sign-in screen back (after "Not now" or Esc).
            // The account's place: the mail account is named at the top of
            // the folder list and the Atmosphere identity in the status bar,
            // so the band keeps only "Sign in" for when nobody is.
            .when(self.comail.is_some() && self.account.is_none(), |bar| {
                bar.child(
                    h_flex().flex_none().h_full().items_center().pr_3().child(
                        h_flex()
                            .id("title-sign-in")
                            .role(Role::Button)
                            .aria_label("Sign in")
                            .h(px(32.))
                            .px_3()
                            .gap_2()
                            .items_center()
                            .rounded(radius)
                            .border_1()
                            .border_color(tb.control_border)
                            .text_color(tb.text)
                            .text_role(&ui.body)
                            .cursor_pointer()
                            .hover(|s| s.bg(tb.control_hover))
                            .child("Sign in")
                            .on_click(cx.listener(|this, _, _, cx| this.open_welcome(cx))),
                    ),
                )
            })
    }

    /// Folder status on the left, connection status and view controls on the
    /// right.
    fn render_status_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let sb = t.components.status_bar.clone();
        let ui = t.typography.ui.clone();
        let radius = t.shape.radius_sm;
        let status = self.folder.map(|id| {
            let m = self.store.mailbox(id);
            let total = match m.total {
                1 => "1 message".to_owned(),
                n => format!("{} messages", group_thousands(n)),
            };
            match m.unread {
                0 => total,
                n => format!("{} unread · {total}", group_thousands(n)),
            }
        });
        let (title, status) = match &self.search.results {
            Some(results) => {
                let found = match results.total {
                    0 => "no results".to_owned(),
                    1 => "1 result".to_owned(),
                    n => format!("{} results", group_thousands(n as u32)),
                };
                // Typing in the box, the way on to the results isn't obvious.
                let onward = if results.total > 0 && self.search.focused(window, cx) {
                    " · Enter, Tab or ↓ goes to them"
                } else {
                    ""
                };
                let back = self
                    .folder
                    .map(|id| {
                        format!(
                            " · Esc in the box returns to {}",
                            self.store.mailbox(id).name
                        )
                    })
                    .unwrap_or_default();
                (
                    Some("Search".to_owned()),
                    Some(format!("{found}{onward}{back}")),
                )
            }
            None => (
                self.folder.map(|id| self.store.mailbox(id).name.clone()),
                status,
            ),
        };
        let status = self.notice.clone().map(String::from).or(status);
        let hover = sb.control_hover;
        // Synthetic mode has no account server, so no connection widget: a
        // quiet label says so instead.
        let connection = self.comail.as_ref().map(|_| {
            let now = Instant::now();
            let tone = match self.status.tone(now) {
                StatusTone::Ok => sb.ok,
                StatusTone::Busy => sb.busy,
                StatusTone::Warning => sb.warning,
                StatusTone::Error => sb.error,
            };
            (self.status.label(now), tone)
        });
        let identity = self.status_identity();
        let avatar_tone = t.avatar;
        let control = move |id: &'static str| {
            h_flex()
                .id(id)
                .h_full()
                .px_2()
                .gap_1p5()
                .rounded(radius)
                .text_color(sb.icon)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
        };

        h_flex()
            .flex_none()
            .w_full()
            .h(t.density.status_bar_height)
            .px_3()
            .gap_2()
            .bg(sb.background)
            .border_t_1()
            .border_color(sb.border)
            .text_role(&ui.caption)
            .text_color(sb.secondary_text)
            .when_some(title, |bar, title| {
                bar.child(
                    div()
                        .flex_none()
                        .text_color(sb.text)
                        .font_weight(ui.caption.strong())
                        .child(title),
                )
            })
            .when_some(status, |bar, status| {
                bar.child(div().flex_1().min_w_0().truncate().child(status))
            })
            .child(
                h_flex()
                    .flex_none()
                    .h_full()
                    .py_0p5()
                    .gap_1()
                    .when_some(
                        self.updates.as_ref().and_then(|updates| updates.label()),
                        |row, label| {
                            row.child(
                                control("update")
                                    .role(Role::Button)
                                    .aria_label(label.clone())
                                    .text_color(sb.text)
                                    .child(label)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.show_update_dialog(cx)),
                                    ),
                            )
                        },
                    )
                    .when_some(connection, |row, (label, color)| {
                        row.child(
                            control("connection")
                                .role(Role::Button)
                                .aria_label(format!("Connection: {label}"))
                                .aria_expanded(self.connection_open)
                                .when(self.connection_open, |c| c.bg(hover))
                                .child(div().flex_none().size(px(7.)).rounded_full().bg(color))
                                .child(div().text_color(color).child(label))
                                .when(!self.connection_open, |c| {
                                    c.tooltip(|window, cx| {
                                        Tooltip::new("Connection details").build(window, cx)
                                    })
                                })
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.toggle_connection_details(cx)
                                    }),
                                ),
                        )
                    })
                    .when(self.comail.is_none(), |row| {
                        row.child(
                            div()
                                .px_2()
                                .text_color(sb.secondary_text)
                                .child("Offline demo"),
                        )
                    })
                    .child(
                        control("settings")
                            .role(Role::Button)
                            .aria_label("View settings")
                            .aria_expanded(self.settings_open)
                            .when_some(self.keymap.shortcut("view-settings"), |c, keys| {
                                c.aria_keyshortcuts(keys)
                            })
                            .when(self.settings_open, |c| c.bg(hover))
                            .child(Icon::new(assets::IconName::Settings2).size(px(14.)))
                            .child("View")
                            // No tooltip over its own open menu.
                            .when(!self.settings_open, |c| {
                                c.tooltip(|window, cx| {
                                    Tooltip::new("View settings").build(window, cx)
                                })
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)),
                            ),
                    )
                    // The Atmosphere account, last: its avatar and handle.
                    // Clicking opens the connection details, which name the
                    // mail address too.
                    .when_some(identity, |row, identity| {
                        let tooltip: SharedString =
                            format!("Signed in as {}", identity.handle).into();
                        let avatar = match identity.avatar {
                            Some(image) => img(image)
                                .flex_none()
                                .size(px(18.))
                                .rounded_full()
                                .into_any_element(),
                            None => div()
                                .flex_none()
                                .size(px(18.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(hsla(
                                    identity.hue,
                                    f32::from(avatar_tone.saturation) / 100.,
                                    f32::from(avatar_tone.lightness) / 100.,
                                    1.,
                                ))
                                .text_color(avatar_tone.text)
                                .text_size(px(10.))
                                .font_weight(ui.caption.strong())
                                .child(identity.initials)
                                .into_any_element(),
                        };
                        let handle = div().text_color(sb.text).child(identity.handle);
                        // The demo's identity is only shown; a real one
                        // opens the connection details.
                        if self.comail.is_none() {
                            return row.child(
                                h_flex()
                                    .h_full()
                                    .px_2()
                                    .gap_1p5()
                                    .child(avatar)
                                    .child(handle),
                            );
                        }
                        row.child(
                            control("identity")
                                .role(Role::Button)
                                .aria_label(tooltip.clone())
                                .aria_expanded(self.connection_open)
                                .child(avatar)
                                .child(handle)
                                .when(self.connection_open, |c| c.bg(hover))
                                .when(!self.connection_open, |c| {
                                    c.tooltip(move |window, cx| {
                                        Tooltip::new(tooltip.clone()).build(window, cx)
                                    })
                                })
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.toggle_connection_details(cx)
                                    }),
                                ),
                        )
                    }),
            )
    }

    /// The mailbox's own address as the app knows it, and how sure it is.
    pub(crate) fn mail_address_label(&self) -> SharedString {
        let me = self.store.me();
        if self.comail.is_none() {
            return me.email.clone().into();
        }
        let source = self
            .account
            .as_ref()
            .map(|account| account.owner_source())
            .unwrap_or(mailcache::AddressSource::Unknown);
        match source {
            mailcache::AddressSource::Config | mailcache::AddressSource::Sender
                if !me.email.is_empty() =>
            {
                me.email.clone().into()
            }
            mailcache::AddressSource::Heuristic if !me.email.is_empty() => {
                format!("{} (guessed)", me.email).into()
            }
            _ => "address unknown".into(),
        }
    }

    /// The Atmosphere identity for the status bar: the signed-in account's,
    /// or the demo's with synthetic mail. `None` while signed out, and until
    /// a first sign-in's handle is fetched.
    fn status_identity(&self) -> Option<StatusIdentity> {
        if self.comail.is_none() {
            let at = self.store.me().atproto.as_ref()?;
            return Some(StatusIdentity {
                handle: format!("@{}", at.handle).into(),
                initials: initials_of(&self.store.me().name),
                hue: f32::from(at.avatar_hue) / 360.,
                avatar: None,
            });
        }
        let account = self.account.as_ref()?;
        let identity = account.identity()?;
        let handle = identity.profile.handle.as_ref()?;
        let name = identity.profile.display_name.as_deref().unwrap_or(handle);
        Some(StatusIdentity {
            handle: format!("@{handle}").into(),
            initials: initials_of(name),
            hue: crate::account_picker::account_hue(handle),
            avatar: identity.avatar.clone(),
        })
    }

    /// The list pane's width, for the band's search column; `None` when the
    /// list fills the window (no docked reader).
    fn search_column_width(&self, window: &Window, cx: &App) -> Option<Pixels> {
        if !self.reader_docked(window) {
            return None;
        }
        let laid_out = self.panes.read(cx).sizes().get(1).copied();
        Some(
            laid_out
                .filter(|w| px_f32(*w) > 0.)
                .unwrap_or(px(self.list_target(window))),
        )
    }

    fn render_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let docked = self.sidebar_docked(window);
        let reader_docked = self.reader_docked(window);
        let list_target = self.list_target(window);
        let list_max = self.list_max(window).max(list_target);
        if reader_docked {
            self.sync_list_width(list_target, window, cx);
        }
        let reader_min = if docked {
            READER_THREE_PANE
        } else {
            READER_MIN
        };
        let focused = self.focused_pane(window, cx);
        let strip = FocusStrip::new(cx);
        let sidebar = self.render_sidebar(window, cx).into_any_element();
        let list = self.render_message_list(window, cx);
        let reader = if reader_docked {
            self.render_reader(window, cx).into_any_element()
        } else {
            div().into_any_element()
        };
        let k = &cx.tokens().components;
        let (sidebar_bg, sidebar_border, border) =
            (k.sidebar.background, k.sidebar.border, k.reader.border);

        // The strip is drawn once across all panes, over the lines between
        // them, so it doesn't break at each border; the focused pane's part
        // lights up. Each pane keeps its own strip's height underneath.
        let sizes: Vec<f32> = self
            .panes
            .read(cx)
            .sizes()
            .iter()
            .map(|w| px_f32(*w))
            .collect();
        let lit = focused.filter(|_| self.keyboard_mode).and_then(|pane| {
            let i = match pane {
                Pane::Folders => 0,
                Pane::List => 1,
                Pane::Reader => 2,
            };
            let width = *sizes.get(i)?;
            // The last pane (the reader, or the list without one) takes the
            // rest of the window, wider than its recorded size: run to the
            // edge.
            let last = pane == Pane::Reader || (pane == Pane::List && !reader_docked);
            (width > 0.).then(|| (sizes[..i].iter().sum::<f32>(), (!last).then_some(width)))
        });
        let overlay = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(FOCUS_STRIP))
            .bg(strip.rest)
            .when_some(lit, |o, (left, width)| {
                let segment = div().absolute().top_0().left(px(left)).h_full();
                let segment = match width {
                    Some(w) => segment.w(px(w)),
                    None => segment.right_0(),
                };
                o.child(segment.bg(strip.focused))
            });

        let panes =
            h_resizable("panes")
                .with_state(&self.panes)
                .child(
                    resizable_panel()
                        .visible(docked)
                        .size(px(self.layout.sidebar_width))
                        .size_range(px(SIDEBAR_MIN)..px(SIDEBAR_MAX))
                        .fixed()
                        .child(
                            div()
                                .size_full()
                                .bg(sidebar_bg)
                                .border_r_1()
                                .border_color(sidebar_border)
                                .child(self.pane_frame(
                                    Pane::Folders,
                                    focused,
                                    strip,
                                    sidebar,
                                    window,
                                    cx,
                                )),
                        ),
                )
                .child({
                    let panel = resizable_panel().child(self.pane_frame(
                        Pane::List,
                        focused,
                        strip,
                        list,
                        window,
                        cx,
                    ));
                    if reader_docked {
                        panel
                            .size(px(self.layout.list_width))
                            .size_range(px(LIST_MIN)..px(list_max))
                            .fixed()
                    } else {
                        // No reading pane: the list takes the rest of the window.
                        panel.size_range(px(LIST_MIN)..px(f32::MAX))
                    }
                })
                .child(
                    resizable_panel()
                        .visible(reader_docked)
                        .size_range(px(reader_min)..px(READER_MAX))
                        .child(div().size_full().border_l_1().border_color(border).child(
                            self.pane_frame(Pane::Reader, focused, strip, reader, window, cx),
                        )),
                );
        div()
            .relative()
            .size_full()
            // A key in a pane is keyboard navigation; a press with the mouse
            // ends it. Both only listen: the event goes on as before.
            .capture_key_down(
                cx.listener(|this, _: &KeyDownEvent, _, cx| this.set_keyboard_mode(true, cx)),
            )
            .capture_any_mouse_down(
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.set_keyboard_mode(false, cx)),
            )
            .child(panes)
            .child(overlay)
    }

    fn render_sidebar_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused = self.focused_pane(window, cx);
        let strip = FocusStrip::new(cx);
        let sidebar = self.render_sidebar(window, cx).into_any_element();
        let t = cx.tokens();
        let (bg, border, scrim) = (
            t.components.sidebar.background,
            t.components.sidebar.border,
            t.colors.surface.scrim,
        );
        div()
            .absolute()
            .inset_0()
            .child(
                // Click outside the panel to dismiss.
                div()
                    .id("sidebar-scrim")
                    .absolute()
                    .inset_0()
                    .bg(scrim)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_overlay = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("sidebar-overlay")
                    .occlude()
                    .absolute()
                    .top_0()
                    .left_0()
                    .bottom_0()
                    .w(px(self.layout.sidebar_width))
                    .bg(bg)
                    .border_r_1()
                    .border_color(border)
                    .shadow_lg()
                    .child(self.pane_frame(Pane::Folders, focused, strip, sidebar, window, cx)),
            )
    }
}

impl Shell {
    /// A pane's focus and key context, and the strip that shows which pane
    /// has focus. Every pane has the strip, at the same height, so the row
    /// under the title bar stays continuous; only its colour follows focus.
    fn pane_frame(
        &self,
        pane: Pane,
        focused: Option<Pane>,
        strip: FocusStrip,
        child: impl IntoElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let (context, id) = match pane {
            Pane::Folders => ("FolderList", "folders-pane"),
            Pane::List => ("MessageList", "list-pane"),
            Pane::Reader => ("MessageView", "reader-pane"),
        };
        let strip = if focused == Some(pane) && self.keyboard_mode {
            strip.focused
        } else {
            strip.rest
        };
        // The frame holds the pane's keyboard focus, so it needs an id and a
        // role to be in the accessible tree: otherwise screen readers read
        // the whole window on focus. The folder and list frames are unnamed
        // groups: the widget inside carries the name, and its cursor row
        // claims focus as the active descendant. The reader's frame is the
        // document itself, named after the message.
        let frame = match pane {
            Pane::Reader => reading_document(
                id,
                self.reading().filter(|_| self.selection.len() == 1),
                self.reader_name(),
                &self.reader_focus,
                &self.reading_caret,
                window,
                cx,
            ),
            Pane::Folders | Pane::List => div().id(id).role(Role::Group),
        };
        frame
            .size_full()
            .flex()
            .flex_col()
            .track_focus(self.pane_focus(pane))
            .key_context(context)
            .child(div().flex_none().h(px(FOCUS_STRIP)).bg(strip))
            .child(div().relative().flex_1().min_h_0().child(child))
    }
}

/// The focus strip's colours: on the focused pane, and on the others (the
/// band's own colour, so the strip reads as the band's lower edge).
#[derive(Clone, Copy)]
struct FocusStrip {
    focused: Hsla,
    rest: Hsla,
}

impl FocusStrip {
    fn new(cx: &App) -> Self {
        let band = &cx.tokens().components.title_bar;
        Self {
            focused: band.pane_focus,
            rest: band.background,
        }
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_search_clear(window, cx);
        self.offer_update(window, cx);
        let viewport = window.viewport_size();
        let laid_out = (viewport, Self::pane_width(window));
        if self.laid_out_at != Some(laid_out) {
            self.laid_out_at = Some(laid_out);
            debug!(
                viewport_width = f32::from(viewport.width),
                viewport_height = f32::from(viewport.height),
                pane_width = Self::pane_width(window),
                narrow = self.is_narrow(window),
                sidebar_fits = self.sidebar_fits(window),
                sidebar_docked = self.sidebar_docked(window),
                "layout at a new size"
            );
        }
        // Room again for the sidebar puts it back in the split.
        if self.sidebar_overlay && self.sidebar_fits(window) {
            self.sidebar_overlay = false;
        }
        // The reading pane left the split: its focus goes to the list.
        if !self.reader_docked(window) && self.reader_focus.contains_focused(window, cx) {
            self.list_focus.focus(window, cx);
        }
        // The problem dialog holds the keys while it is open.
        if self.problems.is_open() {
            self.hold_problem_focus(window, cx);
        } else if self.empty_trash.is_some()
            && self.palette_mode.is_none()
            && !self.empty_trash_focus.contains_focused(window, cx)
        {
            self.empty_trash_focus.focus(window, cx);
        } else if self.palette_mode.is_none()
            && let Some(dialog) = self.modal()
        {
            dialog.hold_focus(window, cx);
        }
        let sign_in = self.render_sign_in_screen(window, cx);
        let overlay = self.sidebar_overlay;
        let t = cx.tokens();
        let (bg, fg) = (t.colors.surface.app, t.colors.text.primary);
        let font = crate::theme::font(&t.typography.fonts.ui, cx);

        // No `window_border()` here: the kit's Root already draws the
        // client-side frame and shadow around the whole window.

        v_flex()
            .id("shell")
            .key_context("Window")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::run_action))
            .relative()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .font_family(font)
            .map(|shell| match sign_in {
                // Nothing of the mailbox shows until someone is signed in.
                Some(screen) => shell.child(screen),
                None => shell
                    .child(self.render_title_bar(window, cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .key_context("Mail")
                            .child(self.render_panes(window, cx))
                            .when(overlay, |this| {
                                this.child(self.render_sidebar_overlay(window, cx))
                            }),
                    )
                    .child(self.render_status_bar(window, cx)),
            })
            .children(self.render_settings_menu(window, cx))
            .children(self.render_connection_details(cx))
            .children(self.render_account_menu(window, cx))
            .children(self.render_palette(cx))
            .children(self.render_empty_trash_dialog(window, cx))
            .children(self.render_account_dialog(window, cx))
            .children(self.modal().map(|dialog| dialog.render(window, cx)))
            .children(self.render_problem_dialog(cx))
            .child(self.announcer.render())
    }
}

/// A folder as the folder pickers list it.
pub(crate) struct FolderChoice {
    pub id: MailboxId,
    pub name: String,
    /// 0 for a top-level folder.
    pub depth: usize,
    /// The full path, `Projects/Atmosphere`: what `move-to-folder` takes.
    pub path: String,
    /// The parents' path, `Projects`; empty at the top.
    pub parent_path: String,
}

/// Every folder in the sidebar's order (each parent right before its
/// children), with what a picker shows of it.
pub(crate) fn folder_choices(store: &MailStore) -> Vec<FolderChoice> {
    store
        .mailboxes()
        .iter()
        .map(|mailbox| {
            let mut parts = folder_path(store, mailbox.id);
            let path = parts.join("/");
            parts.pop();
            FolderChoice {
                id: mailbox.id,
                name: mailbox.name.clone(),
                depth: parts.len(),
                path,
                parent_path: parts.join("/"),
            }
        })
        .collect()
}

pub(crate) fn folder_path(store: &MailStore, id: MailboxId) -> Vec<String> {
    let mut path = Vec::new();
    let mut current = Some(id);
    while let Some(id) = current {
        let mailbox = store.mailbox(id);
        path.push(mailbox.name.clone());
        current = mailbox.parent;
    }
    path.reverse();
    path
}

fn find_folder(store: &MailStore, path: &[String]) -> Option<MailboxId> {
    store
        .mailboxes()
        .iter()
        .find(|m| folder_path(store, m.id) == path)
        .map(|m| m.id)
}

/// 50013 → "50,013".
pub(crate) fn group_thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What the status bar draws for the Atmosphere account.
struct StatusIdentity {
    handle: SharedString,
    initials: SharedString,
    /// For the initials' circle, 0 to 1.
    hue: f32,
    avatar: Option<std::sync::Arc<RenderImage>>,
}

/// Up to two initials: the first letters of the name's words, else of the
/// handle's first label.
fn initials_of(name: &str) -> SharedString {
    let words: String = name
        .split(|c: char| c.is_whitespace() || c == '.')
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect();
    words.to_uppercase().into()
}
