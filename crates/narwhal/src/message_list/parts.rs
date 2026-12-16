//! One function per part of a row. Each returns `None` when the part is
//! switched off or has nothing to say (no attachment, a single-message
//! thread), so the layout in `row.rs` only decides where parts go.
//!
//! A part styles itself from its own refinement in [`RowStyle`] and never
//! from another part's, which is what lets a theme restyle them separately.

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{Icon, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::data::{AvatarShape, RowData};
use super::options::RowOptions;
use super::style::RowStyle;

/// Everything a part may look at.
pub struct RowCx<'a> {
    pub data: &'a RowData,
    pub style: &'a RowStyle,
    pub options: &'a RowOptions,
}

/// A single line of text that ends in an ellipsis when it doesn't fit.
fn one_line(style: &StyleRefinement, text: SharedString) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .refine_style(style)
        .child(text)
}

/// Unread mark; read rows get a quiet one so the column keeps its rhythm.
pub fn unread_dot(cx: &RowCx) -> Option<AnyElement> {
    if !cx.options.elements.unread_dot {
        return None;
    }
    let (size, style) = if cx.data.unread {
        (cx.style.metrics.dot, &cx.style.unread_dot)
    } else {
        (cx.style.metrics.dot * 0.5, &cx.style.read_dot)
    };
    Some(
        div()
            .flex_none()
            .size(size)
            .rounded_full()
            .refine_style(style)
            .into_any_element(),
    )
}

pub fn avatar(cx: &RowCx) -> Option<AnyElement> {
    let size = cx.style.metrics.avatar;
    if !cx.options.elements.avatar || size <= px(0.) {
        return None;
    }
    let tone = cx.style.avatar_tone;
    Some(
        div()
            .flex_none()
            .size(size)
            .flex()
            .items_center()
            .justify_center()
            .map(|a| match cx.data.avatar_shape {
                AvatarShape::Person => a.rounded_full(),
                AvatarShape::Organization => a.rounded(size * 0.28),
            })
            .bg(hsla(
                cx.data.avatar_hue,
                f32::from(tone.saturation) / 100.,
                f32::from(tone.lightness) / 100.,
                1.,
            ))
            .text_color(tone.text)
            .refine_style(&cx.style.avatar)
            .child(cx.data.initials.clone())
            .into_any_element(),
    )
}

/// Always shown.
pub fn sender(cx: &RowCx) -> AnyElement {
    let mut style = cx.style.sender.clone();
    if cx.data.unread {
        style.refine(&cx.style.sender_unread);
    }
    one_line(&style, cx.data.sender.clone()).into_any_element()
}

pub fn atproto_badge(cx: &RowCx) -> Option<AnyElement> {
    if !cx.options.elements.atproto_badge {
        return None;
    }
    let handle = cx.data.handle.clone()?;
    Some(
        div()
            .id("atproto")
            .flex_none()
            .refine_style(&cx.style.badge)
            .child(Icon::new(IconName::AtSign).size(cx.style.metrics.icon))
            .tooltip(move |window, cx| Tooltip::new(format!("@{handle}")).build(window, cx))
            .into_any_element(),
    )
}

pub fn thread_count(cx: &RowCx) -> Option<AnyElement> {
    if !cx.options.elements.thread_count || cx.data.thread_len < 2 {
        return None;
    }
    Some(
        div()
            .flex_none()
            .refine_style(&cx.style.thread_count)
            .child(cx.data.thread_len.to_string())
            .into_any_element(),
    )
}

/// In search results: the folder the message is in.
pub fn folder(cx: &RowCx) -> Option<AnyElement> {
    let folder = cx.data.folder.clone()?;
    Some(
        div()
            .flex_none()
            .max_w(px(160.))
            .px_1p5()
            .rounded(px(4.))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .refine_style(&cx.style.thread_count)
            .child(folder)
            .into_any_element(),
    )
}

/// The snippet's text, its matched words (search results) in bold.
fn snippet_text(cx: &RowCx, prefix: &str) -> AnyElement {
    if cx.data.snippet_marks.is_empty() {
        return SharedString::from(format!("{prefix}{}", cx.data.snippet)).into_any_element();
    }
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    let shift = prefix.len();
    StyledText::new(format!("{prefix}{}", cx.data.snippet))
        .with_highlights(
            cx.data
                .snippet_marks
                .iter()
                .map(|r| (r.start + shift..r.end + shift, bold)),
        )
        .into_any_element()
}

pub fn subject(cx: &RowCx) -> Option<AnyElement> {
    if !cx.options.elements.subject {
        return None;
    }
    let mut style = cx.style.subject.clone();
    if cx.data.unread {
        style.refine(&cx.style.subject_unread);
    }
    Some(one_line(&style, cx.data.subject.clone()).into_any_element())
}

/// The snippet on its own lines (comfortable rows).
pub fn snippet(cx: &RowCx) -> Option<AnyElement> {
    if !cx.options.elements.snippet || cx.data.snippet.is_empty() {
        return None;
    }
    let lines = cx.options.snippet_lines();
    let line = cx.style.metrics.snippet_line;
    Some(
        div()
            .min_w_0()
            .overflow_hidden()
            .h(line * lines as f32)
            .refine_style(&cx.style.snippet)
            .map(|d| {
                if lines == 1 {
                    d.whitespace_nowrap().text_ellipsis()
                } else {
                    d.line_clamp(lines)
                }
            })
            .child(snippet_text(cx, ""))
            .into_any_element(),
    )
}

/// The snippet trailing the subject on one line (compact rows).
pub fn inline_snippet(cx: &RowCx) -> Option<AnyElement> {
    if !cx.options.elements.snippet || cx.data.snippet.is_empty() {
        return None;
    }
    let prefix = if cx.options.elements.subject {
        "— "
    } else {
        ""
    };
    Some(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .refine_style(&cx.style.snippet)
            .child(snippet_text(cx, prefix))
            .into_any_element(),
    )
}

pub fn date(cx: &RowCx) -> Option<AnyElement> {
    if !cx.options.elements.date {
        return None;
    }
    let mut style = cx.style.date.clone();
    if cx.data.unread {
        style.refine(&cx.style.date_unread);
    }
    Some(
        div()
            .flex_none()
            .whitespace_nowrap()
            .refine_style(&style)
            .child(cx.data.date.clone())
            .into_any_element(),
    )
}

fn icon(cx: &RowCx, name: IconName, style: &StyleRefinement) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .refine_style(style)
        .child(Icon::new(name).size(cx.style.metrics.icon))
        .into_any_element()
}

pub fn attachment(cx: &RowCx) -> Option<AnyElement> {
    (cx.options.elements.attachment && cx.data.attachments > 0)
        .then(|| icon(cx, IconName::Paperclip, &cx.style.indicator))
}

pub fn answered(cx: &RowCx) -> Option<AnyElement> {
    (cx.options.elements.answered && cx.data.answered)
        .then(|| icon(cx, IconName::Reply, &cx.style.indicator))
}

pub fn star(cx: &RowCx) -> Option<AnyElement> {
    (cx.options.elements.star && cx.data.starred).then(|| icon(cx, IconName::Star, &cx.style.star))
}
