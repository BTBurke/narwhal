//! What one row says, worked out from the store: plain data, no styling, so
//! it can be tested and later cached without a window.

use fixtures::{ContactKind, MailStore, MessageId};
use gpui_kit::SharedString;
use jiff::{ZonedDateTime, tz::TimeZone};

/// Round for people, rounded square for senders that aren't people
/// (newsletters, services), as most mail apps do with brand icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarShape {
    Person,
    Organization,
}

#[derive(Clone, Debug)]
pub struct RowData {
    pub id: MessageId,
    /// Who the row is about: the sender, or the first recipient for mail
    /// the user sent ("To: Mateo Duarte").
    pub sender: SharedString,
    pub initials: SharedString,
    /// 0.0–1.0, stable per contact.
    pub avatar_hue: f32,
    pub avatar_shape: AvatarShape,
    pub handle: Option<SharedString>,
    pub subject: SharedString,
    pub snippet: SharedString,
    pub date: SharedString,
    pub unread: bool,
    pub starred: bool,
    pub answered: bool,
    pub attachments: usize,
    /// Messages in the conversation, this one included.
    pub thread_len: usize,
    /// In search results: the folder the message is in.
    pub folder: Option<SharedString>,
    /// In search results: where the snippet's matched words are, to show in
    /// bold.
    pub snippet_marks: Vec<std::ops::Range<usize>>,
}

impl RowData {
    pub fn new(store: &MailStore, id: MessageId, tz: &TimeZone) -> Self {
        let m = store.message(id);
        let mut from = store.contact(m.from);
        let mut sender: SharedString = from.name.clone().into();
        if from.kind == ContactKind::Me
            && let Some(first) = m.to.first()
        {
            from = store.contact(*first);
            sender = format!("To: {}", from.name).into();
        }
        let avatar_hue = match &from.atproto {
            Some(at) => f32::from(at.avatar_hue) / 360.,
            None => hue_from(&from.email),
        };
        Self {
            id,
            sender,
            initials: initials(&from.name).into(),
            avatar_hue,
            avatar_shape: match from.kind {
                ContactKind::Me | ContactKind::Person => AvatarShape::Person,
                ContactKind::Newsletter | ContactKind::Automated => AvatarShape::Organization,
            },
            handle: from.atproto.as_ref().map(|a| a.handle.clone().into()),
            subject: if m.subject.is_empty() {
                "(no subject)".into()
            } else {
                m.subject.clone().into()
            },
            snippet: m.snippet.clone().into(),
            // The day is in the group header above the row.
            date: m
                .received_at
                .to_zoned_datetime(tz.clone())
                .strftime("%H:%M")
                .to_string()
                .into(),
            unread: !m.flags.seen,
            starred: m.flags.flagged,
            answered: m.flags.answered,
            attachments: m.attachments.len(),
            thread_len: store.thread(m.thread).messages.len(),
            folder: None,
            snippet_marks: Vec::new(),
        }
    }

    /// A search result: its folder, the day as well as the time (results
    /// aren't grouped by day), and the body words around the match.
    pub fn searched(
        mut self,
        store: &MailStore,
        tz: &TimeZone,
        snippet: Option<&crate::search::Marked>,
    ) -> Self {
        let m = store.message(self.id);
        self.folder = Some(crate::shell::folder_path(store, m.mailbox).join("/").into());
        let now = store.now().to_zoned_datetime(tz.clone());
        let at = m.received_at.to_zoned_datetime(tz.clone());
        self.date = result_date(&now, &at).into();
        if let Some(marked) = snippet {
            self.snippet = marked.text.clone();
            self.snippet_marks = marked.ranges.clone();
        }
        self
    }
}

impl RowData {
    /// What a screen reader says for the row, in reading order: its state,
    /// who, what, when. Only what the row shows, except that unread is
    /// always said (without the dot, the row still shows it in its weight).
    /// `day` is the day header above the row, when that isn't today.
    pub fn label(&self, shown: &super::options::RowElements, day: Option<&str>) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.unread {
            parts.push("Unread".into());
        }
        if shown.star && self.starred {
            parts.push("Starred".into());
        }
        if shown.answered && self.answered {
            parts.push("Replied".into());
        }
        parts.push(self.sender.to_string());
        if shown.subject {
            parts.push(self.subject.to_string());
        }
        if shown.thread_count && self.thread_len > 1 {
            parts.push(format!("{} messages", self.thread_len));
        }
        if let Some(folder) = &self.folder {
            parts.push(format!("in {folder}"));
        }
        if shown.date {
            parts.push(match day {
                Some(day) => format!("{day} {}", self.date),
                None => self.date.to_string(),
            });
        }
        if shown.attachment {
            match self.attachments {
                0 => {}
                1 => parts.push("has attachment".into()),
                n => parts.push(format!("{n} attachments")),
            }
        }
        parts.join(", ")
    }
}

/// A search result's date: the time today, the weekday and time within the
/// week, "2 Dec" this year, "2 Dec 2024" before.
pub fn result_date(now: &ZonedDateTime, at: &ZonedDateTime) -> String {
    let (today, day) = (now.date(), at.date());
    let days_ago = day.duration_until(today).as_secs() / 86_400;
    if day == today {
        at.strftime("%H:%M").to_string()
    } else if (1..7).contains(&days_ago) {
        at.strftime("%a %H:%M").to_string()
    } else if day.year() == today.year() {
        at.strftime("%-d %b").to_string()
    } else {
        at.strftime("%-d %b %Y").to_string()
    }
}

/// The header for the day `at` falls on: "Today", "Yesterday", the weekday
/// within the last week, "1 December" this year, "1 December 2024" before.
/// The full date shown beside a relative day label ("Today" → "Monday 7
/// December"); none when the label already is the date.
pub fn day_detail(now: &ZonedDateTime, at: &ZonedDateTime) -> Option<String> {
    let days_ago = at.date().duration_until(now.date()).as_secs() / 86_400;
    (0..7)
        .contains(&days_ago)
        .then(|| at.strftime("%A %-d %B").to_string())
        .map(|full| {
            // "Wednesday" → just "2 December": the weekday is the label.
            if days_ago >= 2 {
                at.strftime("%-d %B").to_string()
            } else {
                full
            }
        })
}

pub fn day_label(now: &ZonedDateTime, at: &ZonedDateTime) -> String {
    let (today, day) = (now.date(), at.date());
    let days_ago = day.duration_until(today).as_secs() / 86_400;
    if day == today {
        "Today".into()
    } else if days_ago == 1 {
        "Yesterday".into()
    } else if (2..7).contains(&days_ago) {
        at.strftime("%A").to_string()
    } else if day.year() == today.year() {
        at.strftime("%-d %B").to_string()
    } else {
        at.strftime("%-d %B %Y").to_string()
    }
}

/// Up to two letters: first and last word, skipping anything that isn't a
/// letter ("Leila van der Berg" → "LB", "李伟" → "李").
pub fn initials(name: &str) -> String {
    let firsts: Vec<char> = name
        .split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphabetic()))
        .collect();
    let picked: String = match firsts.as_slice() {
        [] => String::from("?"),
        [only] => only.to_string(),
        [first, .., last] => [*first, *last].into_iter().collect(),
    };
    picked.to_uppercase()
}

/// A stable hue from a string (FNV-1a), for senders without an avatar.
pub fn hue_from(key: &str) -> f32 {
    let hash = key.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    (hash % 360) as f32 / 360.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> ZonedDateTime {
        format!("{s}[UTC]").parse().unwrap()
    }

    fn row() -> RowData {
        RowData {
            id: MessageId(0),
            sender: "Alice Smith".into(),
            initials: "AS".into(),
            avatar_hue: 0.,
            avatar_shape: AvatarShape::Person,
            handle: None,
            subject: "Lunch on Friday".into(),
            snippet: "Are you free?".into(),
            date: "14:02".into(),
            unread: true,
            starred: true,
            answered: false,
            attachments: 1,
            thread_len: 1,
            folder: None,
            snippet_marks: Vec::new(),
        }
    }

    #[test]
    fn row_labels_read_state_then_who_what_when() {
        use crate::message_list::options::RowElements;
        let all = RowElements::default();
        assert_eq!(
            row().label(&all, None),
            "Unread, Starred, Alice Smith, Lunch on Friday, 14:02, has attachment"
        );
        let read = RowData {
            unread: false,
            starred: false,
            answered: true,
            attachments: 0,
            thread_len: 3,
            ..row()
        };
        assert_eq!(
            read.label(&all, Some("Yesterday")),
            "Replied, Alice Smith, Lunch on Friday, 3 messages, Yesterday 14:02"
        );
        // Hidden parts aren't read, but unread is: the row still shows it.
        let bare = RowElements {
            unread_dot: false,
            star: false,
            subject: false,
            date: false,
            attachment: false,
            ..RowElements::default()
        };
        assert_eq!(row().label(&bare, None), "Unread, Alice Smith");
        let found = RowData {
            folder: Some("Projects/Garden".into()),
            ..row()
        };
        assert!(
            found
                .label(&all, None)
                .contains("Lunch on Friday, in Projects/Garden, 14:02")
        );
    }

    #[test]
    fn relative_dates() {
        // Monday 7 Dec 2026.
        let now = at("2026-12-07T15:00:00");
        assert_eq!(day_label(&now, &at("2026-12-07T10:42:00")), "Today");
        assert_eq!(day_label(&now, &at("2026-12-06T23:59:00")), "Yesterday");
        assert_eq!(day_label(&now, &at("2026-12-01T08:00:00")), "Tuesday");
        assert_eq!(day_label(&now, &at("2026-11-30T08:00:00")), "30 November");
        assert_eq!(
            day_label(&now, &at("2024-12-07T08:00:00")),
            "7 December 2024"
        );
        assert_eq!(result_date(&now, &at("2026-12-07T10:42:00")), "10:42");
        assert_eq!(result_date(&now, &at("2026-12-01T08:31:00")), "Tue 08:31");
        assert_eq!(result_date(&now, &at("2026-11-30T08:00:00")), "30 Nov");
        assert_eq!(result_date(&now, &at("2024-12-07T08:00:00")), "7 Dec 2024");
    }

    #[test]
    fn initials_from_names() {
        assert_eq!(initials("Mateo Duarte"), "MD");
        assert_eq!(initials("Leila van der Berg"), "LB");
        assert_eq!(initials("Dr. Ana María López"), "DL");
        assert_eq!(initials("RailPass"), "R");
        assert_eq!(initials("李伟"), "李");
        assert_eq!(initials("zoë"), "Z");
        assert_eq!(initials(""), "?");
    }

    #[test]
    fn rows_from_the_synthetic_store() {
        let store = fixtures::generate(&fixtures::GenerateOptions::default());
        let tz = TimeZone::UTC;
        let inbox = store.mailbox_by_role(fixtures::MailboxRole::Inbox).id;
        for &id in store.messages_in(inbox).iter().take(200) {
            let row = RowData::new(&store, id, &tz);
            assert!(!row.sender.is_empty());
            assert!((0.0..1.0).contains(&row.avatar_hue));
            assert!(row.thread_len >= 1);
        }
        let sent = store.mailbox_by_role(fixtures::MailboxRole::Sent).id;
        let id = store.messages_in(sent)[0];
        assert!(RowData::new(&store, id, &tz).sender.starts_with("To: "));
    }
}
