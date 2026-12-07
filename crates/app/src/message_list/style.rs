//! How each part of a row looks, kept apart from where it goes (`row.rs`)
//! and whether it's shown (`options.rs`).
//!
//! Every part and state has its own `StyleRefinement`, refined onto that
//! part's element, so a theme can restyle the date without touching the
//! subject. Today this is derived from the gpui-kit theme; the theming
//! subtask replaces [`RowStyle::new`] with one built from token data.
//!
//! Line heights and sizes live in [`RowMetrics`] rather than in the
//! refinements, because the list needs the row height before it renders:
//! [`RowStyle::row_height`] adds up the lines of the parts that are on.

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;

use super::options::{Density, RowOptions};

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
    pub fn for_density(density: Density) -> Self {
        match density {
            Density::Comfortable => Self {
                padding_x: px(12.),
                padding_y: px(10.),
                gutter: px(14.),
                dot: px(7.),
                avatar: px(34.),
                avatar_gap: px(10.),
                line_gap: px(2.),
                primary_line: px(20.),
                subject_line: px(19.),
                snippet_line: px(17.),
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
                primary_line: px(20.),
                subject_line: px(20.),
                snippet_line: px(20.),
                icon: px(12.),
                sender_column: px(160.),
                divider: px(1.),
            },
        }
    }
}

/// Saturation and lightness for generated avatars; the hue comes from the
/// contact.
#[derive(Clone, Copy, Debug)]
pub struct AvatarTone {
    pub saturation: f32,
    pub lightness: f32,
    pub text: Hsla,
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

fn text(size: f32, line: Pixels, color: Hsla) -> StyleRefinement {
    StyleRefinement::default()
        .text_size(px(size))
        .line_height(line)
        .text_color(color)
}

impl RowStyle {
    pub fn new(density: Density, cx: &App) -> Self {
        Self::from_theme(density, cx.theme())
    }

    fn from_theme(density: Density, theme: &Theme) -> Self {
        let m = RowMetrics::for_density(density);
        let compact = density == Density::Compact;
        let (fg, muted) = (theme.foreground, theme.muted_foreground);
        let (sender_size, subject_size, snippet_size, date_size) = if compact {
            (13., 13., 13., 12.)
        } else {
            (14., 13.5, 12.5, 12.)
        };

        Self {
            metrics: m,
            avatar_tone: if theme.is_dark() {
                AvatarTone {
                    saturation: 0.35,
                    lightness: 0.38,
                    text: hsla(0., 0., 1., 0.92),
                }
            } else {
                AvatarTone {
                    saturation: 0.45,
                    lightness: 0.62,
                    text: hsla(0., 0., 1., 1.),
                }
            },

            row: StyleRefinement::default()
                .border_b(m.divider)
                .border_color(theme.border.opacity(0.6)),
            row_hover: StyleRefinement::default().bg(theme.list_hover),
            row_selected: StyleRefinement::default().bg(theme.list_active),

            sender: text(sender_size, m.primary_line, fg).font_weight(FontWeight::NORMAL),
            sender_unread: StyleRefinement::default().font_weight(FontWeight::SEMIBOLD),
            subject: text(
                subject_size,
                if compact {
                    m.primary_line
                } else {
                    m.subject_line
                },
                fg,
            ),
            subject_unread: StyleRefinement::default().font_weight(FontWeight::MEDIUM),
            snippet: text(
                snippet_size,
                if compact {
                    m.primary_line
                } else {
                    m.snippet_line
                },
                muted,
            ),
            date: text(date_size, m.primary_line, muted),
            date_unread: StyleRefinement::default().text_color(theme.blue),

            avatar: StyleRefinement::default()
                .text_size(px(if compact { 9. } else { 13. }))
                .font_weight(FontWeight::SEMIBOLD),
            unread_dot: StyleRefinement::default().bg(theme.blue),
            badge: StyleRefinement::default().text_color(theme.blue),
            thread_count: text(11., px(16.), muted)
                .font_weight(FontWeight::MEDIUM)
                .px(px(5.))
                .rounded(px(8.))
                .bg(theme.muted),
            indicator: StyleRefinement::default().text_color(muted),
            star: StyleRefinement::default().text_color(theme.yellow),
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
    use super::{Density, RowOptions, RowStyle, Theme};
    use crate::message_list::options::RowElements;

    fn height(options: RowOptions) -> f32 {
        let style = RowStyle::from_theme(options.density, &Theme::default());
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
