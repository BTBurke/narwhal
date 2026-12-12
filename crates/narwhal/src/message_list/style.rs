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
use crate::theme::tokens::{AvatarTone, TextStyle};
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
    /// Spacing from the theme's density tokens; line heights from its list
    /// text roles, so a theme or the text scale that changes them changes
    /// the row height.
    pub fn new(density: Density, t: &Tokens) -> Self {
        let text = &t.typography.list;
        let (d, primary, subject, snippet) = match density {
            Density::Comfortable => (
                &t.density.comfortable,
                text.sender.line_height,
                text.subject.line_height,
                text.snippet.line_height,
            ),
            Density::Compact => (
                &t.density.compact,
                text.compact.line_height,
                text.compact.line_height,
                text.compact.line_height,
            ),
        };
        Self {
            padding_x: d.padding_x,
            padding_y: d.padding_y,
            gutter: d.gutter,
            dot: d.dot,
            avatar: d.avatar,
            avatar_gap: d.avatar_gap,
            line_gap: d.line_gap,
            primary_line: primary,
            subject_line: subject,
            snippet_line: snippet,
            icon: d.icon,
            sender_column: d.sender_column,
            divider: t.shape.hairline,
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
    pub read_dot: StyleRefinement,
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
        let m = RowMetrics::new(density, t);
        let compact = density == Density::Compact;
        let c = &t.components.message_list;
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
        let edge = t.shape.selected_edge;

        Self {
            metrics: m,
            avatar_tone: t.avatar,

            row: StyleRefinement::default()
                .border_b(m.divider)
                .border_color(c.divider),
            row_hover: StyleRefinement::default().bg(c.hover),
            row_selected: {
                let s = StyleRefinement::default().bg(c.selected);
                if f32::from(edge) > 0. {
                    s.border_l(edge).border_color(c.selected_edge)
                } else {
                    s
                }
            },

            sender: text(&sized(&list.sender), m.primary_line, c.sender),
            sender_unread: strong(&list.sender),
            subject: text(&sized(&list.subject), m.subject_line, c.subject),
            subject_unread: strong(&list.subject),
            snippet: text(&sized(&list.snippet), m.snippet_line, c.snippet),
            date: text(&list.meta, m.primary_line, c.date),
            date_unread: StyleRefinement::default()
                .text_color(c.unread_date)
                .font_weight(list.meta.strong()),

            avatar: StyleRefinement::default()
                .text_size(initials.size)
                .font_weight(initials.weight),
            unread_dot: StyleRefinement::default().bg(c.unread_dot),
            read_dot: StyleRefinement::default().bg(c.read_dot),
            badge: StyleRefinement::default().text_color(c.identity),
            thread_count: text(&list.count, list.count.line_height, c.count_text)
                .px(px(6.))
                .rounded(list.count.line_height / 2.)
                .bg(c.count_background),
            indicator: StyleRefinement::default().text_color(c.indicator),
            star: StyleRefinement::default().text_color(c.flag),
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

        // Three 20 px lines, 10 + 10 padding, 1 divider.
        assert_eq!(height(all), 81.);
        assert_eq!(height(no_snippet), 61.);
        assert_eq!(height(two_lines), 101.);
        // One 20 px line, 8 + 8 padding, 1 divider; no avatar.
        assert_eq!(height(compact), 37.);
        // Sender alone is shorter than the avatar, which then sets it.
        let sender_only = RowOptions {
            elements: RowElements {
                subject: false,
                snippet: false,
                ..RowElements::default()
            },
            ..all
        };
        assert_eq!(height(sender_only), 53.);
    }
}
