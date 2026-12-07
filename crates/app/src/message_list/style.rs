//! How each part of a row looks, kept apart from where it goes (`row.rs`)
//! and whether it's shown (`options.rs`).
//!
//! Every part and state has its own `StyleRefinement`, refined onto that
//! part's element, so a theme can restyle the date without touching the
//! subject. Colours and text come from the theme tokens.
//!
//! Line heights live in [`RowMetrics`] as well as in the refinements,
//! because the list needs the row height before it renders:
//! [`RowStyle::row_height`] adds up the lines of the parts that are on.

use gpui_kit::*;

use super::options::{Density, RowOptions};
use crate::theme::tokens::{AvatarTone, ListText, TextStyle};
use crate::theme::{ActiveTokens as _, Tokens};

#[derive(Clone, Copy, Debug)]
pub struct RowMetrics {
    pub padding_x: Pixels,
    pub padding_y: Pixels,
    /// Leading column holding the unread dot.
    pub gutter: Pixels,
    pub dot: Pixels,
    pub avatar: Pixels,
    /// Between the avatar and the text.
    pub avatar_gap: Pixels,
    /// Between the lines of a comfortable row.
    pub line_gap: Pixels,
    /// The sender line, and the only line of a compact row.
    pub primary_line: Pixels,
    pub subject_line: Pixels,
    pub snippet_line: Pixels,
    pub icon: Pixels,
    /// Compact rows put the sender in a column of this width.
    pub sender_column: Pixels,
    pub divider: Pixels,
}

impl RowMetrics {
    /// Spacing is fixed per density; line heights come from the theme's list
    /// text roles, so a theme that changes them changes the row height.
    pub fn new(density: Density, text: &ListText) -> Self {
        match density {
            Density::Comfortable => Self {
                padding_x: px(12.),
                padding_y: px(10.),
                gutter: px(14.),
                dot: px(7.),
                avatar: px(34.),
                avatar_gap: px(10.),
                line_gap: px(2.),
                primary_line: text.sender.line_height,
                subject_line: text.subject.line_height,
                snippet_line: text.snippet.line_height,
                icon: px(13.),
                sender_column: px(0.),
                divider: px(1.),
            },
            Density::Compact => Self {
                padding_x: px(10.),
                padding_y: px(5.),
                gutter: px(12.),
                dot: px(6.),
                avatar: px(20.),
                avatar_gap: px(8.),
                line_gap: px(0.),
                primary_line: text.compact.line_height,
                subject_line: text.compact.line_height,
                snippet_line: text.compact.line_height,
                icon: px(12.),
                sender_column: px(160.),
                divider: px(1.),
            },
        }
    }
}

pub struct RowStyle {
    pub metrics: RowMetrics,
    pub avatar_tone: AvatarTone,

    pub row: StyleRefinement,
    pub row_hover: StyleRefinement,
    pub row_selected: StyleRefinement,

    pub sender: StyleRefinement,
    pub sender_unread: StyleRefinement,
    pub subject: StyleRefinement,
    pub subject_unread: StyleRefinement,
    pub snippet: StyleRefinement,
    pub date: StyleRefinement,
    pub date_unread: StyleRefinement,

    pub avatar: StyleRefinement,
    pub unread_dot: StyleRefinement,
    pub badge: StyleRefinement,
    pub thread_count: StyleRefinement,
    /// Attachment and answered icons.
    pub indicator: StyleRefinement,
    pub star: StyleRefinement,
}

/// A role's size and weight on a line of the row's height.
fn text(role: &TextStyle, line: Pixels, color: Hsla) -> StyleRefinement {
    StyleRefinement::default()
        .text_size(role.size)
        .line_height(line)
        .font_weight(role.weight)
        .text_color(color)
}

fn strong(role: &TextStyle) -> StyleRefinement {
    StyleRefinement::default().font_weight(role.strong())
}

impl RowStyle {
    pub fn new(density: Density, cx: &App) -> Self {
        Self::from_tokens(density, cx.tokens())
    }

    fn from_tokens(density: Density, t: &Tokens) -> Self {
        let list = &t.typography.list;
        let m = RowMetrics::new(density, list);
        let compact = density == Density::Compact;
        let c = &t.colors;
        let (fg, muted) = (c.text.primary, c.text.secondary);
        // Compact rows take size from `compact` and weight from the part.
        let sized = |role: &TextStyle| {
            if compact {
                TextStyle {
                    size: list.compact.size,
                    ..*role
                }
            } else {
                *role
            }
        };
        let initials = if compact {
            &list.initials_compact
        } else {
            &list.initials
        };

        Self {
            metrics: m,
            avatar_tone: t.avatar,

            row: StyleRefinement::default()
                .border_b(m.divider)
                .border_color(c.border.subtle),
            row_hover: StyleRefinement::default().bg(c.state.hover),
            row_selected: StyleRefinement::default().bg(c.state.selected),

            sender: text(&sized(&list.sender), m.primary_line, fg),
            sender_unread: strong(&list.sender),
            subject: text(&sized(&list.subject), m.subject_line, fg),
            subject_unread: strong(&list.subject),
            snippet: text(&sized(&list.snippet), m.snippet_line, muted),
            date: text(&list.meta, m.primary_line, muted),
            date_unread: StyleRefinement::default().text_color(c.mail.unread),

            avatar: StyleRefinement::default()
                .text_size(initials.size)
                .font_weight(initials.weight),
            unread_dot: StyleRefinement::default().bg(c.mail.unread),
            badge: StyleRefinement::default().text_color(c.mail.atproto),
            thread_count: text(&list.count, list.count.line_height, muted)
                .px(px(5.))
                .rounded(list.count.line_height / 2.)
                .bg(c.surface.muted),
            indicator: StyleRefinement::default().text_color(muted),
            star: StyleRefinement::default().text_color(c.mail.flag),
        }
    }

    /// The height every row has with these options. Rows are uniform, so
    /// the list lays out 50k of them without measuring any.
    pub fn row_height(&self, options: &RowOptions) -> Pixels {
        let m = &self.metrics;
        let e = &options.elements;
        let content = match options.density {
            Density::Compact => m.primary_line,
            Density::Comfortable => {
                let mut h = m.primary_line;
                if e.subject {
                    h += m.line_gap + m.subject_line;
                }
                if e.snippet {
                    h += m.line_gap + m.snippet_line * options.snippet_lines() as f32;
                }
                h
            }
        };
        let content = if e.avatar {
            content.max(m.avatar)
        } else {
            content
        };
        content + m.padding_y * 2. + m.divider
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: the gpui glob would shadow `#[test]` with gpui's own.
    use super::{Density, RowOptions, RowStyle};
    use crate::message_list::options::RowElements;

    fn height(options: RowOptions) -> f32 {
        let (light, _) = crate::theme::builtin();
        let style = RowStyle::from_tokens(options.density, &light);
        f32::from(style.row_height(&options))
    }

    #[test]
    fn heights_follow_the_parts_that_are_on() {
        let all = RowOptions::default();
        let no_snippet = RowOptions {
            elements: RowElements {
                snippet: false,
                ..RowElements::default()
            },
            ..all
        };
        let two_lines = RowOptions {
            snippet_lines: 2,
            ..all
        };
        let compact = RowOptions {
            density: Density::Compact,
            ..all
        };

        // 20 + 2 + 19 + 2 + 17 lines, 10 + 10 padding, 1 divider.
        assert_eq!(height(all), 81.);
        assert_eq!(height(no_snippet), 62.);
        assert_eq!(height(two_lines), 98.);
        assert_eq!(height(compact), 31.);
        // Sender alone is shorter than the avatar, which then sets it.
        let sender_only = RowOptions {
            elements: RowElements {
                subject: false,
                snippet: false,
                ..RowElements::default()
            },
            ..all
        };
        assert_eq!(height(sender_only), 55.);
    }
}
