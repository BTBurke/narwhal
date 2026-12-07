//! The reading pane: a header (subject, sender, recipients, date) over the
//! body. Markdown goes through `TextView`; plain text keeps its line breaks.

use fixtures::{BodyFormat, ContactId, MailStore};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, h_flex, text::TextView, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;

use crate::empty::empty_state;
use crate::shell::Shell;

/// Comfortable line length for prose.
const MEASURE: f32 = 720.;

fn people(store: &MailStore, ids: &[ContactId]) -> String {
    ids.iter()
        .map(|id| {
            let c = store.contact(*id);
            if c.id == store.me().id {
                "me".to_owned()
            } else {
                c.name.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl Shell {
    pub(crate) fn render_reader(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selection.len();
        if selected > 1 {
            return empty_state(
                IconName::Mails,
                format!("{selected} messages selected"),
                "Shift-click to select a range, Ctrl-click to add or remove one.",
                cx,
            )
            .into_any_element();
        }
        let Some(id) = self.reading() else {
            let hint = match self.folder {
                Some(f) if self.store.messages_in(f).is_empty() => "",
                Some(_) => "Choose a message from the list to read it here.",
                None => "Pick a folder, then a message.",
            };
            return empty_state(IconName::MailOpen, "No message selected", hint, cx)
                .into_any_element();
        };

        // Bodies are generated on demand; keep the open one between frames.
        if self.body.as_ref().is_none_or(|(cached, _)| *cached != id) {
            self.body = Some((id, self.store.body(id).into()));
        }
        let body = self.body.as_ref().expect("just filled").1.clone();

        let store = &self.store;
        let m = store.message(id);
        let from = store.contact(m.from);
        let theme = cx.theme();
        let date = m
            .received_at
            .to_zoned_datetime(TimeZone::system())
            .strftime("%a %-d %b %Y, %H:%M")
            .to_string();

        let label = |text: &'static str| {
            div()
                .w(px(36.))
                .flex_none()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let header = v_flex()
            .gap_3()
            .pb_4()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(rems(1.4))
                    .child(m.subject.clone()),
            )
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        // Name and date share a line; the date never wraps
                        // and the name gives way first.
                        h_flex()
                            .gap_3()
                            .items_baseline()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(from.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(date),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_color(theme.muted_foreground)
                                    .child(from.email.clone()),
                            )
                            .when_some(from.atproto.as_ref(), |row, at| {
                                row.child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_color(theme.link)
                                        .child(format!("@{}", at.handle)),
                                )
                            }),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .text_xs()
                    .child(
                        h_flex()
                            .child(label("To"))
                            .child(div().flex_1().child(people(store, &m.to))),
                    )
                    .when(!m.cc.is_empty(), |list| {
                        list.child(
                            h_flex()
                                .child(label("Cc"))
                                .child(div().flex_1().child(people(store, &m.cc))),
                        )
                    }),
            );

        let body = match m.format {
            BodyFormat::Markdown => TextView::markdown(("body", id.0), body)
                .selectable(true)
                .into_any_element(),
            BodyFormat::Plain => div()
                .text_sm()
                .line_height(rems(1.5))
                .child(body)
                .into_any_element(),
        };

        div()
            .id("reader")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.reader_scroll)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(MEASURE))
                    .mx_auto()
                    .px_8()
                    .py_6()
                    .gap_5()
                    .child(header)
                    .child(body),
            )
            .into_any_element()
    }
}
