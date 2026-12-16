//! Searching mail from the title bar: the query box, its dropdown (filter
//! help, then address suggestions after `from:` and `to:`), and the results,
//! which stand in for the open folder in the message list until the search
//! ends.
//!
//! A comail account searches with its cache's index (`docs/local-store.md`,
//! "Search"); synthetic mail is matched in memory, on headers and snippets,
//! so the demo has a search too. Neither logs the query or what it found.

use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;

use fixtures::{ContactKind, MailStore, MailboxRole, Message, MessageId};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use mailcache::{Filters, MATCH_END, MATCH_START, Query, TextField, TextTerm};

use crate::shell::Shell;

/// The most results a search shows. The header still counts them all.
pub(crate) const LIMIT: usize = 500;
/// How long typing pauses before the results update.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// Folders a search leaves out unless `in:` names folders: roles (comail
/// calls Spam "junk") or names.
const LEFT_OUT: [&str; 3] = ["junk", "spam", "trash"];
/// Address suggestions in the dropdown.
const SUGGESTIONS: usize = 6;
/// The operators whose value the dropdown suggests addresses for.
const ADDRESS_OPERATORS: [&str; 2] = ["from:", "to:"];

/// Text with the ranges to show in bold: the words a search matched.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Marked {
    pub text: SharedString,
    pub ranges: Vec<Range<usize>>,
}

/// What a search found, standing in for the folder in the message list.
pub(crate) struct Results {
    /// The query text these are the results of.
    pub text: String,
    pub ids: Vec<MessageId>,
    /// Body words around the matches, for the results that have them.
    pub snippets: HashMap<MessageId, Marked>,
    /// Every match, past [`LIMIT`] too.
    pub total: usize,
    /// Matches whose body isn't downloaded yet, searched by headers only.
    pub header_only: usize,
    /// Parts of the query that were ignored, and why.
    pub warnings: Vec<String>,
    /// The folders `in:` named; empty for every folder but Spam and Trash.
    pub folders: Vec<String>,
    /// Bumped when the query text changes (not when the same query runs
    /// again after the mail changed), so the list scrolls back to the top.
    pub generation: u64,
}

/// One address the dropdown offers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Suggestion {
    pub address: String,
    pub name: Option<String>,
    pub count: usize,
}

/// The address suggestions for the operator being typed.
pub(crate) struct Suggest {
    /// Where the operator and its partial value are in the query text.
    token: Range<usize>,
    /// The operator as typed, `-` included: what an insertion keeps.
    operator: String,
    pub items: Vec<Suggestion>,
    pub highlighted: usize,
}

pub(crate) struct SearchState {
    pub input: Entity<InputState>,
    pub results: Option<Results>,
    pub suggest: Option<Suggest>,
    /// Esc closed the dropdown; typing opens it again.
    pub dropdown_hidden: bool,
    /// Empty the box on the next frame (a folder was picked, which ends the
    /// search, somewhere without a window to hand).
    pub clear_pending: bool,
    generation: u64,
    task: Option<Task<()>>,
    _subscription: Subscription,
}

impl SearchState {
    pub(crate) fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub(crate) fn focused(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }
}

impl Shell {
    pub(crate) fn new_search(window: &mut Window, cx: &mut Context<Self>) -> SearchState {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search mail"));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Change => this.search_changed(window, cx),
                InputEvent::PressEnter { .. } => this.search_enter(window, cx),
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
            });
        SearchState {
            input,
            results: None,
            suggest: None,
            dropdown_hidden: false,
            clear_pending: false,
            generation: 0,
            task: None,
            _subscription: subscription,
        }
    }

    /// The query changed: suggestions now, results after a pause.
    fn search_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.search.text(cx);
        let cursor = self.search.input.read(cx).cursor();
        self.search.dropdown_hidden = false;
        self.search.suggest = address_token(&text, cursor).map(|(token, operator, prefix)| {
            // Counted in the folders the query searches, without the token.
            let rest = format!("{}{}", &text[..token.start], &text[token.end..]);
            let items = self.suggest_addresses(&prefix, &operator, &prepare(&rest).0.filters);
            Suggest {
                token,
                operator,
                items,
                highlighted: 0,
            }
        });
        if text.trim().is_empty() {
            self.search.task = None;
            self.stop_search();
            cx.notify();
            return;
        }
        self.search.task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update(cx, |this, cx| {
                this.run_search(text);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Run `text` now and show its results.
    pub(crate) fn run_search(&mut self, text: String) {
        let generation = match &self.search.results {
            Some(results) if results.text == text => results.generation,
            Some(_) => self.search.generation + 1,
            None => {
                // Leaving the folder: its selection doesn't carry over.
                self.selection.clear();
                self.search.generation + 1
            }
        };
        self.search.generation = generation;
        let results = self.find(&text, generation);
        let store = self.store.clone();
        self.selection
            .retain(|id| store.exists(id) && results.ids.contains(&id));
        self.search.results = Some(results);
        self.list_revision += 1;
    }

    /// The mail changed: run the open search again, so moved and deleted
    /// messages show where they went (or drop out, in Trash).
    pub(crate) fn refresh_search(&mut self) {
        if let Some(text) = self.search.results.as_ref().map(|r| r.text.clone()) {
            self.run_search(text);
        }
    }

    /// Back to the folder.
    pub(crate) fn stop_search(&mut self) {
        if self.search.results.take().is_some() {
            self.selection.clear();
            self.list_revision += 1;
        }
    }

    /// End the search and empty the box. For a picked folder, which has no
    /// window at hand: the box empties on the next frame.
    pub(crate) fn end_search(&mut self) {
        if self.search.results.is_some() || self.search.suggest.is_some() {
            self.search.clear_pending = true;
        }
        self.search.task = None;
        self.search.suggest = None;
        self.stop_search();
    }

    /// Empty the box when [`end_search`](Self::end_search) asked to.
    pub(crate) fn apply_search_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.search.clear_pending) {
            self.search
                .input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    /// Enter in the box: results now, then the first of them under the
    /// cursor and the list focused, so j/k and the message keys work on them.
    fn search_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.search.text(cx);
        if text.trim().is_empty() {
            return;
        }
        self.search.task = None;
        self.search.suggest = None;
        self.run_search(text);
        if let Some(&first) = self.search.results.as_ref().and_then(|r| r.ids.first()) {
            self.reveal = Some(first);
            self.selection.click(
                first,
                crate::message_list::selection::ClickKind::Replace,
                &[first],
            );
            self.list_focus.focus(window, cx);
            // Enter, Tab or Down from the box: keyboard navigation.
            self.keyboard_mode = true;
        }
        cx.notify();
    }

    /// Down or Tab in the box while no dropdown shows: on to the results
    /// as Enter does, or with the box empty straight to the list (the
    /// folder's messages).
    fn leave_search_for_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyboard_mode = true;
        if self.search.text(cx).trim().is_empty() {
            self.list_focus.focus(window, cx);
            cx.notify();
        } else {
            self.search_enter(window, cx);
        }
    }

    /// `/`: put the cursor in the box, its text selected so typing replaces
    /// it.
    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.dropdown_hidden = false;
        self.search.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    /// Esc while the box has focus: close the dropdown, else empty the box
    /// (back to the folder), else leave the box. False when the box doesn't
    /// have focus.
    pub(crate) fn dismiss_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.search.focused(window, cx) {
            return false;
        }
        let dropdown = self
            .search
            .suggest
            .as_ref()
            .is_some_and(|s| !s.items.is_empty());
        if dropdown && !self.search.dropdown_hidden {
            self.search.dropdown_hidden = true;
        } else if !self.search.text(cx).is_empty() {
            self.end_search();
            self.apply_search_clear(window, cx);
        } else {
            self.list_focus.focus(window, cx);
        }
        cx.notify();
        true
    }

    /// Move the dropdown's highlight; false when there is no dropdown.
    pub(crate) fn step_suggestion(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        if self.search.dropdown_hidden {
            return false;
        }
        let Some(suggest) = self.search.suggest.as_mut().filter(|s| !s.items.is_empty()) else {
            return false;
        };
        let last = suggest.items.len() - 1;
        suggest.highlighted = suggest.highlighted.saturating_add_signed(by).min(last);
        cx.notify();
        true
    }

    /// Put the highlighted address in the query; false when there is no
    /// dropdown.
    pub(crate) fn accept_suggestion(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.search.dropdown_hidden {
            return false;
        }
        let Some(suggest) = self.search.suggest.take().filter(|s| !s.items.is_empty()) else {
            return false;
        };
        let text = self.search.text(cx);
        let address = &suggest.items[suggest.highlighted].address;
        let next = insert_address(&text, &suggest.token, &suggest.operator, address);
        self.search.input.update(cx, |input, cx| {
            input.set_value(next.clone(), window, cx);
        });
        // set_value sends no change event: run the new query now.
        self.run_search(next);
        cx.notify();
        true
    }

    /// The query's results, from the account's index or the synthetic store.
    fn find(&self, text: &str, generation: u64) -> Results {
        let (query, warnings) = prepare(text);
        let mut results = Results {
            text: text.to_owned(),
            ids: Vec::new(),
            snippets: HashMap::new(),
            total: 0,
            header_only: 0,
            warnings,
            folders: query.filters.folders.clone(),
            generation,
        };
        match &self.account {
            Some(account) => match account.search(&query, LIMIT) {
                Ok((found, ids)) => {
                    // The index has the confirmed mail; the projection has
                    // the local changes still waiting for the PDS on top. A
                    // match deleted or moved out of the search's folders
                    // since is left out, and not counted.
                    let mut dropped = 0;
                    results.header_only = found.header_only_matches;
                    for (id, snippet) in ids.into_iter().zip(found.snippets) {
                        let Some(id) = id.filter(|&id| in_scope(&self.store, id, &query.filters))
                        else {
                            dropped += 1;
                            continue;
                        };
                        if let Some(snippet) = snippet {
                            results.snippets.insert(id, unmark(&snippet));
                        }
                        results.ids.push(id);
                    }
                    results.total = found.total.saturating_sub(dropped);
                }
                // The error can quote the query, which is never logged.
                Err(_) => {
                    tracing::warn!("search failed");
                    results.warnings.push("Search failed".into());
                }
            },
            None => {
                let (ids, total) = search_store(&self.store, &query, LIMIT);
                let words = highlight_words(&query);
                for &id in &ids {
                    let marked = mark_words(&self.store.message(id).snippet, &words);
                    if !marked.ranges.is_empty() {
                        results.snippets.insert(id, marked);
                    }
                }
                results.ids = ids;
                results.total = total;
            }
        }
        results
    }

    /// The addresses to offer after `operator`: those starting with
    /// `prefix`, each with the number of messages the inserted
    /// `operator:address` would find in `scope` (sender for `from:`, To and
    /// Cc for `to:`), counted on what the list shows, local changes included.
    fn suggest_addresses(&self, prefix: &str, operator: &str, scope: &Filters) -> Vec<Suggestion> {
        // The index ranks addresses by every message they're on; take more
        // than needed, as some count less (or nothing) here.
        let candidates: Vec<(String, Option<String>)> = match &self.account {
            Some(account) => account
                .suggest_addresses(prefix, SUGGESTIONS * 4)
                .unwrap_or_default()
                .into_iter()
                .map(|s| (s.address, s.name))
                .collect(),
            None => {
                let prefix = prefix.to_lowercase();
                self.store
                    .contacts()
                    .iter()
                    .filter(|c| c.kind != ContactKind::Me)
                    .filter(|c| {
                        c.email.to_lowercase().starts_with(&prefix) || has_word(&c.name, &prefix)
                    })
                    .map(|c| (c.email.clone(), Some(c.name.clone())))
                    .collect()
            }
        };
        let role = if operator
            .trim_start_matches('-')
            .eq_ignore_ascii_case("from:")
        {
            Role::Sender
        } else {
            Role::Recipient
        };
        count_suggestions(&self.store, candidates, role, scope, SUGGESTIONS)
    }
}

/// Parse the query and add the default scope: every folder but Spam and
/// Trash, unless it names folders with `in:`.
pub(crate) fn prepare(text: &str) -> (Query, Vec<String>) {
    let parsed = mailcache::parse_query(text);
    let mut query = parsed.query;
    if query.filters.folders.is_empty() {
        query.filters.exclude_folders = LEFT_OUT.iter().map(|f| (*f).to_owned()).collect();
    }
    let warnings = parsed.warnings.iter().map(ToString::to_string).collect();
    (query, warnings)
}

/// The index's snippet, its match markers turned into ranges.
pub(crate) fn unmark(snippet: &str) -> Marked {
    let mut text = String::with_capacity(snippet.len());
    let mut ranges = Vec::new();
    let mut start = None;
    for ch in snippet.chars() {
        match ch {
            MATCH_START => start = Some(text.len()),
            MATCH_END => {
                if let Some(start) = start.take()
                    && start < text.len()
                {
                    ranges.push(start..text.len());
                }
            }
            ch => text.push(ch),
        }
    }
    Marked {
        text: text.into(),
        ranges,
    }
}

/// The words of the query worth showing in bold in a snippet: its plain
/// and phrase terms, not the negated or field ones.
fn highlight_words(query: &Query) -> Vec<String> {
    query
        .terms
        .iter()
        .filter(|t| !t.negated && t.field.is_none())
        .map(|t| t.text.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

/// Mark where each of `words` starts a word in `text`, case ignored.
pub(crate) fn mark_words(text: &str, words: &[String]) -> Marked {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut previous: Option<char> = None;
    for (at, ch) in text.char_indices() {
        let word_start = previous.is_none_or(|p| !p.is_alphanumeric());
        previous = Some(ch);
        if !word_start {
            continue;
        }
        if let Some(end) = words.iter().filter_map(|w| match_at(text, at, w)).max()
            && ranges.last().is_none_or(|r| r.end <= at)
        {
            ranges.push(at..end);
        }
    }
    Marked {
        text: text.to_owned().into(),
        ranges,
    }
}

/// Where `word` (lowercase) ends if it starts `text` at byte `at`.
fn match_at(text: &str, at: usize, word: &str) -> Option<usize> {
    let mut hay = text[at..].char_indices();
    for want in word.chars() {
        let (_, got) = hay.next()?;
        if !got.to_lowercase().eq(want.to_lowercase()) {
            return None;
        }
    }
    Some(hay.next().map_or(text.len(), |(i, _)| at + i))
}

/// Whether `word` starts a word of `hay`, case ignored.
fn has_word(hay: &str, word: &str) -> bool {
    let word = word.to_lowercase();
    !mark_words(hay, std::slice::from_ref(&word))
        .ranges
        .is_empty()
}

/// Synthetic mail: the messages that match, newest first, at most `limit`,
/// and how many matched in all.
pub(crate) fn search_store(
    store: &MailStore,
    query: &Query,
    limit: usize,
) -> (Vec<MessageId>, usize) {
    let filters = &query.filters;
    let day = |m: &Message| m.received_at.strftime("%Y-%m-%d").to_string();
    let term_matches = |m: &Message, term: &TextTerm| {
        let from = store.contact(m.from);
        let from = format!("{} {}", from.name, from.email);
        let to = || {
            m.to.iter()
                .chain(&m.cc)
                .map(|&c| {
                    let c = store.contact(c);
                    format!("{} {}", c.name, c.email)
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        match term.field {
            Some(TextField::From) => has_word(&from, &term.text),
            Some(TextField::To) => has_word(&to(), &term.text),
            Some(TextField::Subject) => has_word(&m.subject, &term.text),
            None => [from.as_str(), &to(), &m.subject, &m.snippet]
                .iter()
                .any(|hay| has_word(hay, &term.text)),
        }
    };
    let mut found: Vec<&Message> = store
        .messages()
        .iter()
        .filter(|m| in_scope(store, m.id, filters))
        .filter(|m| !filters.has_attachment || !m.attachments.is_empty())
        .filter(|m| !filters.is_unread || !m.flags.seen)
        .filter(|m| !filters.is_read || m.flags.seen)
        .filter(|m| !filters.is_flagged || m.flags.flagged)
        .filter(|m| filters.before.as_ref().is_none_or(|d| day(m) < *d))
        .filter(|m| filters.after.as_ref().is_none_or(|d| day(m) > *d))
        .filter(|m| query.terms.iter().all(|t| term_matches(m, t) != t.negated))
        .collect();
    found.sort_by(|a, b| b.received_at.cmp(&a.received_at).then(a.id.0.cmp(&b.id.0)));
    let total = found.len();
    (found.into_iter().take(limit).map(|m| m.id).collect(), total)
}

/// Which addresses of a message an address operator matches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    /// `from:`
    Sender,
    /// `to:`: To and Cc.
    Recipient,
}

/// `candidates` with how many messages in `scope` have them in `role`,
/// most first, those with none left out, at most `limit`.
fn count_suggestions(
    store: &MailStore,
    candidates: Vec<(String, Option<String>)>,
    role: Role,
    scope: &Filters,
    limit: usize,
) -> Vec<Suggestion> {
    let mut counts: HashMap<String, usize> = candidates
        .iter()
        .map(|(address, _)| (address.to_lowercase(), 0))
        .collect();
    let mut seen: Vec<String> = Vec::new();
    for m in store.messages() {
        if !in_scope(store, m.id, scope) {
            continue;
        }
        seen.clear();
        let contacts: Vec<fixtures::ContactId> = match role {
            Role::Sender => vec![m.from],
            Role::Recipient => m.to.iter().chain(&m.cc).copied().collect(),
        };
        for c in contacts {
            let address = store.contact(c).email.to_lowercase();
            // Once per message, even when To and Cc both have it.
            if seen.contains(&address) {
                continue;
            }
            if let Some(n) = counts.get_mut(&address) {
                *n += 1;
            }
            seen.push(address);
        }
    }
    let mut out: Vec<Suggestion> = candidates
        .into_iter()
        .map(|(address, name)| Suggestion {
            count: counts.get(&address.to_lowercase()).copied().unwrap_or(0),
            address,
            name,
        })
        .filter(|s| s.count > 0)
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then(a.address.cmp(&b.address)));
    out.dedup_by(|a, b| a.address.eq_ignore_ascii_case(&b.address));
    out.truncate(limit);
    out
}

/// Whether message `id` is shown (not deleted, locally included) and in the
/// folders a search with `filters` looks in.
fn in_scope(store: &MailStore, id: MessageId, filters: &Filters) -> bool {
    if !store.exists(id) {
        return false;
    }
    let m = store.message(id);
    filters.folders.iter().all(|f| folder_matches(store, m, f))
        && !filters
            .exclude_folders
            .iter()
            .any(|f| folder_matches(store, m, f))
}

/// Whether `m` is in the folder `wanted` names, by name or role (comail
/// calls Spam "junk").
fn folder_matches(store: &MailStore, m: &Message, wanted: &str) -> bool {
    let mailbox = store.mailbox(m.mailbox);
    let wanted = wanted.trim_matches('/').to_lowercase();
    let role = mailbox.role.map(|r| match r {
        MailboxRole::Inbox => "inbox",
        MailboxRole::Drafts => "drafts",
        MailboxRole::Sent => "sent",
        MailboxRole::Archive => "archive",
        MailboxRole::Spam => "junk",
        MailboxRole::Trash => "trash",
    });
    mailbox.name.to_lowercase() == wanted || role == Some(wanted.as_str())
}

/// The `from:` or `to:` being typed at `cursor`: where it is, the operator
/// as typed (`-` included), and the partial address after it.
pub(crate) fn address_token(text: &str, cursor: usize) -> Option<(Range<usize>, String, String)> {
    let cursor = cursor.min(text.len());
    if !text.is_char_boundary(cursor) {
        return None;
    }
    let start = text[..cursor].rfind(char::is_whitespace).map_or(0, |i| {
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    let token = &text[start..cursor];
    let bare = token.strip_prefix('-').unwrap_or(token);
    let lower = bare.to_lowercase();
    let operator = ADDRESS_OPERATORS.iter().find(|op| lower.starts_with(*op))?;
    let split = token.len() - bare.len() + operator.len();
    let prefix = token[split..].trim_matches('"').to_owned();
    Some((start..cursor, token[..split].to_owned(), prefix))
}

/// The query with the token at `token` replaced by `operator` and
/// `address`, and a space after it to go on typing.
pub(crate) fn insert_address(
    text: &str,
    token: &Range<usize>,
    operator: &str,
    address: &str,
) -> String {
    let rest = text[token.end..].trim_start();
    let mut out = format!("{}{operator}{address} ", &text[..token.start]);
    out.push_str(rest);
    out
}

/// The dropdown's filter help: what to type, and what it does.
const HELP: [(&str, &str); 8] = [
    ("from:", "sender's name or address"),
    ("to:", "a recipient, To or Cc"),
    ("subject:", "words in the subject"),
    ("in:", "a folder, such as in:archive"),
    ("has:attachment", "messages with files"),
    ("is:unread  is:starred", "by state; is:read too"),
    ("before:  after:", "a day, as YYYY-MM-DD"),
    ("\"a phrase\"  -word", "words together; leave a word out"),
];

impl Shell {
    /// The query box in the title bar, with its dropdown while it has focus.
    pub(crate) fn render_search_box(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        use crate::theme::{ActiveTokens as _, TextRole as _};
        use gpui_kit::assets::IconName;
        use gpui_kit::component::input::{Enter, IndentInline, Input, MoveDown, MoveUp};
        use gpui_kit::component::{Icon, h_flex, v_flex};
        use gpui_kit::prelude::FluentBuilder as _;

        let t = cx.tokens();
        let tb = t.components.title_bar.clone();
        let menu = t.components.menu.clone();
        let ui = t.typography.ui.clone();
        let (radius, menu_radius) = (t.shape.radius_md, t.shape.radius_lg);
        let (selected, secondary) = (t.colors.state.selected, t.colors.text.secondary);
        let focused = self.search.focused(window, cx);
        let text_empty = self.search.input.read(cx).value().is_empty();

        let dropdown = (focused && !self.search.dropdown_hidden).then(|| {
            let row = |id: usize| {
                h_flex()
                    .id(("search-row", id))
                    .w_full()
                    .px_3()
                    .py_1()
                    .gap_3()
                    .rounded(radius)
            };
            let panel = v_flex()
                .w(px(420.))
                .max_w(px(560.))
                .py_1p5()
                .px_1p5()
                .bg(menu.background)
                .border_1()
                .border_color(menu.border)
                .rounded(menu_radius)
                .shadow_lg()
                .text_role(&ui.body)
                .text_color(menu.text)
                .occlude();
            match &self.search.suggest {
                Some(suggest) if !suggest.items.is_empty() => {
                    let heading = format!(
                        "{} people you mail with",
                        suggest.operator.trim_start_matches('-')
                    );
                    let panel = panel.child(
                        div()
                            .px_3()
                            .py_1()
                            .text_role(&ui.caption)
                            .text_color(menu.heading)
                            .child(heading),
                    );
                    let rows = suggest.items.iter().enumerate().map(|(ix, s)| {
                        let count = match s.count {
                            1 => "1 message".to_owned(),
                            n => format!("{n} messages"),
                        };
                        row(ix)
                            .when(ix == suggest.highlighted, |r| r.bg(selected))
                            .hover(|r| r.bg(menu.hover))
                            .cursor_pointer()
                            .child(div().flex_1().min_w_0().truncate().child(match &s.name {
                                Some(name) if !name.is_empty() => {
                                    format!("{name}  ·  {}", s.address)
                                }
                                _ => s.address.clone(),
                            }))
                            .child(div().flex_none().text_color(menu.shortcut).child(count))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(s) = this.search.suggest.as_mut() {
                                    s.highlighted = ix;
                                }
                                this.accept_suggestion(window, cx);
                            }))
                    });
                    Some(
                        panel.children(rows).child(
                            div()
                                .px_3()
                                .pt_1()
                                .text_role(&ui.caption)
                                .text_color(menu.shortcut)
                                .child("↑↓ to choose · Tab or Enter inserts"),
                        ),
                    )
                }
                _ if text_empty => {
                    let rows = HELP.iter().enumerate().map(|(ix, (what, does))| {
                        row(ix)
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(170.))
                                    .text_color(menu.text)
                                    .child(*what),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(secondary)
                                    .child(*does),
                            )
                    });
                    Some(
                        panel
                            .child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .text_role(&ui.caption)
                                    .text_color(menu.heading)
                                    .child("Search with"),
                            )
                            .children(rows)
                            .child(
                                div()
                                    .px_3()
                                    .pt_1()
                                    .text_role(&ui.caption)
                                    .text_color(menu.shortcut)
                                    .child("Spam and Trash are left out unless in: names them"),
                            ),
                    )
                }
                _ => None,
            }
        });

        h_flex()
            .id("search")
            .relative()
            .flex_1()
            .min_w(px(120.))
            .h(px(38.))
            .pl_3()
            .pr_1()
            .gap_2()
            .rounded(radius)
            .bg(tb.search_background)
            .text_color(tb.search_text)
            .text_role(&ui.body)
            .key_context("Search")
            // The dropdown takes the arrows, Tab and Enter while it shows.
            // Without one, Down and Tab go on to the results, as Enter does.
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.step_suggestion(-1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                if !this.step_suggestion(1, cx) {
                    this.leave_search_for_list(window, cx);
                }
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if !this.accept_suggestion(window, cx) {
                    this.leave_search_for_list(window, cx);
                }
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                if this.accept_suggestion(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(
                Icon::new(IconName::Search)
                    .size(px(16.))
                    .text_color(tb.search_placeholder),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search.input)
                        .appearance(false)
                        .text_color(tb.search_text),
                ),
            )
            .when(!text_empty, |bar| {
                bar.child(
                    div()
                        .id("search-clear")
                        .flex_none()
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(radius)
                        .cursor_pointer()
                        .text_color(tb.search_placeholder)
                        .hover(|s| s.bg(tb.control_hover))
                        .child(Icon::new(IconName::Close).size(px(14.)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.end_search();
                            this.apply_search_clear(window, cx);
                            cx.notify();
                        })),
                )
            })
            .when_some(dropdown.flatten(), |bar, panel| {
                // Just under the box; deferred so it paints over the panes.
                bar.child(div().absolute().top(px(42.)).left_0().child(deferred(
                    anchored().snap_to_window_with_margin(px(8.)).child(panel),
                )))
            })
            .into_any_element()
    }
}

impl Shell {
    /// Above the results: how many, where it looked, and what it couldn't
    /// read (bodies not downloaded yet, ignored filters).
    pub(crate) fn render_search_header(&self, cx: &App) -> Option<Div> {
        use crate::theme::{ActiveTokens as _, TextRole as _};
        use gpui_kit::component::{h_flex, v_flex};
        use gpui_kit::prelude::FluentBuilder as _;

        let results = self.search.results.as_ref()?;
        let t = cx.tokens();
        let ml = t.components.message_list.clone();
        let label = t.typography.ui.label;
        let caption = t.typography.ui.caption;
        let warning = t.colors.status.caution;
        let count = match (results.total, results.ids.len()) {
            (0, _) => "no results".to_owned(),
            (1, _) => "1 result".to_owned(),
            (n, shown) if shown < n => format!("{n} results, the best {shown} shown"),
            (n, _) => format!("{n} results"),
        };
        Some(
            v_flex()
                .flex_none()
                .w_full()
                .px_3()
                .py_1p5()
                .gap_0p5()
                .bg(ml.day_background)
                .border_b(px(1.))
                .border_color(ml.day_border)
                .text_role(&label)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .text_color(ml.day_label)
                                .font_weight(label.strong())
                                .child(format!("Search · {count}")),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(ml.day_detail)
                                .child(scope_label(&results.folders)),
                        ),
                )
                .when(results.header_only > 0, |d| {
                    d.child(
                        div()
                            .text_role(&caption)
                            .text_color(ml.day_detail)
                            .child(header_only_note(results.header_only)),
                    )
                })
                .children(results.warnings.iter().map(|w| {
                    div()
                        .text_role(&caption)
                        .text_color(warning)
                        .child(w.clone())
                })),
        )
    }

    /// No results: say so, and offer every folder when `in:` narrowed it.
    pub(crate) fn render_no_results(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::theme::{ActiveTokens as _, TextRole as _};
        use gpui_kit::assets::IconName;
        use gpui_kit::component::{Icon, v_flex};
        use gpui_kit::prelude::FluentBuilder as _;

        let Some(results) = &self.search.results else {
            return div().into_any_element();
        };
        let t = cx.tokens();
        let ui = t.typography.ui.clone();
        let (primary, secondary, tertiary, link) = (
            t.colors.text.primary,
            t.colors.text.secondary,
            t.colors.text.tertiary,
            t.colors.border.focus,
        );
        let scoped = !results.folders.is_empty();
        let body = v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_2()
            .px_6()
            .child(
                Icon::new(IconName::Search)
                    .size(px(28.))
                    .text_color(tertiary),
            )
            .child(
                div()
                    .text_role(&ui.body)
                    .font_weight(ui.body.strong())
                    .text_color(primary)
                    .child("Nothing matches"),
            )
            .when(results.header_only > 0, |d| {
                d.child(
                    div()
                        .text_role(&ui.caption)
                        .text_color(secondary)
                        .text_center()
                        .child(header_only_note(results.header_only)),
                )
            })
            .when(scoped, |d| {
                d.child(
                    div()
                        .id("search-everywhere")
                        .text_role(&ui.body)
                        .text_color(link)
                        .cursor_pointer()
                        .child("Search every folder instead")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let text = without_folders(&this.search.text(cx));
                            this.search
                                .input
                                .update(cx, |input, cx| input.set_value(text.clone(), window, cx));
                            this.run_search(text);
                            cx.notify();
                        })),
                )
            });
        v_flex()
            .size_full()
            .bg(t.components.message_list.background)
            .children(self.render_search_header(cx))
            .child(body)
            .into_any_element()
    }
}

fn scope_label(folders: &[String]) -> String {
    match folders {
        [] => "All folders but Spam and Trash".to_owned(),
        folders => format!("In {}", folders.join(" and ")),
    }
}

fn header_only_note(n: usize) -> String {
    match n {
        1 => "1 not downloaded yet, searched by sender and subject only".to_owned(),
        n => format!("{n} not downloaded yet, searched by sender and subject only"),
    }
}

/// The query without its `in:` filters.
fn without_folders(text: &str) -> String {
    text.split_whitespace()
        .filter(|w| !w.to_lowercase().starts_with("in:"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::{
        Role, address_token, count_suggestions, insert_address, mark_words, prepare, search_store,
        unmark,
    };

    #[test]
    fn snippets_turn_markers_into_ranges() {
        let marked = unmark("the \u{1}budget\u{2} and \u{1}invoices\u{2}…");
        assert_eq!(marked.text.as_ref(), "the budget and invoices…");
        assert_eq!(marked.ranges, vec![4..10, 15..23]);
    }

    #[test]
    fn words_are_marked_at_word_starts_case_ignored() {
        let marked = mark_words("Budget: the budgeted Rebudget", &["budget".into()]);
        assert_eq!(marked.ranges, vec![0..6, 12..18]);
        let marked = mark_words("Ünïcode ünï", &["ünï".into()]);
        assert_eq!(marked.ranges.len(), 2);
    }

    #[test]
    fn the_default_scope_leaves_spam_and_trash_out() {
        let (query, warnings) = prepare("budget");
        assert!(warnings.is_empty());
        assert_eq!(query.filters.exclude_folders, ["junk", "spam", "trash"]);
        let (query, _) = prepare("budget in:trash");
        assert!(query.filters.exclude_folders.is_empty());
        let (_, warnings) = prepare("before:2026-13-01");
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn address_tokens_are_found_and_replaced() {
        let text = "budget -from:ya";
        let (token, operator, prefix) = address_token(text, text.len()).unwrap();
        assert_eq!(
            (&text[token.clone()], operator.as_str(), prefix.as_str()),
            ("-from:ya", "-from:", "ya")
        );
        assert_eq!(
            insert_address(text, &token, &operator, "yara@uni.example"),
            "budget -from:yara@uni.example "
        );
        assert!(address_token("budget yara", 11).is_none());
        let (_, operator, prefix) = address_token("To:", 3).unwrap();
        assert_eq!((operator.as_str(), prefix.as_str()), ("To:", ""));
    }

    #[test]
    fn synthetic_mail_matches_terms_filters_and_scope() {
        let store = fixtures::generate(&fixtures::GenerateOptions::default());
        let trash = store.mailbox_by_role(fixtures::MailboxRole::Trash).id;
        let (all, total) = search_store(&store, &prepare("").0, usize::MAX);
        assert_eq!(all.len(), total);
        assert!(all.iter().all(|&id| store.message(id).mailbox != trash));
        assert!(
            all.windows(2)
                .all(|w| { store.message(w[0]).received_at >= store.message(w[1]).received_at })
        );

        let in_trash = search_store(&store, &prepare("in:trash").0, usize::MAX).0;
        assert_eq!(in_trash.len(), store.messages_in(trash).len());

        let some = store.message(all[0]);
        let word = some
            .subject
            .split(|c: char| !c.is_alphanumeric())
            .find(|w| w.len() > 3)
            .unwrap()
            .to_lowercase();
        let (found, _) = search_store(&store, &prepare(&format!("subject:{word}")).0, usize::MAX);
        assert!(found.contains(&some.id));
        let (unread, _) = search_store(&store, &prepare("is:unread").0, usize::MAX);
        assert!(unread.iter().all(|&id| !store.message(id).flags.seen));
        let (limited, total) = search_store(&store, &prepare("").0, 3);
        assert_eq!(limited.len(), 3);
        assert!(total > 3);
    }

    /// The dropdown counts what inserting the address would find: only the
    /// role the operator matches, in the search's folders, after local moves
    /// and deletes (QA: Trash and deleted mail were counted).
    #[test]
    fn suggestion_counts_follow_role_scope_and_local_changes() {
        let mut store = fixtures::generate(&fixtures::GenerateOptions::default());
        let scope = prepare("").0.filters;
        let count = |store: &fixtures::MailStore, address: &str, role: Role| {
            count_suggestions(store, vec![(address.to_owned(), None)], role, &scope, 6)
                .first()
                .map_or(0, |s| s.count)
        };
        let search_total =
            |store: &fixtures::MailStore, query: &str| search_store(store, &prepare(query).0, 0).1;

        // Someone who has sent some of the mail the default search sees.
        let (_, total) = search_store(&store, &prepare("").0, usize::MAX);
        assert!(total > 0);
        let sender = store
            .messages()
            .iter()
            .find(|m| store.exists(m.id) && store.mailbox(m.mailbox).role.is_none())
            .map(|m| store.contact(m.from).email.clone())
            .unwrap();
        let from = count(&store, &sender, Role::Sender);
        assert!(from > 0);
        assert_eq!(from, search_total(&store, &format!("from:{sender}")));

        // Moving one of their messages to Trash, or deleting one, counts it out.
        let ids: Vec<_> = store
            .messages()
            .iter()
            .filter(|m| store.exists(m.id) && store.contact(m.from).email == sender)
            .map(|m| m.id)
            .collect();
        let trash = store.mailbox_by_role(fixtures::MailboxRole::Trash).id;
        let moved = ids
            .iter()
            .copied()
            .find(|&id| store.message(id).mailbox != trash)
            .unwrap();
        assert!(store.move_to(moved, trash));
        assert_eq!(count(&store, &sender, Role::Sender), from - 1);
        let gone = ids
            .iter()
            .copied()
            .find(|&id| id != moved && store.message(id).mailbox != trash);
        if let Some(gone) = gone {
            assert!(store.destroy(gone));
            assert_eq!(count(&store, &sender, Role::Sender), from - 2);
        }

        // As a recipient they count To and Cc, once per message.
        let me = store
            .contacts()
            .iter()
            .find(|c| c.kind == fixtures::ContactKind::Me)
            .unwrap()
            .email
            .clone();
        let to_me = count(&store, &me, Role::Recipient);
        assert!(to_me > 0);
        assert_eq!(to_me, search_total(&store, &format!("to:{me}")));
        assert_eq!(
            count(&store, &me, Role::Sender),
            search_total(&store, &format!("from:{me}"))
        );
    }
}
