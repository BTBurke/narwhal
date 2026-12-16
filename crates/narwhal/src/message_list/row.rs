//! Where the parts of a row go, for each density. Which parts exist and
//! what they look like is decided elsewhere (`options.rs`, `style.rs`,
//! `parts.rs`); a part that returns `None` simply leaves its slot empty.

use std::rc::Rc;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::data::RowData;
use super::options::{Density, RowOptions};
use super::parts::{self, RowCx};
use super::style::RowStyle;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct MessageRow {
    data: RowData,
    style: Rc<RowStyle>,
    options: RowOptions,
    height: Pixels,
    selected: bool,
    cursor: bool,
    place: Option<super::EntryIndex>,
    on_click: Option<ClickHandler>,
    drag: Option<crate::drag::DraggedMessages>,
}

impl MessageRow {
    pub fn new(data: RowData, style: Rc<RowStyle>, options: RowOptions, height: Pixels) -> Self {
        Self {
            data,
            style,
            options,
            height,
            selected: false,
            cursor: false,
            place: None,
            on_click: None,
            drag: None,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// The keyboard's row: assistive technology reports it as focused
    /// while the list holds focus.
    pub fn cursor(mut self, cursor: bool) -> Self {
        self.cursor = cursor;
        self
    }

    /// Its place in the list, for assistive technology.
    pub fn place(mut self, place: super::EntryIndex) -> Self {
        self.place = Some(place);
        self
    }

    /// What dragging the row carries (onto a folder, to move it).
    pub fn drag(mut self, drag: crate::drag::DraggedMessages) -> Self {
        self.drag = Some(drag);
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }
}

impl RenderOnce for MessageRow {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let cx = RowCx {
            data: &self.data,
            style: &self.style,
            options: &self.options,
        };
        let m = self.style.metrics;
        let hover = self.style.row_hover.clone();

        // Labels are built here, so only for the rows on screen.
        let shown = &self.options.elements;
        let day = self.place.as_ref().and_then(|p| p.day.as_deref());
        let label = self.data.label(shown, day);
        let snippet =
            (shown.snippet && !self.data.snippet.is_empty()).then(|| self.data.snippet.clone());

        let row = h_flex()
            .id(("message", self.data.id.0))
            .role(Role::ListBoxOption)
            .aria_label(label)
            .when_some(snippet, |row, s| row.aria_description(s))
            .when_some(self.place.as_ref(), |row, p| {
                row.aria_position_in_set(p.position)
            })
            .aria_selected(self.selected)
            .when(self.cursor, |row| row.aria_active_descendant())
            .w_full()
            .h(self.height)
            .px(m.padding_x)
            .py(m.padding_y)
            .cursor_pointer()
            .refine_style(&self.style.row)
            .map(|row| {
                if self.selected {
                    row.refine_style(&self.style.row_selected)
                } else {
                    row.hover(move |s| {
                        let mut s = s;
                        s.refine(&hover);
                        s
                    })
                }
            })
            .when_some(self.on_click, |row, f| row.on_click(f))
            .when_some(self.drag, |row, drag| {
                row.on_drag(drag, |drag, _, _, cx| drag.preview(cx))
            });

        match self.options.density {
            Density::Comfortable => comfortable(row, &cx),
            Density::Compact => compact(row, &cx),
        }
    }
}

/// The leading column for the unread dot, kept even on read rows so every
/// row's text starts at the same x.
fn gutter(cx: &RowCx, height: Pixels) -> Option<Div> {
    cx.options.elements.unread_dot.then(|| {
        div()
            .flex_none()
            .w(cx.style.metrics.gutter)
            .h(height)
            .flex()
            .items_center()
            .justify_center()
            .children(parts::unread_dot(cx))
    })
}

/// Avatar beside a column of lines:
///
/// ```text
/// • (AV)  Sender @ 3            ↩ 📎 ★  10:42
///         Subject
///         Snippet…
/// ```
fn comfortable(row: Stateful<Div>, cx: &RowCx) -> Stateful<Div> {
    let m = cx.style.metrics;
    let lines = gpui_kit::component::v_flex()
        .flex_1()
        .min_w_0()
        .gap(m.line_gap)
        .child(first_line(cx))
        .children(parts::subject(cx))
        .children(parts::snippet(cx));

    row.items_start()
        .children(gutter(cx, m.primary_line))
        .children(parts::avatar(cx).map(|a| div().flex_none().mr(m.avatar_gap).child(a)))
        .child(lines)
}

/// Sender, its badges, then the indicators and date pushed to the end.
fn first_line(cx: &RowCx) -> Div {
    h_flex()
        .h(cx.style.metrics.primary_line)
        .gap_1p5()
        .child(parts::sender(cx))
        .children(parts::atproto_badge(cx))
        .children(parts::thread_count(cx))
        .children(parts::folder(cx))
        .child(div().flex_1())
        .child(indicators(cx))
        .children(parts::date(cx))
}

fn indicators(cx: &RowCx) -> Div {
    h_flex()
        .flex_none()
        .gap_1()
        .children(parts::answered(cx))
        .children(parts::attachment(cx))
        .children(parts::star(cx))
}

/// Everything on one line:
///
/// ```text
/// • (A) Sender @ 3    Subject — snippet…        ↩ 📎 ★  10:42
/// ```
fn compact(row: Stateful<Div>, cx: &RowCx) -> Stateful<Div> {
    let m = cx.style.metrics;
    // A third of the row, up to the column width, so a narrow list still
    // leaves room for the subject.
    let sender = h_flex()
        .flex_none()
        .w(relative(0.34))
        .max_w(m.sender_column)
        .gap_1()
        .child(parts::sender(cx))
        .children(parts::atproto_badge(cx))
        .children(parts::thread_count(cx))
        .children(parts::folder(cx));
    let text = h_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        // The subject takes what it needs (up to all of it); the snippet
        // gets whatever is left.
        .children(parts::subject(cx).map(|s| div().flex_shrink_0().max_w_full().flex().child(s)))
        .children(parts::inline_snippet(cx).map(|s| div().flex_1().min_w_0().flex().child(s)));

    row.items_center()
        .gap(m.avatar_gap)
        .children(gutter(cx, m.primary_line).map(|g| g.mr(-m.avatar_gap * 0.5)))
        .children(parts::avatar(cx))
        .child(sender)
        .child(text)
        .child(indicators(cx))
        .children(parts::date(cx))
}
