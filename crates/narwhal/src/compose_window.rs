//! Writing a message, in a window of its own (`docs/local-store.md`,
//! "Sending"): From, To, Cc, Bcc, Subject, the text (plain or Markdown) and
//! attachments.
//!
//! Sending queues the finished message in the account's store and closes the
//! window; the sync worker takes it from there, and the main window says how
//! it went. There are no drafts yet, so nothing else closes a window with
//! something in it without asking: not its close button, not the platform's
//! shortcut, not quitting.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use comail::validate::MAX_MESSAGE_BYTES;
use fixtures::{BodyFormat, ContactId, MailStore, MessageId};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::{Command, CommandState};
use gpui_kit::component::input::{
    Backspace, Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp,
    OutdentInline, Textarea, TextareaState,
};
use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mailbody::compose::{Address, Attachment, Outgoing, parse_addresses};
use mailbody::respond::{self, Original, Response};
use mailcache::{AddressSource, AddressSuggestion, OutgoingMessage};

use crate::announcer::Announcer;
use crate::band::Band;
use crate::commands::{self, Cmd, Run};
use crate::confirm::Confirm;
use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, TextRole as _};

/// How long comail's relay waits before it delivers, as its webmail asks.
const SEND_DELAY: Duration = Duration::from_secs(3);
const SUGGESTIONS: usize = 6;
/// The width of the fields' names, so the fields line up.
const LABEL: f32 = 72.;

/// What a message is being written as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    #[default]
    New,
    Reply,
    ReplyAll,
    Forward,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::New => "New message",
            Self::Reply => "Reply",
            Self::ReplyAll => "Reply to all",
            Self::Forward => "Forward",
        }
    }

    pub(crate) fn is_reply(self) -> bool {
        matches!(self, Self::Reply | Self::ReplyAll)
    }
}

/// What a compose window opens with.
#[derive(Default)]
pub(crate) struct Draft {
    pub kind: Kind,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub body: String,
    /// See [`Outgoing::references`].
    pub references: Vec<String>,
    pub attachments: Vec<Attachment>,
    /// The comail message this one answers, by its logical id: marked as
    /// replied once this one is queued.
    pub answers: Option<String>,
    /// The failed message this one is another try at, by its operation id:
    /// forgotten once this one is sent or discarded.
    pub replaces: Option<String>,
}

impl Draft {
    /// An answer to `original`, or `original` passed on, from `me`.
    pub(crate) fn respond(kind: Kind, original: Original, me: &str) -> Self {
        let Response {
            to,
            cc,
            subject,
            body,
            references,
            attachments,
        } = match kind {
            Kind::New => Response::default(),
            Kind::Reply => respond::reply(original, me, false),
            Kind::ReplyAll => respond::reply(original, me, true),
            Kind::Forward => respond::forward(original),
        };
        Self {
            kind,
            to,
            cc,
            subject,
            body,
            references,
            attachments,
            ..Self::default()
        }
    }

    /// A message that could not be sent, to change and send again. When some
    /// recipients did get it, only the others are addressed.
    pub(crate) fn again(message: &OutgoingMessage, raw: &[u8]) -> Self {
        let sent = Outgoing::parse(raw);
        let wanted: Vec<&String> = if message.undelivered.is_empty() {
            message.recipients.iter().collect()
        } else {
            message.undelivered.iter().map(|(to, _)| to).collect()
        };
        let keep = |list: Vec<Address>| -> Vec<Address> {
            list.into_iter()
                .filter(|address| wanted.iter().any(|w| **w == address.email))
                .collect()
        };
        let (to, cc) = (keep(sent.to), keep(sent.cc));
        // Whoever the headers don't name was in Bcc.
        let bcc = wanted
            .iter()
            .filter(|w| !to.iter().chain(&cc).any(|a| a.email == ***w))
            .map(|w| Address::new(None, w.as_str()))
            .collect();
        Self {
            kind: Kind::New,
            to,
            cc,
            bcc,
            subject: sent.subject,
            body: sent.body,
            references: sent.references,
            attachments: sent.attachments,
            // Marked when the first try was queued.
            answers: None,
            replaces: Some(message.operation_id.clone()),
        }
    }
}

/// A message to answer or pass on. `None` while a comail message's body is
/// still to be downloaded.
pub(crate) fn original(store: &MailStore, id: MessageId) -> Option<Original> {
    let message = store.message(id);
    let date = message
        .received_at
        .to_zoned_datetime(jiff::tz::TimeZone::system());
    if message.format == BodyFormat::Rfc822 {
        let raw = store.raw(id).filter(|raw| !raw.is_empty())?;
        return Some(Original::parse(&raw, date));
    }
    // Made-up mail: its attachments are only names.
    let people = |ids: &[ContactId]| -> Vec<Address> {
        ids.iter()
            .map(|id| store.contact(*id))
            .map(|contact| Address::new(Some(contact.name.clone()), contact.email.clone()))
            .collect()
    };
    Some(Original {
        from: people(&[message.from]).pop(),
        reply_to: Vec::new(),
        to: people(&message.to),
        cc: people(&message.cc),
        subject: message.subject.clone(),
        date,
        text: store.body(id).trim_end().to_owned(),
        thread: Vec::new(),
        attachments: Vec::new(),
    })
}

/// The three lists of recipients, in the window's order.
const LISTS: [(&str, &str); 3] = [
    ("To", "ComposeTo"),
    ("Cc", "ComposeCc"),
    ("Bcc", "ComposeBcc"),
];

struct Recipients {
    chips: Vec<Address>,
    input: Entity<InputState>,
    /// What screen readers call the field. Kept while the user is in it: a
    /// name that changes under the keyboard is read out, on top of what the
    /// announcer says.
    label: String,
}

impl Recipients {
    /// What the field is called: its name and who is in it already, since
    /// the chips beside it don't take focus.
    fn label(&self, name: &str) -> String {
        match self.chips.len() {
            0 => name.to_owned(),
            _ => format!("{name}, {}", people(self.chips.iter().map(Address::label))),
        }
    }
}

/// Names to say: the first few, then how many more.
fn people<'a>(names: impl ExactSizeIterator<Item = &'a str>) -> String {
    const SAID: usize = 5;
    let more = names.len().saturating_sub(SAID);
    let mut said = names.take(SAID).collect::<Vec<_>>().join(", ");
    if more > 0 {
        said.push_str(&format!(" and {more} more"));
    }
    said
}

/// People to pick from, under the field being typed in.
struct Suggest {
    list: usize,
    items: Vec<AddressSuggestion>,
    at: usize,
}

impl Suggest {
    /// The one Enter takes. The keyboard stays in the field, so the window
    /// says it.
    fn spoken(&self) -> String {
        let person = &self.items[self.at];
        let who = match person.name.as_deref() {
            Some(name) if !name.is_empty() => format!("{name}, {}", person.address),
            _ => person.address.clone(),
        };
        format!("{who}, suggestion {} of {}", self.at + 1, self.items.len())
    }
}

/// What can be lost by closing a window: compared with what it opened with.
#[derive(Debug, PartialEq, Eq)]
struct Contents {
    /// The recipients, and what is typed but not one yet.
    lists: [(Vec<Address>, String); 3],
    subject: String,
    body: String,
    /// Names and sizes.
    files: Vec<(String, usize)>,
}

pub(crate) struct ComposeWindow {
    kind: Kind,
    references: Vec<String>,
    /// See [`Draft::answers`].
    answers: Option<String>,
    /// What was filled in for the user.
    opened: Contents,
    shell: WeakEntity<Shell>,
    main: AnyWindowHandle,
    lists: [Recipients; 3],
    subject: Entity<InputState>,
    body: Entity<TextareaState>,
    attachments: Vec<Attachment>,
    replaces: Option<String>,
    suggest: Option<Suggest>,
    /// Why the message can't be sent or a file not attached. Stays until the
    /// next change.
    error: Option<SharedString>,
    /// Says what changed without moving focus: recipients, suggestions, files.
    announcer: Announcer,
    confirm: Option<Confirm>,
    palette: Option<Entity<CommandState>>,
    /// What had the keyboard before the dialog or the palette.
    return_focus: Option<FocusHandle>,
    /// Set once the window may close, so it isn't asked again.
    done: Cell<bool>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl ComposeWindow {
    pub(crate) fn open(shell: &Entity<Shell>, draft: Draft, main: AnyWindowHandle, cx: &mut App) {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(760.), px(720.)),
                cx,
            ))),
            window_min_size: Some(size(px(440.), px(420.))),
            app_id: Some("at.narwhal.Narwhal".into()),
            window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
            titlebar: Some(TitlebarOptions {
                title: Some(draft.kind.title().into()),
                traffic_light_position: Some(point(px(16.), px(23.))),
                ..gpui_kit::component::TitleBar::title_bar_options()
            }),
            ..gpui_kit::component::TitleBar::window_options()
        };
        let weak = shell.downgrade();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            let view = cx.new(|cx| Self::new(weak, draft, main, window, cx));
            let this = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                this.update(cx, |this, cx| this.may_close(window, cx))
                    .unwrap_or(true)
            });
            view
        });
        match opened {
            Ok((handle, view)) => shell.update(cx, |shell, _| {
                shell
                    .compose_windows
                    .retain(|(_, view)| view.upgrade().is_some());
                shell.compose_windows.push((handle, view.downgrade()));
            }),
            Err(err) => {
                tracing::warn!(error = %err, "could not open a compose window");
                shell.update(cx, |shell, cx| {
                    shell.notify_error("The compose window could not be opened", cx)
                });
            }
        }
    }

    fn new(
        shell: WeakEntity<Shell>,
        draft: Draft,
        main: AnyWindowHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let lists = [draft.to, draft.cc, draft.bcc].map(|chips| Recipients {
            chips,
            label: String::new(),
            input: cx.new(|cx| InputState::new(window, cx)),
        });
        for (ix, list) in lists.iter().enumerate() {
            subscriptions.push(cx.subscribe_in(
                &list.input,
                window,
                move |this: &mut Self, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.typed(ix, window, cx),
                    InputEvent::PressEnter { .. } => this.commit(ix, window, cx),
                    // On to another field. Switching windows blurs too, but
                    // the user comes back to what they were typing.
                    InputEvent::Blur if window.is_window_active() => {
                        this.suggest = None;
                        this.commit(ix, window, cx);
                    }
                    InputEvent::Blur | InputEvent::Focus => {}
                },
            ));
        }
        let subject = cx.new(|cx| InputState::new(window, cx));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("Write in plain text or Markdown")
        });
        subject.update(cx, |input, cx| input.set_value(draft.subject, window, cx));
        body.update(cx, |input, cx| input.set_value(draft.body, window, cx));
        // Only an edit answers an error: focus comes and goes with the window.
        let edited = |this: &mut Self, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                this.clear_error(cx);
            }
        };
        subscriptions
            .push(cx.subscribe(&subject, move |this, _, event, cx| edited(this, event, cx)));
        subscriptions.push(cx.subscribe(&body, move |this, _, event, cx| edited(this, event, cx)));
        if let Some(shell) = shell.upgrade() {
            // The address and the keys can change while this is open.
            subscriptions.push(cx.observe(&shell, |_, _, cx| cx.notify()));
        }
        if draft.kind.is_reply() {
            // Above the quote.
            body.update(cx, |body, cx| body.focus(window, cx));
        } else {
            lists[0]
                .input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        let opened = contents(&lists, &subject, &body, &draft.attachments, cx);
        Self {
            kind: draft.kind,
            references: draft.references,
            answers: draft.answers,
            opened,
            shell,
            main,
            lists,
            subject,
            body,
            attachments: draft.attachments,
            replaces: draft.replaces,
            suggest: None,
            error: None,
            announcer: Announcer::default(),
            confirm: None,
            palette: None,
            return_focus: None,
            done: Cell::new(false),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    // --- recipients -------------------------------------------------------

    fn text(&self, list: usize, cx: &App) -> String {
        self.lists[list].input.read(cx).value().to_string()
    }

    fn typed(&mut self, list: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let text = self.text(list, cx);
        if separated(&text) {
            self.commit(list, window, cx);
            return;
        }
        let items = match text.trim() {
            "" => Vec::new(),
            prefix => self
                .shell
                .upgrade()
                .and_then(|shell| {
                    let shell = shell.read(cx);
                    let account = shell.account.as_ref()?;
                    account.suggest_addresses(prefix, SUGGESTIONS).ok()
                })
                .unwrap_or_default(),
        };
        let items: Vec<_> = items
            .into_iter()
            .filter(|s| !self.lists[list].chips.iter().any(|c| c.email == s.address))
            .collect();
        let before = self.suggest.take().map(|s| s.spoken());
        self.suggest = (!items.is_empty()).then_some(Suggest { list, items, at: 0 });
        // Not again for every letter that leaves the same ones.
        if let Some(now) = self.suggest.as_ref().map(Suggest::spoken)
            && before.as_ref() != Some(&now)
        {
            self.announcer.polite(now);
        }
        cx.notify();
    }

    /// Turn what is typed into chips. What isn't an address stays, so it can
    /// be put right.
    fn commit(&mut self, list: usize, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(list, cx);
        if text.trim().is_empty() {
            return;
        }
        let rest = self.add(list, &text);
        self.error = rest.first().map(|bad| not_an_address(bad));
        self.suggest = None;
        let rest = rest.join(" ");
        if rest != text {
            self.lists[list]
                .input
                .update(cx, |input, cx| input.set_value(rest, window, cx));
        }
        cx.notify();
    }

    /// Add the addresses in `text`, each once; returns what isn't one.
    fn add(&mut self, list: usize, text: &str) -> Vec<String> {
        let (found, rest) = parse_addresses(text);
        let mut added = Vec::new();
        for address in found {
            let chips = &mut self.lists[list].chips;
            if !chips.iter().any(|c| c.email == address.email) {
                added.push(address.label().to_owned());
                chips.push(address);
            }
        }
        if !added.is_empty() {
            self.said_added(list, &added);
        }
        rest
    }

    fn said_added(&mut self, list: usize, added: &[String]) {
        let added = people(added.iter().map(String::as_str));
        self.announcer
            .polite(format!("Added {added} to {}", LISTS[list].0));
    }

    fn said_removed(&mut self, list: usize, address: &Address) {
        self.announcer.polite(format!(
            "Removed {} from {}",
            address.label(),
            LISTS[list].0
        ));
    }

    fn remove(&mut self, list: usize, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.lists[list].chips.len() {
            let removed = self.lists[list].chips.remove(ix);
            self.said_removed(list, &removed);
        }
        self.error = None;
        // The button that was pressed is gone: type on in the field.
        self.lists[list]
            .input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Backspace with nothing typed takes the last recipient away.
    fn backspace(&mut self, list: usize, cx: &mut Context<Self>) {
        if self.text(list, cx).is_empty()
            && let Some(removed) = self.lists[list].chips.pop()
        {
            self.said_removed(list, &removed);
            self.error = None;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn step_suggestion(&mut self, list: usize, by: isize, cx: &mut Context<Self>) {
        if let Some(suggest) = self.suggest.as_mut().filter(|s| s.list == list) {
            let count = suggest.items.len() as isize;
            suggest.at = (suggest.at as isize + by).rem_euclid(count) as usize;
            self.announcer.polite(suggest.spoken());
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Returns whether there was one to take.
    fn accept_suggestion(
        &mut self,
        list: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(suggest) = self.suggest.take_if(|s| s.list == list) else {
            return false;
        };
        let picked = &suggest.items[suggest.at];
        let picked = Address::new(picked.name.clone(), picked.address.clone());
        self.said_added(list, &[picked.label().to_owned()]);
        self.lists[list].chips.push(picked);
        self.lists[list].input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
        true
    }

    // --- attachments ------------------------------------------------------

    fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = picked.await;
            this.update(cx, |this, cx| match picked {
                Ok(Ok(Some(paths))) => this.attach(paths, cx),
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
                Ok(Err(error)) => {
                    tracing::warn!(error = %error, "no file picker");
                    this.fail(
                        "The file picker could not be opened: drop the files on this window instead",
                        cx,
                    );
                }
            })
            .ok();
        })
        .detach();
    }

    /// Read the files off the UI thread and add them.
    fn attach(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let read = cx.background_executor().spawn(async move {
            paths
                .iter()
                .map(|path| read_file(path))
                .collect::<Vec<Result<Attachment, String>>>()
        });
        cx.spawn(async move |this, cx| {
            let files = read.await;
            this.update(cx, |this, cx| {
                this.error = None;
                let mut attached = Vec::new();
                for file in files {
                    match file {
                        Ok(file) => {
                            attached.push(file.name.clone());
                            this.attachments.push(file);
                        }
                        Err(reason) => this.error = Some(reason.into()),
                    }
                }
                if !attached.is_empty() {
                    let names = people(attached.iter().map(String::as_str));
                    this.announcer.polite(format!("Attached {names}"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // --- sending ----------------------------------------------------------

    fn fail(&mut self, reason: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(reason.into());
        cx.notify();
    }

    fn clear_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    /// The account's address as the sender, with the Atmosphere name.
    fn from(&self, cx: &App) -> Option<(Address, AddressSource)> {
        let shell = self.shell.upgrade()?;
        let shell = shell.read(cx);
        let email = Address::parse(&shell.store.me().email)?.email;
        Some(match &shell.account {
            Some(account) => {
                let name = account
                    .identity()
                    .and_then(|identity| identity.profile.display_name.clone());
                (Address::new(name, email), account.owner_source())
            }
            None => (Address::new(None, email), AddressSource::Config),
        })
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for list in 0..LISTS.len() {
            self.commit(list, window, cx);
            // Says which piece of it isn't an address.
            if !self.text(list, cx).trim().is_empty() {
                self.lists[list]
                    .input
                    .update(cx, |input, cx| input.focus(window, cx));
                return;
            }
        }
        // What is wrong comes first: a question about a message that can't be
        // sent anyway is one too many.
        let ready = match self.ready(cx) {
            Ok(ready) => ready,
            Err(reason) => return self.fail(reason, cx),
        };
        // A reply with nothing but the quote says nothing.
        let body = self.body.read(cx).value().to_string();
        let empty = self.kind.is_reply() && body.trim() == self.opened.body.trim();
        let question = send_anyway(
            &self.subject.read(cx).value(),
            if empty { "" } else { &body },
            !self.attachments.is_empty(),
        );
        match question {
            Some(title) => self.ask(
                title,
                Vec::new(),
                &[("Keep writing", false), ("Send", false)],
                |this, window, cx| match this.ready(cx) {
                    Ok(ready) => this.queue(ready, window, cx),
                    Err(reason) => this.fail(reason, cx),
                },
                window,
                cx,
            ),
            None => self.queue(ready, window, cx),
        }
    }

    /// The message as it would be sent, or why it can't be.
    fn ready(&self, cx: &App) -> Result<Ready, String> {
        let shell = self.shell.upgrade().ok_or("Narwhal is closing")?;
        if shell.read(cx).account.is_none() {
            return Err(if shell.read(cx).comail.is_some() {
                "Sign in to send mail: nobody is signed in".into()
            } else {
                "This is made-up mail with no account behind it: nothing can be sent".into()
            });
        }
        let recipients: Vec<String> = self
            .lists
            .iter()
            .flat_map(|list| list.chips.iter().map(|a| a.email.clone()))
            .collect();
        if recipients.is_empty() {
            return Err("Add someone to send it to".into());
        }
        let (from, _) = self.from(cx).ok_or(UNKNOWN_ADDRESS)?;
        let [to, cc, _] = &self.lists;
        let outgoing = Outgoing {
            from,
            to: to.chips.clone(),
            cc: cc.chips.clone(),
            subject: self.subject.read(cx).value().to_string(),
            body: self.body.read(cx).value().to_string(),
            references: self.references.clone(),
            attachments: self.attachments.clone(),
        };
        let raw = outgoing.build(&jiff::ZonedDateTime::now(), &unique());
        if raw.len() as u64 > MAX_MESSAGE_BYTES {
            return Err(format!(
                "The message is {} as sent, and comail takes at most {}: remove an attachment",
                crate::reader::human_size(raw.len() as u64),
                crate::reader::human_size(MAX_MESSAGE_BYTES),
            ));
        }
        Ok(Ready {
            raw,
            sender: outgoing.from.email,
            recipients,
        })
    }

    /// Hand the message to the account and close the window.
    fn queue(&mut self, ready: Ready, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let (replaces, answers) = (self.replaces.clone(), self.answers.clone());
        let queued = shell.update(cx, |shell, cx| {
            let account = shell.account.as_mut().ok_or("nobody is signed in")?;
            account.queue_message(&ready.raw, &ready.sender, &ready.recipients, SEND_DELAY)?;
            // The message is on its way whether or not this works.
            let marked = answers.is_some_and(|original| {
                account.mark_answered(&original).unwrap_or_else(|error| {
                    tracing::warn!(error = %error, "mark as replied");
                    false
                })
            });
            account.push();
            let pending = account.pending_count();
            shell.status.set_pending(pending);
            if marked {
                shell.reproject_now();
            }
            if let Some(failed) = replaces {
                shell.forget_failed_send(&failed);
            }
            shell.notify_user("Sending…", cx);
            Ok::<(), String>(())
        });
        match queued {
            Ok(()) => {
                self.done.set(true);
                window.remove_window();
            }
            Err(reason) => self.fail(reason, cx),
        }
    }

    // --- closing ----------------------------------------------------------

    /// Whether closing would lose something the user wrote.
    pub(crate) fn unsent(&self, cx: &App) -> bool {
        !self.done.get()
            && (self.replaces.is_some()
                || contents(
                    &self.lists,
                    &self.subject,
                    &self.body,
                    &self.attachments,
                    cx,
                ) != self.opened)
    }

    /// The platform's and the band's close: at once when there is nothing to
    /// lose, else the question opens and the window stays.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.unsent(cx) {
            return true;
        }
        self.ask_discard(window, cx);
        false
    }

    /// "Discard this message?", in front of the user.
    pub(crate) fn ask_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        self.ask(
            "Discard this message?",
            vec!["It hasn't been sent, and Narwhal can't keep drafts yet.".into()],
            &[("Keep writing", false), ("Discard", true)],
            Self::discard,
            window,
            cx,
        );
    }

    /// Ask a question in this window. The second button does `yes`; anything
    /// else goes back to writing.
    fn ask(
        &mut self,
        title: &'static str,
        text: Vec<SharedString>,
        buttons: &[(&'static str, bool); 2],
        yes: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirm.is_some() {
            return;
        }
        self.close_palette(window, cx);
        self.return_focus = window.focused(cx);
        let this = cx.entity().downgrade();
        self.confirm = Some(Confirm::new(
            title,
            text,
            buttons,
            move |answer, window, cx| {
                this.update(cx, |this, cx| {
                    this.confirm = None;
                    this.restore_focus(window, cx);
                    if answer == Some(1) {
                        yes(this, window, cx);
                    }
                    cx.notify();
                })
                .ok();
            },
            cx,
        ));
        cx.notify();
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(failed), Some(shell)) = (self.replaces.take(), self.shell.upgrade()) {
            shell.update(cx, |shell, _| shell.forget_failed_send(&failed));
        }
        self.done.set(true);
        window.remove_window();
    }

    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.return_focus.take() {
            Some(focus) => focus.focus(window, cx),
            None => self.body.update(cx, |body, cx| body.focus(window, cx)),
        }
    }

    // --- commands ---------------------------------------------------------

    fn run_action(&mut self, run: &Run, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let keymap = shell.read(cx).keymap.clone();
        let steps = match commands::parse(&run.pipeline, &|name| keymap.user(name)) {
            Ok(steps) => steps,
            Err(reason) => return self.fail(reason, cx),
        };
        // The question comes first: Esc puts it off, other commands wait.
        if let Some(confirm) = &self.confirm {
            if steps.first().is_some_and(|step| step.cmd == Cmd::Dismiss) {
                confirm.put_off(window, cx);
            }
            return;
        }
        self.close_palette(window, cx);
        for (i, step) in steps.iter().enumerate() {
            match step.cmd {
                Cmd::SendMessage => return self.send(window, cx),
                Cmd::AttachFile => self.pick_files(window, cx),
                Cmd::CommandPalette => return self.open_palette(window, cx),
                // Closes what is over the window, as above, never the window.
                Cmd::Dismiss => self.suggest = None,
                cmd if crate::message_window::is_app_command(cmd) => {
                    // Once this update is over: quitting looks at this window.
                    let (main, steps) = (self.main, steps[i..].to_vec());
                    cx.defer(move |cx| {
                        crate::message_window::run_in_main(main, &shell, None, steps, cx);
                    });
                    return;
                }
                // About the mail in the main window.
                _ => {}
            }
        }
        cx.notify();
    }

    /// Mod+Enter in a field reaches the field first: run what it is bound to
    /// here.
    fn enter(&mut self, enter: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if !enter.secondary {
            return;
        }
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        let bound = shell.read(cx).keymap.in_compose("mod+enter");
        if let Some(pipeline) = bound {
            self.run_action(&Run::new(pipeline), window, cx);
            cx.stop_propagation();
        }
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.return_focus = window.focused(cx);
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        self.palette = Some(state);
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn render_palette(&self, shell: &Entity<Shell>, cx: &mut Context<Self>) -> Option<Div> {
        let state = self.palette.as_ref()?;
        let keymap = shell.read(cx).keymap.clone();
        let close = |this: WeakEntity<Self>| {
            move |window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| this.close_palette(window, cx))
                    .ok();
            }
        };
        let this = cx.entity().downgrade();
        let palette = crate::palette::command_groups(&keymap, works_here)
            .into_iter()
            .fold(Command::new(state), Command::group)
            .placeholder("Type a command…")
            .bordered(false)
            .large()
            .max_h(px(420.))
            .on_cancel(close(this.clone()));
        Some(crate::palette::overlay(palette, close(this), cx))
    }

    // --- drawing ----------------------------------------------------------

    /// A field's row: its name, then `field`.
    fn row(&self, name: &'static str, cx: &App) -> Div {
        let t = cx.tokens();
        h_flex()
            .flex_none()
            .w_full()
            .min_h(px(40.))
            .px_4()
            .items_start()
            .border_b_1()
            .border_color(t.components.reader.rule)
            .child(
                div()
                    .flex_none()
                    .w(px(LABEL))
                    .pt(px(10.))
                    .text_role(&t.typography.ui.caption)
                    .text_color(t.colors.text.secondary)
                    .child(name),
            )
    }

    fn render_from(&self, cx: &App) -> Div {
        let t = cx.tokens();
        let (ui, c) = (&t.typography.ui, &t.colors);
        let (text, note) = match self.from(cx) {
            Some((from, source)) => (
                match &from.name {
                    Some(name) => format!("{name} <{}>", from.email),
                    None => from.email,
                },
                (source == AddressSource::Heuristic)
                    .then_some("Guessed from your mail; `address` in config.toml sets it"),
            ),
            None => (String::new(), Some(UNKNOWN_ADDRESS)),
        };
        self.row("From", cx).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .py(px(9.))
                .when(!text.is_empty(), |col| {
                    col.child(
                        div()
                            .id("from")
                            .role(Role::Label)
                            .aria_value(format!("From {text}"))
                            .truncate()
                            .text_role(&ui.body)
                            .child(text),
                    )
                })
                .children(note.map(|note| {
                    div()
                        .id("from-note")
                        .role(Role::Label)
                        .aria_value(note)
                        .text_role(&ui.caption)
                        .text_color(c.text.secondary)
                        .child(note)
                })),
        )
    }

    fn render_list(&self, list: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (name, context) = LISTS[list];
        let t = cx.tokens();
        let (c, ui, radius) = (t.colors.clone(), t.typography.ui.clone(), t.shape.radius_sm);
        let chips = self.lists[list]
            .chips
            .iter()
            .enumerate()
            .map(|(ix, address)| {
                h_flex()
                    .id((name, ix))
                    .role(Role::Group)
                    .aria_label(address.email.clone())
                    .max_w_full()
                    .h(px(26.))
                    .pl_2()
                    .gap_1()
                    .items_center()
                    .rounded(radius)
                    .bg(c.surface.muted)
                    .text_role(&ui.body)
                    .child(div().min_w_0().truncate().child(address.label().to_owned()))
                    // The address too: a name alone can be anyone's.
                    .when(address.name.is_some(), |chip| {
                        chip.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_role(&ui.caption)
                                .text_color(c.text.secondary)
                                .child(address.email.clone()),
                        )
                    })
                    .child(
                        Button::new(("remove", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .accessibility_label(format!("Remove {}", address.email))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove(list, ix, window, cx)
                            })),
                    )
            })
            .collect::<Vec<_>>();

        let this = cx.entity().downgrade();
        let input = Input::new(&self.lists[list].input)
            .appearance(false)
            .px_0()
            .aria_label(self.lists[list].label.clone())
            // A pasted column of addresses: the field would lose its breaks.
            .on_paste(move |item, window, cx| {
                let Some(text) = item.text().filter(|text| separated(text)) else {
                    return false;
                };
                this.update(cx, |this, cx| {
                    let rest = this.add(list, &text);
                    this.error = rest.first().map(|bad| not_an_address(bad));
                    let rest = rest.join(" ");
                    this.lists[list].input.update(cx, |input, cx| {
                        let typed = input.value().to_string();
                        input.set_value(format!("{typed}{rest}"), window, cx)
                    });
                    cx.notify();
                })
                .is_ok()
            });
        let suggestions = self
            .suggest
            .as_ref()
            .filter(|s| s.list == list)
            .map(|suggest| self.render_suggestions(suggest, cx).into_any_element());

        self.row(name, cx)
            .id(name)
            .key_context(context)
            .capture_action(cx.listener(move |this, _: &Backspace, _, cx| this.backspace(list, cx)))
            .capture_action(
                cx.listener(move |this, _: &MoveUp, _, cx| this.step_suggestion(list, -1, cx)),
            )
            .capture_action(
                cx.listener(move |this, _: &MoveDown, _, cx| this.step_suggestion(list, 1, cx)),
            )
            .capture_action(cx.listener(move |this, _: &IndentInline, window, cx| {
                if this.accept_suggestion(list, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(move |this, enter: &Enter, window, cx| {
                if !enter.secondary && this.accept_suggestion(list, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.suggest.take().is_some() {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                h_flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap_1()
                    .py(px(6.))
                    .children(chips)
                    .child(div().flex_1().min_w(px(160.)).child(input))
                    .children(suggestions),
            )
    }

    fn render_suggestions(&self, suggest: &Suggest, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (menu, ui) = (t.components.menu.clone(), t.typography.ui.clone());
        let (radius, row_radius, selected) = (
            t.shape.radius_lg,
            t.shape.radius_md,
            t.colors.state.selected,
        );
        let (list, at) = (suggest.list, suggest.at);
        let rows = suggest.items.iter().enumerate().map(|(ix, person)| {
            h_flex()
                .id(("suggestion", ix))
                .role(Role::ListBoxOption)
                .aria_label(match person.name.as_deref() {
                    Some(name) if !name.is_empty() => format!("{name}, {}", person.address),
                    _ => person.address.clone(),
                })
                // From zero. Not `aria_selected`: Orca would read the row as
                // well as what the announcer says.
                .aria_position_in_set(ix)
                .w_full()
                .px_3()
                .py_1()
                .gap_3()
                .rounded(row_radius)
                .when(ix == at, |row| row.bg(selected))
                .hover(|row| row.bg(menu.hover))
                .cursor_pointer()
                .child(match person.name.as_deref() {
                    Some(name) if !name.is_empty() => format!("{name}  ·  {}", person.address),
                    _ => person.address.clone(),
                })
                // On the press: the click would first blur the field, which
                // closes this.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        if let Some(suggest) = this.suggest.as_mut() {
                            suggest.at = ix;
                        }
                        this.accept_suggestion(list, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }),
                )
        });
        let panel = v_flex()
            .id("suggestions")
            .role(Role::ListBox)
            .aria_label("Suggestions")
            .aria_size_of_set(suggest.items.len())
            .w(px(420.))
            .p_1p5()
            .bg(menu.background)
            .border_1()
            .border_color(menu.border)
            .rounded(radius)
            .shadow_lg()
            .text_role(&ui.body)
            .text_color(menu.text)
            .occlude()
            .children(rows);
        div().absolute().top_full().left_0().child(deferred(
            anchored().snap_to_window_with_margin(px(8.)).child(panel),
        ))
    }

    fn render_attachments(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.attachments.is_empty() {
            return None;
        }
        let t = cx.tokens();
        let (c, ui, radius) = (t.colors.clone(), t.typography.ui.clone(), t.shape.radius_sm);
        let rule = t.components.reader.rule;
        let files = self.attachments.iter().enumerate().map(|(ix, file)| {
            let size = crate::reader::human_size(file.bytes.len() as u64);
            h_flex()
                .id(("file", ix))
                .role(Role::Group)
                .aria_label(format!("{}, {size}", file.name))
                .max_w(px(320.))
                .h(px(30.))
                .pl_2()
                .gap_2()
                .items_center()
                .rounded(radius)
                .bg(c.surface.muted)
                .text_role(&ui.body)
                .child(Icon::new(IconName::Paperclip).size(px(14.)))
                .child(div().min_w_0().truncate().child(file.name.clone()))
                .child(
                    div()
                        .flex_none()
                        .text_role(&ui.caption)
                        .text_color(c.text.secondary)
                        .child(size),
                )
                .child(
                    Button::new(("remove-file", ix))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .accessibility_label(format!("Remove {}", file.name))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if ix < this.attachments.len() {
                                let removed = this.attachments.remove(ix);
                                this.announcer.polite(format!("Removed {}", removed.name));
                            }
                            this.error = None;
                            cx.notify();
                        })),
                )
        });
        Some(
            h_flex()
                .flex_none()
                .flex_wrap()
                .gap_2()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(rule)
                .children(files),
        )
    }

    /// Send and Attach, and what stands in the way.
    fn render_actions(&self, shell: &Entity<Shell>, cx: &App) -> Div {
        let t = cx.tokens();
        let keymap = shell.read(cx).keymap.clone();
        let tip = |label: &str, command: &str| match keymap.shortcut(command) {
            Some(keys) => format!("{label} ({keys})"),
            None => label.to_owned(),
        };
        let run = |command: &'static str| {
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                window.dispatch_action(Box::new(Run::new(command)), cx)
            }
        };
        h_flex()
            .flex_none()
            .w_full()
            .px_4()
            .py_2()
            .gap_2()
            .border_t_1()
            .border_color(t.components.reader.rule)
            .child(
                Button::new("send")
                    .primary()
                    .small()
                    .icon(IconName::Send)
                    .label("Send")
                    .tooltip(tip("Send", "send-message"))
                    .on_click(run("send-message")),
            )
            .child(
                Button::new("attach")
                    .ghost()
                    .small()
                    .icon(IconName::Paperclip)
                    .label("Attach files")
                    .tooltip(tip("Attach files", "attach-file"))
                    .on_click(run("attach-file")),
            )
            .children(self.error.clone().map(|error| {
                div()
                    .flex_1()
                    .min_w_0()
                    .text_role(&t.typography.ui.caption)
                    .text_color(t.colors.status.critical)
                    .child(LiveRegion::new("compose-error", error).assertive())
            }))
    }
}

fn contents(
    lists: &[Recipients; 3],
    subject: &Entity<InputState>,
    body: &Entity<TextareaState>,
    files: &[Attachment],
    cx: &App,
) -> Contents {
    Contents {
        lists: [0, 1, 2].map(|ix| {
            let list: &Recipients = &lists[ix];
            (list.chips.clone(), list.input.read(cx).value().to_string())
        }),
        subject: subject.read(cx).value().to_string(),
        body: body.read(cx).value().trim().to_owned(),
        files: files
            .iter()
            .map(|file| (file.name.clone(), file.bytes.len()))
            .collect(),
    }
}

/// A message that can be sent.
struct Ready {
    raw: Vec<u8>,
    sender: String,
    recipients: Vec<String>,
}

/// What to ask before sending a message with something missing, which may be
/// a slip of Mod+Enter. Files alone say enough to need no text.
fn send_anyway(subject: &str, body: &str, files: bool) -> Option<&'static str> {
    let no_text = body.trim().is_empty() && !files;
    match (subject.trim().is_empty(), no_text) {
        (true, true) => Some("Send without a subject or any text?"),
        (true, false) => Some("Send without a subject?"),
        (false, true) => Some("Send without any text?"),
        (false, false) => None,
    }
}

const UNKNOWN_ADDRESS: &str =
    "Narwhal doesn't know your address yet: set `address` in config.toml and reload settings";

fn not_an_address(text: &str) -> SharedString {
    format!("“{text}” isn't an email address").into()
}

/// Whether `text` has a separator outside quotes: a list, or an address the
/// user has finished.
fn separated(text: &str) -> bool {
    let mut quoted = false;
    text.chars().any(|c| {
        if c == '"' {
            quoted = !quoted;
        }
        !quoted && matches!(c, ',' | ';' | '\n')
    })
}

/// A name no other message has, for its Message-ID and MIME boundaries.
fn unique() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn read_file(path: &Path) -> Result<Attachment, String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or("That isn't a file")?;
    let failed = |error: std::io::Error| format!("“{name}” could not be read: {error}");
    let about = std::fs::metadata(path).map_err(failed)?;
    if !about.is_file() {
        return Err(format!("“{name}” is a folder: only files can be attached"));
    }
    // Before reading it: this could be a film.
    if about.len() > MAX_MESSAGE_BYTES {
        return Err(format!(
            "“{name}” is too large: comail takes messages of at most {}",
            crate::reader::human_size(MAX_MESSAGE_BYTES)
        ));
    }
    let bytes = std::fs::read(path).map_err(failed)?;
    let mime_type = mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    Ok(Attachment {
        name,
        mime_type,
        bytes,
    })
}

/// Whether the palette here lists `cmd`.
fn works_here(cmd: Cmd) -> bool {
    matches!(cmd, Cmd::SendMessage | Cmd::AttachFile) || crate::message_window::is_app_command(cmd)
}

impl Render for ComposeWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The main window went with this one still open: nothing here can be
        // sent any more, but the text can still be copied.
        let Some(shell) = self.shell.upgrade() else {
            return div().child(Textarea::new(&self.body)).into_any_element();
        };
        if let Some(confirm) = &self.confirm {
            confirm.hold_focus(window, cx);
        }
        for (list, (name, _)) in self.lists.iter_mut().zip(LISTS) {
            let typing =
                window.is_window_active() && list.input.focus_handle(cx).is_focused(window);
            if list.label.is_empty() || !typing {
                list.label = list.label(name);
            }
        }
        let t = cx.tokens();
        let (bg, fg) = (t.colors.surface.app, t.colors.text.primary);
        let (accent, surface) = (t.colors.border.focus, t.components.reader.background);
        let font = crate::theme::font(&t.typography.fonts.ui, cx);
        let ui = t.typography.ui.clone();
        let close = cx.entity().downgrade();

        v_flex()
            .id("compose-window")
            .track_focus(&self.focus)
            .key_context("Window")
            .on_action(cx.listener(Self::run_action))
            .relative()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .font_family(font)
            .child(
                Band::new()
                    .on_close(move |window, cx| {
                        close
                            .update(cx, |this, cx| this.may_close(window, cx))
                            .unwrap_or(true)
                    })
                    .child(
                        h_flex()
                            .px_4()
                            .text_role(&ui.body)
                            .child(div().child(self.kind.title())),
                    ),
            )
            .child(
                v_flex()
                    .id("compose")
                    .key_context("Compose")
                    .flex_1()
                    .min_h_0()
                    .bg(surface)
                    .capture_action(cx.listener(Self::enter))
                    .drag_over::<ExternalPaths>(move |style, _, _, _| {
                        style.border_2().border_color(accent)
                    })
                    .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                        this.attach(files.paths().to_vec(), cx)
                    }))
                    .child(self.render_from(cx))
                    .child(self.render_list(0, cx))
                    .child(self.render_list(1, cx))
                    .child(self.render_list(2, cx))
                    .child(
                        self.row("Subject", cx).key_context("ComposeSubject").child(
                            div().flex_1().min_w_0().py(px(6.)).child(
                                Input::new(&self.subject)
                                    .appearance(false)
                                    .px_0()
                                    .aria_label("Subject"),
                            ),
                        ),
                    )
                    .child(
                        div()
                            .key_context("ComposeBody")
                            .flex_1()
                            .min_h_0()
                            .px_2()
                            .py_2()
                            // Tab moves on, as in every other field: typing one
                            // would leave the keyboard no way forward to Send.
                            .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                                window.focus_next(cx);
                                cx.stop_propagation();
                            }))
                            .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
                                this.subject.update(cx, |input, cx| input.focus(window, cx));
                                cx.stop_propagation();
                            }))
                            .child(
                                Textarea::new(&self.body)
                                    .appearance(false)
                                    .aria_label("Message")
                                    .h(relative(1.)),
                            ),
                    )
                    .children(self.render_attachments(cx))
                    .child(self.render_actions(&shell, cx)),
            )
            .child(self.announcer.render())
            .children(self.render_palette(&shell, cx))
            .children(self.confirm.as_ref().map(|c| c.render(window, cx)))
            .into_any_element()
    }
}

impl Focusable for ComposeWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

// --- the main window's side -------------------------------------------------

impl Shell {
    /// The `compose` command.
    pub(crate) fn open_compose(&mut self, draft: Draft, window: &Window, cx: &mut Context<Self>) {
        let (shell, main) = (cx.entity(), window.window_handle());
        cx.defer(move |cx| ComposeWindow::open(&shell, draft, main, cx));
    }

    /// Before the main window closes or the app quits: whether nothing would
    /// be lost. Otherwise the window with something unsent comes forward and
    /// asks; a message still on its way out is only pointed out, once.
    pub(crate) fn may_quit(&mut self, cx: &mut Context<Self>) -> bool {
        for (handle, view) in self.compose_windows.clone() {
            let unsent = view.upgrade().is_some_and(|view| view.read(cx).unsent(cx));
            if unsent {
                // Later: the command may have come from that very window.
                cx.defer(move |cx| {
                    handle
                        .update(cx, |_, window, cx| {
                            view.update(cx, |view, cx| view.ask_discard(window, cx))
                        })
                        .ok();
                });
                self.notify_user("A message isn't sent yet", cx);
                return false;
            }
        }
        let queued = self
            .account
            .as_ref()
            .is_some_and(|account| account.sending() > 0);
        if queued && !self.quit_warned {
            self.quit_warned = true;
            self.notify_user(
                "Still sending a message. Quit again to leave: it goes out when Narwhal next runs",
                cx,
            );
            return false;
        }
        true
    }

    /// Ask about the oldest message that could not be sent, unless the user
    /// put it off during this run.
    pub(crate) fn show_failed_send(&mut self, cx: &mut Context<Self>) {
        if self.failed_send.is_some() {
            return;
        }
        let Some(account) = &self.account else {
            return;
        };
        let Some(message) = account
            .failed_messages()
            .into_iter()
            .find(|m| !self.failed_seen.contains(&m.operation_id))
        else {
            return;
        };
        let Some(raw) = account.message_bytes(&message) else {
            return;
        };
        let subject = Outgoing::parse(&raw).subject;
        let (title, text) = failure_text(&message, &subject);
        let this = cx.entity().downgrade();
        self.failed_seen.insert(message.operation_id.clone());
        self.notify_error(title, cx);
        self.failed_send = Some(Confirm::new(
            title,
            text,
            &[("Edit and send again", false), ("Discard", true)],
            move |answer, window, cx| {
                this.update(cx, |this, cx| {
                    this.failed_send = None;
                    this.list_focus.focus(window, cx);
                    match answer {
                        Some(0) => this.open_compose(Draft::again(&message, &raw), window, cx),
                        Some(_) => this.forget_failed_send(&message.operation_id),
                        // Asked again the next time Narwhal starts.
                        None => {}
                    }
                    this.show_failed_send(cx);
                    cx.notify();
                })
                .ok();
            },
            cx,
        ));
        cx.notify();
    }

    pub(crate) fn forget_failed_send(&mut self, operation_id: &str) {
        if let Some(account) = &mut self.account {
            account.forget_message(operation_id);
        }
    }
}

/// The failed-send dialog's title and text.
fn failure_text(message: &OutgoingMessage, subject: &str) -> (&'static str, Vec<SharedString>) {
    let subject = match subject.trim() {
        "" => "(no subject)",
        subject => subject,
    };
    if message.undelivered.is_empty() {
        let reason = message.last_error.as_deref().unwrap_or("no reason given");
        return (
            "A message wasn't sent",
            vec![
                format!("“{subject}” was refused, and nobody received it.").into(),
                reason.to_owned().into(),
            ],
        );
    }
    let some = message.undelivered.len() < message.recipients.len();
    let mut text: Vec<SharedString> = vec![
        if some {
            format!("“{subject}” reached some of its recipients, but not:")
        } else {
            format!("“{subject}” could not be delivered to:")
        }
        .into(),
    ];
    // A long list would push the buttons out of the window.
    const SHOWN: usize = 6;
    text.extend(
        message
            .undelivered
            .iter()
            .take(SHOWN)
            .map(|(to, reason)| format!("{to}: {reason}").into()),
    );
    if message.undelivered.len() > SHOWN {
        text.push(format!("and {} more", message.undelivered.len() - SHOWN).into());
    }
    ("A message wasn't delivered", text)
}

#[cfg(test)]
mod tests {
    use comail::validate::MAX_MESSAGE_BYTES;
    use mailbody::compose::{Address, Outgoing};
    use mailcache::{OutgoingMessage, OutgoingState};

    use super::{
        Draft, Kind, failure_text, original, people, read_file, send_anyway, separated, unique,
    };

    #[test]
    fn a_long_list_of_people_is_cut_short() {
        assert_eq!(
            people(["Amy", "bob@example.com"].into_iter()),
            "Amy, bob@example.com"
        );
        assert_eq!(
            people(["a", "b", "c", "d", "e", "f", "g"].into_iter()),
            "a, b, c, d, e and 2 more"
        );
    }

    #[test]
    fn asks_before_sending_with_something_missing() {
        assert_eq!(send_anyway("Lunch", "At noon?", false), None);
        assert_eq!(send_anyway("Files", " \n", true), None);
        assert_eq!(
            send_anyway(" ", "At noon?", false),
            Some("Send without a subject?")
        );
        assert_eq!(
            send_anyway("Lunch", "", false),
            Some("Send without any text?")
        );
        assert_eq!(
            send_anyway("", "", false),
            Some("Send without a subject or any text?")
        );
        assert_eq!(send_anyway("", "", true), Some("Send without a subject?"));
    }

    fn failed(undelivered: &[&str]) -> (OutgoingMessage, Vec<u8>) {
        let outgoing = Outgoing {
            from: Address::new(None, "me@example.com"),
            to: vec![Address::new(Some("Alice".into()), "alice@example.com")],
            cc: vec![Address::new(None, "bob@example.com")],
            subject: "Lunch".into(),
            body: "At *noon*?".into(),
            references: vec!["<1@example.com>".into()],
            attachments: vec![],
        };
        let raw = outgoing.build(&jiff::ZonedDateTime::now(), &unique());
        let recipients = ["alice@example.com", "bob@example.com", "carol@example.com"];
        let message = OutgoingMessage {
            operation_id: "op".into(),
            state: OutgoingState::Failed,
            sender: "me@example.com".into(),
            recipients: recipients.map(str::to_owned).to_vec(),
            blob_cid: String::new(),
            fingerprint: String::new(),
            logical_id: String::new(),
            created_at: String::new(),
            not_before: String::new(),
            attempts: 1,
            last_error: None,
            undelivered: undelivered
                .iter()
                .map(|to| ((*to).to_owned(), "rejected, SMTP 550".to_owned()))
                .collect(),
        };
        (message, raw)
    }

    fn emails(list: &[Address]) -> Vec<&str> {
        list.iter().map(|a| a.email.as_str()).collect()
    }

    #[test]
    fn a_refused_message_opens_again_whole_with_its_bcc() {
        let (message, raw) = failed(&[]);
        let draft = Draft::again(&message, &raw);
        assert_eq!(emails(&draft.to), ["alice@example.com"]);
        assert_eq!(emails(&draft.cc), ["bob@example.com"]);
        assert_eq!(emails(&draft.bcc), ["carol@example.com"]);
        assert_eq!(draft.subject, "Lunch");
        assert_eq!(draft.body, "At *noon*?");
        assert_eq!(draft.references, ["<1@example.com>"]);
        assert_eq!(draft.replaces.as_deref(), Some("op"));
    }

    #[test]
    fn real_and_made_up_mail_can_be_answered_once_it_is_here() {
        let mut store = fixtures::generate(&fixtures::GenerateOptions {
            seed: 9,
            message_count: 50,
            ..Default::default()
        });
        let made_up = store.messages()[0].id;
        let draft = Draft::respond(Kind::Reply, original(&store, made_up).unwrap(), "me@x.org");
        assert!(draft.kind.is_reply() && draft.subject.starts_with("Re: "));

        let raw =
            b"From: a@example.com\r\nSubject: Hi\r\nMessage-ID: <1@example.com>\r\n\r\nyo\r\n";
        let message = crate::eml::imported(raw.to_vec(), Default::default());
        let pending = fixtures::ImportedMessage {
            raw: Vec::new().into(),
            ..message.clone()
        };
        let folder = store.import("Real", vec![message]);
        let real = store.messages_in(folder)[0];
        let draft = Draft::respond(Kind::Reply, original(&store, real).unwrap(), "me@x.org");
        assert_eq!(emails(&draft.to), ["a@example.com"]);
        assert_eq!(draft.references, ["<1@example.com>"]);
        assert!(draft.body.ends_with("wrote:\n> yo"));

        store.replace_message(real, folder, pending);
        assert!(original(&store, real).is_none());
    }

    #[test]
    fn a_partly_delivered_message_goes_again_only_to_the_rest() {
        let (message, raw) = failed(&["bob@example.com"]);
        let draft = Draft::again(&message, &raw);
        assert!(draft.to.is_empty() && draft.bcc.is_empty());
        assert_eq!(emails(&draft.cc), ["bob@example.com"]);
        let (title, text) = failure_text(&message, "Lunch");
        assert_eq!(title, "A message wasn't delivered");
        assert!(text[0].contains("reached some"));
        assert_eq!(text[1], "bob@example.com: rejected, SMTP 550");
    }

    #[test]
    fn a_list_is_taken_at_its_separators_but_not_inside_quotes() {
        assert!(separated("alice@example.com,"));
        assert!(separated("a@example.com\nb@example.com"));
        assert!(!separated("\"Doe, Jane"));
        assert!(!separated("alice@example.com"));
    }

    #[test]
    fn files_are_read_with_their_type_and_folders_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.pdf");
        std::fs::write(&path, b"%PDF").unwrap();
        let file = read_file(&path).unwrap();
        assert_eq!(
            (file.name.as_str(), file.mime_type.as_str()),
            ("report.pdf", "application/pdf")
        );
        assert!(read_file(dir.path()).unwrap_err().contains("folder"));
        let big = dir.path().join("film.mp4");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_MESSAGE_BYTES + 1)
            .unwrap();
        assert!(read_file(&big).unwrap_err().contains("too large"));
    }
}
