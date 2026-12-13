//! The reading pane: a header (subject, sender, recipients, date) over the
//! body. Markdown goes through `TextView`; plain text keeps its line breaks.

use std::rc::Rc;

use fixtures::{BodyFormat, ContactId, MailStore, MessageId};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, text::TextView, tooltip::Tooltip, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::empty::empty_state;
use crate::message_list::data::{hue_from, initials};
use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, TextRole as _};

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

        let store = self.store.clone();
        let mut wanted = Vec::new();
        let element = render_message(&store, &mut self.reader, id, &mut |id| wanted.push(id), cx);
        for id in wanted {
            self.request_body(id);
        }
        element
    }
}

/// What one view of a message keeps between frames: its scroll position and
/// the open body, parsed once. The reading pane has one, and so does each
/// message window.
#[derive(Default)]
pub(crate) struct ReaderState {
    pub(crate) scroll: ScrollHandle,
    pub(crate) body: Option<(MessageId, SharedString)>,
    /// The open real message, parsed (see [`crate::mail_body`]).
    pub(crate) mail: Option<(MessageId, Rc<crate::mail_body::OpenMail>)>,
    /// The view's width at the last paint, to centre a real message's
    /// column (its list scrolls the whole view, so it pads instead).
    pub(crate) width: Rc<std::cell::Cell<f32>>,
}

impl ReaderState {
    /// Back to the top, for a newly opened message.
    pub(crate) fn scroll_to_top(&self) {
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Scroll by `by(page)` pixels, clamped to the content.
    pub(crate) fn scroll_by(&self, by: impl Fn(f32) -> f32) {
        let handle = &self.scroll;
        let page = f32::from(handle.bounds().size.height) * 0.85;
        let max = f32::from(handle.max_offset().y);
        let y = (-f32::from(handle.offset().y) + by(page)).clamp(0., max);
        handle.set_offset(point(px(0.), px(-y)));
    }
}

/// One message, header and body, for the reading pane or a message window.
/// A comail message whose body isn't downloaded yet calls `request_body`.
pub(crate) fn render_message(
    store: &MailStore,
    state: &mut ReaderState,
    id: MessageId,
    request_body: &mut dyn FnMut(MessageId),
    cx: &mut App,
) -> AnyElement {
    if store.message(id).format == BodyFormat::Rfc822 {
        return crate::mail_body::render_mail(store, state, id, request_body, cx);
    }

    // Bodies are generated on demand; keep the open one between frames.
    if state.body.as_ref().is_none_or(|(cached, _)| *cached != id) {
        state.body = Some((id, store.body(id).into()));
    }
    let body = state.body.as_ref().expect("just filled").1.clone();

    let m = store.message(id);
    let header = render_header(&HeaderData::new(store, id), cx);
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();

    let body = match m.format {
        BodyFormat::Rfc822 => unreachable!("handled above"),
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
    let attachments = m
        .attachments
        .iter()
        .map(AttachmentData::from)
        .enumerate()
        .map(|(ix, a)| attachment_card(ix, &a, cx));
    let body = v_flex()
        .gap_6()
        .child(body)
        .children(attachments)
        .into_any_element();
    let measure = reader_measure(cx);

    div()
        .id("reader")
        .size_full()
        .bg(cx.tokens().components.reader.background)
        .overflow_y_scroll()
        .track_scroll(&state.scroll)
        // The column sits in the middle of a wider view.
        .flex()
        .flex_col()
        .items_center()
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

/// The reading column: as wide as the reader pane, which stops growing at
/// `READER_MAX` (a wider window widens the message list instead).
pub(crate) fn reader_measure(_: &App) -> Pixels {
    px(crate::layout_state::READER_MAX)
}

/// What the message header shows, as plain data, so a real message can
/// carry it into its `TextView` and scroll it away with the body.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct HeaderData {
    subject: String,
    from_name: String,
    /// The sender's ATproto handle, or their address.
    from_detail: String,
    identity: bool,
    date: String,
    to: String,
    cc: Option<String>,
    hue: f32,
    initials: String,
}

impl HeaderData {
    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn new(store: &MailStore, id: MessageId) -> Self {
        let m = store.message(id);
        let from = store.contact(m.from);
        Self {
            subject: m.subject.clone(),
            from_name: from.name.clone(),
            from_detail: match &from.atproto {
                Some(at) => format!("@{}", at.handle),
                None => from.email.clone(),
            },
            identity: from.atproto.is_some(),
            date: m
                .received_at
                .to_zoned_datetime(TimeZone::system())
                .strftime("%a %-d %b %Y, %H:%M")
                .to_string(),
            to: people(store, &m.to),
            cc: (!m.cc.is_empty()).then(|| people(store, &m.cc)),
            hue: match &from.atproto {
                Some(at) => f32::from(at.avatar_hue) / 360.,
                None => hue_from(&from.email),
            },
            initials: initials(&from.name),
        }
    }
}

/// A header button. Reply and the rest aren't built yet; they hold their
/// place.
fn action(id: &'static str, icon: IconName, tip: &'static str, cx: &App) -> Stateful<Div> {
    let t = cx.tokens();
    let hover = t.colors.state.hover;
    div()
        .id(id)
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(t.shape.radius_md)
        .text_color(t.components.reader.sender)
        .hover(move |s| s.bg(hover))
        .child(Icon::new(icon))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
}

pub(crate) fn render_header(h: &HeaderData, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let tone = t.avatar;
    let label = |text: &'static str| div().w(px(28.)).flex_none().text_color(rd.meta).child(text);
    v_flex()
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
                        .child(h.subject.clone()),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .child(action(
                            "reply",
                            IconName::Reply,
                            "Reply (not built yet)",
                            cx,
                        ))
                        .child(action(
                            "reply-all",
                            IconName::ReplyAll,
                            "Reply all (not built yet)",
                            cx,
                        ))
                        .child(action(
                            "forward",
                            IconName::Forward,
                            "Forward (not built yet)",
                            cx,
                        ))
                        .child(action(
                            "more",
                            IconName::Ellipsis,
                            "More (not built yet)",
                            cx,
                        )),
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
                            h.hue,
                            f32::from(tone.saturation) / 100.,
                            f32::from(tone.lightness) / 100.,
                            1.,
                        ))
                        .text_color(tone.text)
                        .text_size(ty.sender.size)
                        .font_weight(ty.sender.weight)
                        .child(h.initials.clone()),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            // Name, handle and date share a line; the date
                            // never wraps and the handle gives way first.
                            h_flex()
                                .gap_2()
                                .items_baseline()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_role(&ty.sender)
                                        .text_color(rd.sender)
                                        .child(h.from_name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_role(&ty.meta)
                                        .text_color(if h.identity { rd.identity } else { rd.meta })
                                        .child(h.from_detail.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_role(&ty.meta)
                                        .text_color(rd.meta)
                                        .child(h.date.clone()),
                                ),
                        )
                        .child(
                            h_flex()
                                .text_role(&ty.meta)
                                .child(label("To"))
                                .child(div().flex_1().min_w_0().truncate().child(h.to.clone())),
                        )
                        .when_some(h.cc.clone(), |list, cc| {
                            list.child(
                                h_flex()
                                    .text_role(&ty.meta)
                                    .child(label("Cc"))
                                    .child(div().flex_1().min_w_0().truncate().child(cc)),
                            )
                        }),
                ),
        )
        .into_any_element()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct AttachmentData {
    name: String,
    size: u64,
}

impl From<&fixtures::Attachment> for AttachmentData {
    fn from(a: &fixtures::Attachment) -> Self {
        Self {
            name: a.name.clone(),
            size: a.size,
        }
    }
}

pub(crate) fn attachment_card(ix: usize, a: &AttachmentData, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    h_flex()
        .id(("attachment", ix))
        .gap_3()
        .px_4()
        .py_3()
        .rounded(t.shape.radius_md)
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
            cx,
        ))
        .into_any_element()
}
