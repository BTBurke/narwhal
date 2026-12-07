//! A plain virtual list of the folder's messages. Stand-in only: the row
//! design and the 50k-message stress work are their own subtask.

use fixtures::MailStore;
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::{Timestamp, tz::TimeZone};

use crate::empty::empty_state;
use crate::shell::Shell;

const ROW_HEIGHT: f32 = 78.;

/// "14:05" today, "3 Dec" this year, "2025-11-30" before that.
pub fn short_date(store: &MailStore, at: Timestamp) -> String {
    let tz = TimeZone::system();
    let now = store.now().to_zoned_datetime(tz.clone());
    let at = at.to_zoned_datetime(tz);
    if at.date() == now.date() {
        at.strftime("%H:%M").to_string()
    } else if at.year() == now.year() {
        at.strftime("%-d %b").to_string()
    } else {
        at.strftime("%Y-%m-%d").to_string()
    }
}

impl Shell {
    pub(crate) fn render_message_list(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(folder) = self.folder else {
            return empty_state(
                IconName::FolderClosed,
                "No folder selected",
                "Pick a folder on the left to see its mail.",
                cx,
            )
            .into_any_element();
        };
        let count = self.store.messages_in(folder).len();
        if count == 0 {
            return empty_state(
                IconName::Inbox,
                "Nothing here",
                format!("{} has no messages.", self.store.mailbox(folder).name),
                cx,
            )
            .into_any_element();
        }

        uniform_list(
            "messages",
            count,
            cx.processor(
                move |this: &mut Self, range: std::ops::Range<usize>, _, cx| {
                    let theme = cx.theme();
                    let store = this.store.clone();
                    let ids = &store.messages_in(folder)[range];
                    ids.iter()
                        .map(|&id| {
                            let m = store.message(id);
                            let from = store.contact(m.from);
                            let selected = this.message == Some(id);
                            let unread = !m.flags.seen;
                            v_flex()
                                .id(("message", id.0))
                                .w_full()
                                .h(px(ROW_HEIGHT))
                                .px_4()
                                .py_2()
                                .gap_0p5()
                                .justify_center()
                                .border_b_1()
                                .border_color(theme.border.opacity(0.5))
                                .cursor_pointer()
                                .map(|row| {
                                    if selected {
                                        row.bg(theme.list_active)
                                    } else {
                                        row.hover(|row| row.bg(theme.list_hover))
                                    }
                                })
                                .child(
                                    h_flex()
                                        .flex_none()
                                        .gap_2()
                                        .text_sm()
                                        .line_height(px(20.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .when(unread, |d| {
                                                    d.font_weight(FontWeight::SEMIBOLD)
                                                })
                                                .child(from.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(short_date(&store, m.received_at)),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_sm()
                                        .line_height(px(20.))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .when(unread, |d| d.font_weight(FontWeight::MEDIUM))
                                        .child(m.subject.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .line_height(px(16.))
                                        .text_color(theme.muted_foreground)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(m.snippet.clone()),
                                )
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.select_message(id, cx)),
                                )
                        })
                        .collect::<Vec<_>>()
                },
            ),
        )
        .track_scroll(&self.list_scroll)
        .size_full()
        .into_any_element()
    }
}
