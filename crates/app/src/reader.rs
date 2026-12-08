//! The reading pane: a header (subject, sender, recipients, date) over the
//! body. Markdown goes through `TextView`; plain text keeps its line breaks.

use fixtures::{BodyFormat, ContactId, MailStore};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, text::TextView, tooltip::Tooltip, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;

use crate::empty::empty_state;
use crate::message_list::data::{hue_from, initials};
use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, TextRole as _};

/// Comfortable line length for prose, in ems of the reading size
/// (about 65-70 characters).
const MEASURE_EM: f32 = 38.;

/// A plain-text body split at the first "On … wrote:" line: what the
/// sender wrote, the attribution, and the quoted message without its `>`
/// markers.
fn split_quote(body: &str) -> (String, Option<(String, String)>) {
    let lines: Vec<&str> = body.lines().collect();
    let Some(at) = lines
        .iter()
        .position(|l| l.starts_with("On ") && l.trim_end().ends_with("wrote:"))
    else {
        return (body.to_owned(), None);
    };
    let quoted = lines[at + 1..]
        .iter()
        .map(|l| {
            l.strip_prefix("> ")
                .or_else(|| l.strip_prefix('>'))
                .unwrap_or(l)
        })
        .collect::<Vec<_>>()
        .join("\n");
    (
        lines[..at].join("\n").trim_end().to_owned(),
        Some((lines[at].to_owned(), quoted.trim().to_owned())),
    )
}

fn human_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / f64::from(1 << 20)),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} B"),
    }
}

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
        crate::reader_timing::start();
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
        // Real messages are parsed by `render_mail_body` instead.
        let body: SharedString = if self.store.message(id).format == BodyFormat::Rfc822 {
            SharedString::default()
        } else {
            if self.body.as_ref().is_none_or(|(cached, _)| *cached != id) {
                self.body = Some((id, self.store.body(id).into()));
            }
            self.body.as_ref().expect("just filled").1.clone()
        };
        let mail_body = (self.store.message(id).format == BodyFormat::Rfc822)
            .then(|| self.render_mail_body(id, _window, cx));

        let store = &self.store;
        let m = store.message(id);
        let from = store.contact(m.from);
        let t = cx.tokens();
        let rd = t.components.reader.clone();
        let ty = t.typography.reader.clone();
        let tone = t.avatar;
        let hover = t.colors.state.hover;
        let radius = t.shape.radius_md;
        let date = m
            .received_at
            .to_zoned_datetime(TimeZone::system())
            .strftime("%a %-d %b %Y, %H:%M")
            .to_string();
        let hue = match &from.atproto {
            Some(at) => f32::from(at.avatar_hue) / 360.,
            None => hue_from(&from.email),
        };

        let label =
            |text: &'static str| div().w(px(28.)).flex_none().text_color(rd.meta).child(text);
        // Reply and the rest aren't built yet; the buttons hold their place.
        let action = |id: &'static str, icon: IconName, tip: &'static str| {
            div()
                .id(id)
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius)
                .text_color(rd.sender)
                .hover(move |s| s.bg(hover))
                .child(Icon::new(icon))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        };
        let header = v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .pb_4()
                    .border_b_1()
                    .border_color(rd.rule)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_role(&ty.subject)
                            .text_color(rd.subject)
                            .child(m.subject.clone()),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .child(action("reply", IconName::Reply, "Reply (not built yet)"))
                            .child(action(
                                "reply-all",
                                IconName::ReplyAll,
                                "Reply all (not built yet)",
                            ))
                            .child(action(
                                "forward",
                                IconName::Forward,
                                "Forward (not built yet)",
                            ))
                            .child(action("more", IconName::Ellipsis, "More (not built yet)")),
                    ),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(
                        div()
                            .flex_none()
                            .size(px(48.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(hsla(
                                hue,
                                f32::from(tone.saturation) / 100.,
                                f32::from(tone.lightness) / 100.,
                                1.,
                            ))
                            .text_color(tone.text)
                            .text_size(ty.sender.size)
                            .font_weight(ty.sender.weight)
                            .child(initials(&from.name)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                // Name, handle and date share a line; the
                                // date never wraps and the handle gives way
                                // first.
                                h_flex()
                                    .gap_2()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_role(&ty.sender)
                                            .text_color(rd.sender)
                                            .child(from.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_role(&ty.meta)
                                            .map(|d| match from.atproto.as_ref() {
                                                Some(at) => d
                                                    .text_color(rd.identity)
                                                    .child(format!("@{}", at.handle)),
                                                None => {
                                                    d.text_color(rd.meta).child(from.email.clone())
                                                }
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_role(&ty.meta)
                                            .text_color(rd.meta)
                                            .child(date),
                                    ),
                            )
                            .child(
                                h_flex().text_role(&ty.meta).child(label("To")).child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(people(store, &m.to)),
                                ),
                            )
                            .when(!m.cc.is_empty(), |list| {
                                list.child(
                                    h_flex().text_role(&ty.meta).child(label("Cc")).child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(people(store, &m.cc)),
                                    ),
                                )
                            }),
                    ),
            );

        let body = match m.format {
            BodyFormat::Rfc822 => mail_body.expect("rendered above"),
            BodyFormat::Markdown => div()
                .text_role(&ty.body)
                .text_color(rd.body)
                .child(TextView::markdown(("body", id.0), body).selectable(true))
                .into_any_element(),
            BodyFormat::Plain => {
                let (own, quote) = split_quote(&body);
                v_flex()
                    .gap_5()
                    .text_role(&ty.body)
                    .text_color(rd.body)
                    .child(div().child(own))
                    .when_some(quote, |col, (attribution, quoted)| {
                        col.child(
                            v_flex()
                                .gap_3()
                                .pt_4()
                                .border_t_1()
                                .border_color(rd.rule)
                                .child(
                                    div()
                                        .text_role(&ty.meta)
                                        .text_color(rd.meta)
                                        .child(attribution),
                                )
                                .child(
                                    div()
                                        .pl_4()
                                        .border_l_2()
                                        .border_color(rd.quote_rule)
                                        .text_color(rd.quote_text)
                                        .child(quoted),
                                ),
                        )
                    })
                    .into_any_element()
            }
        };
        let attachments = m.attachments.iter().enumerate().map(|(ix, a)| {
            h_flex()
                .id(("attachment", ix))
                .gap_3()
                .px_4()
                .py_3()
                .rounded(radius)
                .border_1()
                .border_color(rd.attachment_border)
                .child(
                    Icon::new(IconName::FileText)
                        .size(px(22.))
                        .text_color(rd.meta),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_role(&ty.sender)
                                .font_weight(ty.body.weight)
                                .text_color(rd.body)
                                .child(a.name.clone()),
                        )
                        .child(
                            div()
                                .text_role(&ty.meta)
                                .text_color(rd.meta)
                                .child(human_size(a.size)),
                        ),
                )
                .child(action(
                    "download",
                    IconName::Download,
                    "Download (not built yet)",
                ))
        });
        let fill = m.format == BodyFormat::Rfc822 && self.virtual_body();
        let body = v_flex()
            .gap_6()
            .when(fill, |col| col.size_full())
            .child(body)
            .children(attachments)
            .into_any_element();
        let measure = ty.body.size * MEASURE_EM + px(64.);

        if m.format == BodyFormat::Rfc822 && self.virtual_body() {
            // The body scrolls itself; the header stays above it.
            return v_flex()
                .id("reader")
                .size_full()
                .bg(cx.tokens().components.reader.background)
                .font_family(crate::theme::font(
                    &cx.tokens().typography.fonts.reading,
                    cx,
                ))
                .child(
                    div()
                        .w_full()
                        .max_w(measure)
                        .px_8()
                        .pt_6()
                        .pb_4()
                        .child(header),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .max_w(measure)
                        .px_8()
                        .child(body),
                )
                .children(crate::reader_timing::marker())
                .into_any_element();
        }

        div()
            .id("reader")
            .size_full()
            .bg(cx.tokens().components.reader.background)
            .overflow_y_scroll()
            .track_scroll(&self.reader_scroll)
            .child(
                v_flex()
                    .w_full()
                    .font_family(crate::theme::font(
                        &cx.tokens().typography.fonts.reading,
                        cx,
                    ))
                    .max_w(measure)
                    .px_8()
                    .py_6()
                    .gap_6()
                    .child(header)
                    .child(body),
            )
            .children(crate::reader_timing::marker())
            .into_any_element()
    }
}
