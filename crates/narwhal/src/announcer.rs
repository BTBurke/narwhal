//! What the window says to screen readers without moving focus: command
//! results ("Archived 3 messages"), notices and errors, and the message the
//! reader opens. One live region for the whole window, mounted once by the
//! shell and drawn at no size: the visible notice in the status bar stays as
//! it was.

use gpui_kit::component::live_region::LiveRegion;
use gpui_kit::*;

/// Appended to say the same text twice: a live region is silent when its
/// text doesn't change. A plain space, which every font has: the region is
/// laid out like any text, and a zero-width space sends gpui looking for a
/// fallback font.
const REPEAT: char = ' ';

#[derive(Default)]
pub(crate) struct Announcer {
    text: SharedString,
    assertive: bool,
}

impl Announcer {
    /// Say `text` once the current speech ends.
    pub(crate) fn polite(&mut self, text: impl Into<SharedString>) {
        self.say(text.into(), false);
    }

    /// Say `text` now, interrupting: for errors.
    pub(crate) fn assertive(&mut self, text: impl Into<SharedString>) {
        self.say(text.into(), true);
    }

    fn say(&mut self, text: SharedString, assertive: bool) {
        self.assertive = assertive;
        self.text = if self.text.trim_end_matches(REPEAT) == text.as_ref() {
            if self.text.ends_with(REPEAT) {
                text
            } else {
                format!("{text}{REPEAT}").into()
            }
        } else {
            text
        };
    }

    #[cfg(test)]
    fn text(&self) -> &str {
        self.text.trim_end_matches(REPEAT)
    }

    pub(crate) fn render(&self) -> impl IntoElement {
        let region = LiveRegion::new("announcer", self.text.clone())
            .absolute()
            .size_0()
            .overflow_hidden();
        if self.assertive {
            region.assertive()
        } else {
            region
        }
    }
}

/// What a message edit did, for the announcer: "Archived", "Moved 3
/// messages to Trash".
pub(crate) fn edit_result(verb: &str, count: usize, after: &str) -> String {
    let after = if after.is_empty() {
        String::new()
    } else {
        format!(" {after}")
    };
    match count {
        1 => format!("{verb}{after}"),
        n => format!("{verb} {n} messages{after}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Announcer, edit_result};

    #[test]
    fn saying_the_same_thing_twice_changes_the_text() {
        let mut a = Announcer::default();
        a.polite("Archived");
        let first = a.text.clone();
        a.polite("Archived");
        assert_ne!(a.text, first, "a live region is silent on unchanged text");
        assert_eq!(a.text(), "Archived");
        a.polite("Archived");
        assert_eq!(a.text, first);
        a.assertive("toggle-star: no message selected");
        assert_eq!(a.text(), "toggle-star: no message selected");
        assert!(a.assertive);
    }

    #[test]
    fn edit_results_count_only_when_more_than_one() {
        assert_eq!(edit_result("Archived", 1, ""), "Archived");
        assert_eq!(edit_result("Archived", 3, ""), "Archived 3 messages");
        assert_eq!(
            edit_result("Moved", 2, "to Trash"),
            "Moved 2 messages to Trash"
        );
        assert_eq!(edit_result("Marked", 1, "as read"), "Marked as read");
    }
}
