//! What a message row shows. These are the user's choices: today they are
//! read from `layout.json`, later from settings and the theme record. Every
//! field has a default, so a partial record overrides only what it names.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    /// Avatar beside two or three lines: sender, subject, snippet.
    #[default]
    Comfortable,
    /// One line per message.
    Compact,
}

impl Density {
    pub fn toggled(self) -> Self {
        match self {
            Self::Comfortable => Self::Compact,
            Self::Compact => Self::Comfortable,
        }
    }
}

/// One switch per optional part of a row. The sender is always shown: a row
/// without it can't be told apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RowElements {
    pub avatar: bool,
    /// The dot in the leading gutter. Unread rows are still set in a heavier
    /// weight without it; that's the style's business.
    pub unread_dot: bool,
    /// Marks senders who have an ATproto handle.
    pub atproto_badge: bool,
    /// Number of messages in the conversation, when more than one.
    pub thread_count: bool,
    pub subject: bool,
    pub snippet: bool,
    pub date: bool,
    pub attachment: bool,
    pub star: bool,
    /// Replied-to marker.
    pub answered: bool,
}

impl Default for RowElements {
    fn default() -> Self {
        Self {
            avatar: true,
            unread_dot: true,
            atproto_badge: true,
            thread_count: true,
            subject: true,
            snippet: true,
            date: true,
            attachment: true,
            star: true,
            answered: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RowOptions {
    pub density: Density,
    pub elements: RowElements,
    /// Snippet lines in the comfortable density (1 or 2). Compact rows show
    /// the snippet inline after the subject.
    pub snippet_lines: u8,
}

impl Default for RowOptions {
    fn default() -> Self {
        Self {
            density: Density::default(),
            elements: RowElements::default(),
            snippet_lines: 1,
        }
    }
}

impl RowOptions {
    pub fn snippet_lines(&self) -> usize {
        usize::from(self.snippet_lines.clamp(1, 2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_record_keeps_the_other_defaults() {
        let options: RowOptions =
            serde_json::from_str(r#"{ "density": "compact", "elements": { "snippet": false } }"#)
                .unwrap();
        assert_eq!(options.density, Density::Compact);
        assert!(!options.elements.snippet);
        assert!(options.elements.avatar);
        assert_eq!(options.snippet_lines, 1);
    }
}
