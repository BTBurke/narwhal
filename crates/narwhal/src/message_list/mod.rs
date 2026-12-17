//! The message list: the open folder's messages, newest first, under a
//! header for each day.
//!
//! A row is split so each part can be switched and styled on its own:
//!
//! - [`options`]: which parts are shown, and the density (user settings)
//! - [`style`]: how each part looks, and the row height that follows
//! - [`data`]: what each part says, from the store
//! - [`parts`]: one element per part
//! - [`row`]: where the parts go
//!
//! Day headers are shorter than rows, so this is a `list` (variable
//! heights, measured as they scroll into view) seeded with the row height,
//! not a `uniform_list`. Only the items on screen are built.

pub mod data;
pub mod options;
pub mod parts;
pub mod row;
pub mod selection;
pub mod style;
mod timing;

use std::rc::Rc;

use fixtures::{MailStore, MailboxId, MailboxRole, MessageId};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;

use crate::empty::empty_state;
use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, TextRole as _};
use data::RowData;
use row::MessageRow;
use selection::ClickKind;
use style::RowStyle;

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// A day's label and, for relative labels, its full date.
    Day(SharedString, Option<SharedString>),
    Message(MessageId),
}

/// The folder's messages with a [`Entry::Day`] before each new day.
pub fn entries(store: &MailStore, folder: MailboxId, tz: &TimeZone) -> Vec<Entry> {
    let now = store.now().to_zoned_datetime(tz.clone());
    let ids = store.messages_in(folder);
    let mut out = Vec::with_capacity(ids.len() + ids.len() / 8);
    let mut current = None;
    for &id in ids {
        let at = store.message(id).received_at.to_zoned_datetime(tz.clone());
        let day = at.date();
        if current != Some(day) {
            current = Some(day);
            out.push(Entry::Day(
                data::day_label(&now, &at).into(),
                data::day_detail(&now, &at).map(Into::into),
            ));
        }
        out.push(Entry::Message(id));
    }
    out
}

/// Where an entry sits for assistive technology: its place among the
/// messages (day headers don't count), and the day it falls under when
/// that isn't today, for the row's label.
#[derive(Clone, Debug, PartialEq)]
pub struct EntryIndex {
    pub position: usize,
    pub day: Option<SharedString>,
}

/// [`EntryIndex`] for each entry, and the number of messages.
pub fn index_entries(entries: &[Entry]) -> (Vec<EntryIndex>, usize) {
    let mut out = Vec::with_capacity(entries.len());
    let mut position = 0;
    let mut day: Option<SharedString> = None;
    for entry in entries {
        match entry {
            Entry::Day(text, _) => {
                // The time alone says today; any other day is read out.
                day = (text.as_ref() != "Today").then(|| text.clone());
                out.push(EntryIndex {
                    position,
                    day: day.clone(),
                });
            }
            Entry::Message(_) => {
                out.push(EntryIndex {
                    position,
                    day: day.clone(),
                });
                position += 1;
            }
        }
    }
    (out, position)
}

/// What the list was last laid out for; a change resets its measurements.
#[derive(Clone, Copy, PartialEq)]
pub struct ListKey {
    folder: Option<MailboxId>,
    /// [`crate::search::Results::generation`], or 0 out of search.
    search: u64,
    /// [`Shell::list_revision`]: the store changed.
    revision: u64,
    row_height: Pixels,
    header_height: Pixels,
}

impl Shell {
    pub(crate) fn render_message_list(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let search = self.search.results.as_ref().map(|r| r.generation);
        if let Some(results) = &self.search.results
            && results.ids.is_empty()
        {
            return self.render_no_results(cx);
        }
        if search.is_none() && self.folder.is_none() {
            return empty_state(
                IconName::FolderClosed,
                "No folder selected",
                "Pick a folder on the left to see its mail.",
                cx,
            )
            .into_any_element();
        };
        // Trash's bar, over its list or its empty state; not over search
        // results.
        let trash = match (search, self.folder) {
            (None, Some(folder)) if self.store.mailbox(folder).role == Some(MailboxRole::Trash) => {
                Some(folder)
            }
            _ => None,
        };
        if let (None, Some(folder)) = (search, self.folder)
            && self.store.messages_in(folder).is_empty()
        {
            let empty = empty_state(
                IconName::Inbox,
                "Nothing here",
                format!("{} has no messages.", self.store.mailbox(folder).name),
                cx,
            )
            .into_any_element();
            return self.with_trash_bar(trash, empty, cx);
        }

        let options = self.row_options();
        let style = Rc::new(RowStyle::new(options.density, cx));
        let height = style.row_height(&options);
        let t = cx.tokens();
        let label = t.typography.ui.label;
        let ml = t.components.message_list.clone();
        let header_height = label.line_height + px(16.);

        let search = search.unwrap_or(0);
        let key = ListKey {
            folder: self.folder,
            search,
            revision: self.list_revision,
            row_height: height,
            header_height,
        };
        if self.list_key.map(|k| (k.folder, k.search, k.revision))
            != Some((self.folder, search, self.list_revision))
        {
            self.entries = Rc::new(match (&self.search.results, self.folder) {
                // Results go by relevance, so no day headers: each row
                // carries its date.
                (Some(results), _) => results.ids.iter().map(|&id| Entry::Message(id)).collect(),
                (None, Some(folder)) => entries(&self.store, folder, &TimeZone::system()),
                (None, None) => Vec::new(),
            });
            let (index, count) = index_entries(&self.entries);
            self.entry_index = Rc::new(index);
            self.message_count = count;
        }
        if self.list_key != Some(key) {
            let keep_scroll = self
                .list_key
                .is_some_and(|k| k.folder == self.folder && k.search == search);
            let top = self.list_state.logical_scroll_top();
            self.list_state
                .reset_with_uniform_height(self.entries.len(), height);
            if keep_scroll && top.item_ix < self.entries.len() {
                self.list_state.scroll_to(top);
            }
            self.list_key = Some(key);
        }
        if let Some(id) = self.reveal.take()
            && let Some(ix) = self.entries.iter().position(|e| *e == Entry::Message(id))
        {
            // Bring a day's header along with its first message.
            if ix > 0 && matches!(self.entries[ix - 1], Entry::Day(..)) {
                self.list_state.scroll_to_reveal_item(ix - 1);
            }
            self.list_state.scroll_to_reveal_item(ix);
        }

        let tz = TimeZone::system();
        let cursor = self.selection.cursor();
        let list = list(
            self.list_state.clone(),
            cx.processor(move |this: &mut Self, ix: usize, _, cx| {
                timing::row(|| match &this.entries[ix] {
                    Entry::Day(text, detail) => div()
                        .w_full()
                        .h(header_height)
                        .px(style.metrics.padding_x)
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(ml.day_background)
                        .border_b(px(1.))
                        .border_color(ml.day_border)
                        .text_role(&label)
                        .child(
                            div()
                                .text_color(ml.day_label)
                                .font_weight(label.strong())
                                .child(text.clone()),
                        )
                        .when_some(detail.clone(), |d, detail| {
                            d.child(
                                div()
                                    .text_color(ml.day_detail)
                                    .font_weight(label.weight)
                                    .child(detail),
                            )
                        })
                        .into_any_element(),
                    &Entry::Message(id) => MessageRow::new(
                        match &this.search.results {
                            Some(results) => RowData::new(&this.store, id, &tz).searched(
                                &this.store,
                                &tz,
                                results.snippets.get(&id),
                            ),
                            None => RowData::new(&this.store, id, &tz),
                        },
                        style.clone(),
                        options,
                        height,
                    )
                    .place(this.entry_index[ix].clone())
                    .selected(this.selection.contains(id))
                    .cursor(cursor == Some(id))
                    .drag(this.drag_for(id))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        let m = event.modifiers();
                        let kind = if m.shift {
                            ClickKind::Extend
                        } else if m.secondary(cx) {
                            ClickKind::Toggle
                        } else {
                            ClickKind::Replace
                        };
                        this.click_message(id, kind, cx);
                        // A double-click opens the message in its own window.
                        if event.click_count() >= 2 && kind == ClickKind::Replace {
                            this.open_message_window(window, cx).ok();
                        }
                    }))
                    .into_any_element(),
                })
            }),
        )
        .size_full();

        // The listbox: named after the folder, sized by its messages (on
        // the container: AT-SPI reads "n of m" from there, AccessKit #875).
        // Only rows on screen are built; the cursor row scrolls into view
        // as it moves, so the active descendant is always there.
        let base: SharedString = match (&self.search.results, self.folder) {
            (Some(_), _) => "Search results".into(),
            (None, Some(folder)) => self.store.mailbox(folder).name.clone().into(),
            (None, None) => "Messages".into(),
        };
        let name = list_name(&base, self.message_count);
        let list = div()
            .id("message-list")
            .role(Role::ListBox)
            .aria_label(name)
            .aria_size_of_set(self.message_count)
            .a11y_synthetic_children(|b| b.parent_node().set_multiselectable())
            .relative()
            .size_full()
            .bg(t.components.message_list.background)
            .child(list);
        let list = match self.render_search_header(cx) {
            Some(header) => gpui_kit::component::v_flex()
                .size_full()
                .child(header)
                .child(div().flex_1().min_h_0().child(list)),
            None => div().size_full().child(list),
        };
        let list = if timing::enabled() {
            // Painted after the list, to mark the end of its frame.
            list.child(
                canvas(|_, _, _| {}, |_, _, _, _| timing::painted())
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(px(1.)),
            )
            .into_any_element()
        } else {
            list.into_any_element()
        };
        self.with_trash_bar(trash, list, cx)
    }

    /// The Trash folder's bar above its message list: the count in Trash and
    /// "Empty Trash", styled like the reader toolbar so the two line up.
    fn with_trash_bar(
        &self,
        trash: Option<MailboxId>,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(folder) = trash else {
            return content;
        };
        let count = self.store.messages_in(folder).len();
        let t = cx.tokens();
        let rd = t.components.reader.clone();
        let ui = t.typography.ui.clone();
        let label = match count {
            1 => "1 message in Trash".to_owned(),
            n => format!(
                "{} messages in Trash",
                crate::shell::group_thousands(n as u32)
            ),
        };
        let bar = div()
            .flex_none()
            .w_full()
            .flex()
            .justify_center()
            .bg(rd.background)
            .border_b_1()
            .border_color(rd.rule)
            .child(
                h_flex()
                    .w_full()
                    .px_6()
                    .py_1p5()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_role(&ui.caption)
                            .text_color(t.colors.text.secondary)
                            .child(label),
                    )
                    .child(
                        Button::new("empty-trash")
                            .ghost()
                            .small()
                            .icon(IconName::Trash)
                            .label("Empty Trash")
                            .disabled(count == 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_empty_trash(window, cx).ok();
                            })),
                    ),
            );
        v_flex()
            .size_full()
            .child(bar)
            .child(div().relative().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}

/// The message list's accessible name, with the folder's size: "Inbox,
/// 365 messages". Orca counts a list's items from the rows built, only
/// those on screen, so it would say "list with 11 items"; the name carries
/// the real count instead.
fn list_name(base: &str, count: usize) -> SharedString {
    match count {
        0 => format!("{base}, empty"),
        1 => format!("{base}, 1 message"),
        n => format!("{base}, {n} messages"),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::{Entry, EntryIndex, entries, index_entries, list_name};
    use fixtures::MessageId;
    use jiff::tz::TimeZone;

    #[test]
    fn the_list_name_carries_the_message_count() {
        assert_eq!(list_name("Inbox", 365).as_ref(), "Inbox, 365 messages");
        assert_eq!(list_name("Drafts", 1).as_ref(), "Drafts, 1 message");
        assert_eq!(
            list_name("Search results", 0).as_ref(),
            "Search results, empty"
        );
    }

    #[test]
    fn the_index_counts_messages_only_and_names_days_other_than_today() {
        let day = |s: &'static str| Entry::Day(s.into(), None);
        let list = [
            day("Today"),
            Entry::Message(MessageId(7)),
            Entry::Message(MessageId(8)),
            day("Yesterday"),
            Entry::Message(MessageId(9)),
        ];
        let (index, count) = index_entries(&list);
        assert_eq!(count, 3);
        let at = |position, day: Option<&'static str>| EntryIndex {
            position,
            day: day.map(Into::into),
        };
        assert_eq!(
            index,
            [
                at(0, None),
                at(0, None),
                at(1, None),
                at(2, Some("Yesterday")),
                at(2, Some("Yesterday")),
            ]
        );
    }

    #[test]
    fn every_message_appears_once_under_a_day() {
        let store = fixtures::generate(&fixtures::GenerateOptions::default());
        let inbox = store.mailbox_by_role(fixtures::MailboxRole::Inbox).id;
        let list = entries(&store, inbox, &TimeZone::UTC);
        assert!(matches!(list.first(), Some(Entry::Day(..))));
        let messages = list
            .iter()
            .filter(|e| matches!(e, Entry::Message(_)))
            .count();
        assert_eq!(messages, store.messages_in(inbox).len());
        assert!(
            !list
                .windows(2)
                .any(|w| matches!(w, [Entry::Day(..), Entry::Day(..)]))
        );
    }
}
