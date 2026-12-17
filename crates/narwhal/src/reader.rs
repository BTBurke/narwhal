//! The reading pane: a fixed toolbar with the message's actions, over a
//! header (subject, sender, recipients, date) that scrolls with the body.
//! Markdown goes through `TextView`; plain text keeps its line breaks.
//!
//! The toolbar is the one place to act on a message with the pointer, the
//! same in the reading pane and a message window. It stays put while a long
//! message scrolls, and leaves the subject the whole column to wrap in.

use std::rc::Rc;

use fixtures::{BodyFormat, ContactId, MailStore, MailboxRole, MessageId};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, h_flex, text::TextView, tooltip::Tooltip, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::commands::{self, Cmd, Run, Step};
use crate::empty::empty_state;
use crate::keymap::Keymap;
use crate::message_list::data::{hue_from, initials};
use crate::shell::Shell;
use crate::spoken::{plain_paragraphs, with_paragraphs};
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

pub(crate) fn human_size(bytes: u64) -> String {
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
        window: &mut Window,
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

        // Shown for the first time since it was selected: mark it read. Once
        // only, so "Mark as unread" sticks while it stays open.
        if self.auto_read != Some(id) {
            self.auto_read = Some(id);
            // With the list focused, its row already said which message this
            // is; from the reader (`n`, `p`) nothing else would.
            if !self.list_focus.is_focused(window) {
                let m = self.store.message(id);
                let from = &self.store.contact(m.from).name;
                let subject = if m.subject.is_empty() {
                    "(no subject)"
                } else {
                    &m.subject
                };
                self.announcer.polite(format!("{subject}, from {from}"));
            }
            if !self.store.message(id).flags.seen {
                cx.defer_in(window, move |this, window, cx| {
                    if this.reading() == Some(id) {
                        // Quietly: opening it is what the user did.
                        this.quiet = true;
                        this.run_for(id, vec![Step::new(Cmd::MarkRead)], window, cx);
                        this.quiet = false;
                    }
                });
            }
        }
        let store = self.store.clone();
        let toolbar = ToolbarContext {
            focus: self.reader_focus.clone(),
            keymap: self.keymap.clone(),
        };
        let mut wanted = Vec::new();
        let element = render_message(
            &store,
            &mut self.reader,
            id,
            &toolbar,
            &mut |id| wanted.push(id),
            cx,
        );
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

/// What a message's toolbar needs from the view that shows it.
pub(crate) struct ToolbarContext {
    /// The view's focus. A button focuses it before running its command, so
    /// the command acts on this view's message exactly as its key would.
    pub(crate) focus: FocusHandle,
    /// For the shortcut each button's tooltip names.
    pub(crate) keymap: Rc<Keymap>,
}

/// One message for the reading pane or a message window: the fixed toolbar
/// over the header and body, which scroll. A comail message whose body
/// isn't downloaded yet calls `request_body`.
pub(crate) fn render_message(
    store: &MailStore,
    state: &mut ReaderState,
    id: MessageId,
    toolbar: &ToolbarContext,
    request_body: &mut dyn FnMut(MessageId),
    cx: &mut App,
) -> AnyElement {
    let content = render_content(store, state, id, request_body, cx);
    v_flex()
        .size_full()
        .child(render_toolbar(store, id, toolbar, cx))
        .child(div().flex_1().min_h_0().child(content))
        .into_any_element()
}

/// The toolbar: Archive, Move (a menu of folders) and Delete on the left,
/// the reply actions (not built yet) on the right. Its row lines up with the
/// reading column below it.
fn render_toolbar(store: &MailStore, id: MessageId, ctx: &ToolbarContext, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let here = store.message(id).mailbox;
    let role = store.mailbox(here).role;
    let command = |id: &'static str, icon: IconName, label: &'static str, pipeline: &str| {
        let tip = match ctx.keymap.shortcut(pipeline) {
            Some(keys) => format!("{label} ({keys})"),
            None => label.to_owned(),
        };
        let focus = ctx.focus.clone();
        let pipeline = pipeline.to_owned();
        Button::new(id)
            .ghost()
            .small()
            .icon(icon)
            .accessibility_label(label)
            .tooltip(tip)
            .on_click(move |_, window, cx| {
                focus.focus(window, cx);
                window.dispatch_action(Box::new(Run::new(pipeline.clone())), cx);
            })
    };

    // Every folder, as the sidebar shows them: icon and name, indented under
    // its parent. The message's own is there but disabled, so the tree reads
    // the same; a long name is cut short rather than widening the menu.
    struct Entry {
        name: SharedString,
        icon: IconName,
        depth: usize,
        pipeline: String,
        current: bool,
    }
    let entries: Rc<Vec<Entry>> = Rc::new(
        crate::shell::folder_choices(store)
            .into_iter()
            .map(|folder| Entry {
                icon: crate::sidebar::icon_for(store.mailbox(folder.id)),
                pipeline: commands::join(&[Step::with_arg(Cmd::MoveToFolder, folder.path)]),
                name: folder.name.into(),
                depth: folder.depth,
                current: folder.id == here,
            })
            .collect(),
    );
    let focus = ctx.focus.clone();
    let move_tip = match ctx.keymap.shortcut("move-to-folder") {
        Some(keys) => format!("Move to a folder ({keys})"),
        None => "Move to a folder".to_owned(),
    };
    let move_button = Button::new("move")
        .ghost()
        .small()
        .icon(IconName::FolderClosed)
        .accessibility_label("Move to a folder")
        .tooltip(move_tip)
        .disabled(entries.len() < 2)
        .dropdown_menu(move |menu, _, _| {
            entries.iter().fold(
                menu.scrollable(true)
                    .min_w(px(200.))
                    .max_w(px(320.))
                    .max_h(px(360.))
                    .action_context(focus.clone()),
                |menu, entry| {
                    let (name, icon, depth) = (entry.name.clone(), entry.icon, entry.depth);
                    menu.menu_element_with_disabled(
                        Box::new(Run::new(entry.pipeline.clone())),
                        entry.current,
                        move |_, _| {
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                .pl(px(depth as f32 * 14.))
                                .child(Icon::new(icon).size(px(14.)))
                                .child(div().min_w_0().truncate().child(name.clone()))
                        },
                    )
                },
            )
        });

    // Named briefly; the tooltip, which says they aren't built yet, is
    // the description.
    let placeholder = |id: &'static str, icon: IconName, label: &'static str| {
        Button::new(id)
            .ghost()
            .small()
            .icon(icon)
            .accessibility_label(label)
            .tooltip(format!("{label} (not built yet)"))
            .disabled(true)
    };

    // More: what doesn't earn a button of its own. Read state goes here, so
    // a message opened (and so marked read) can be marked unread again.
    let seen = store.message(id).flags.seen;
    let (read_label, read_pipeline) = if seen {
        ("Mark as unread", "mark-unread")
    } else {
        ("Mark as read", "mark-read")
    };
    let read_label = match ctx.keymap.shortcut(read_pipeline) {
        Some(keys) => format!("{read_label}  {keys}"),
        None => read_label.to_owned(),
    };
    let focus = ctx.focus.clone();
    let more_button = Button::new("more")
        .ghost()
        .small()
        .icon(IconName::Ellipsis)
        .accessibility_label("More")
        .tooltip("More")
        .dropdown_menu(move |menu, _, _| {
            menu.min_w(px(200.))
                .action_context(focus.clone())
                .menu(read_label.clone(), Box::new(Run::new(read_pipeline)))
        });
    let divider = || div().w(px(1.)).h(px(16.)).mx_1().bg(rd.rule);

    div()
        .flex_none()
        .w_full()
        .flex()
        .justify_center()
        .bg(rd.background)
        .border_b_1()
        .border_color(rd.rule)
        .child(
            // One group of icon buttons: filing, responding, more. Each
            // names itself (and its keys) on hover.
            h_flex()
                .w_full()
                .max_w(reader_measure(cx))
                // A ghost button's own padding brings its icon in line with
                // the column's text (px_8 below).
                .px_6()
                .py_1p5()
                .gap_1()
                .items_center()
                .child(
                    command("archive", IconName::Archive, "Archive", "move-to-archive")
                        .disabled(role == Some(MailboxRole::Archive)),
                )
                .child(move_button)
                .child(
                    command("delete", IconName::Trash, "Delete", "move-to-trash")
                        .disabled(role == Some(MailboxRole::Trash)),
                )
                .child(divider())
                .child(placeholder("reply", IconName::Reply, "Reply"))
                .child(placeholder("reply-all", IconName::ReplyAll, "Reply all"))
                .child(placeholder("forward", IconName::Forward, "Forward"))
                .child(divider())
                .child(more_button),
        )
        .into_any_element()
}

/// The header and body, in their scrolling column.
fn render_content(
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

    // `TextView` exposes its own text; plain text needs help (see `spoken`).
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
                .child(
                    with_paragraphs(div().id("body").role(Role::Group), plain_paragraphs(&own))
                        .child(own),
                )
                .when_some(quote, |col, (attribution, quoted)| {
                    col.child(
                        v_flex()
                            .id("quote")
                            .role(Role::Group)
                            .aria_label("Quoted text")
                            .gap_3()
                            .pt_4()
                            .border_t_1()
                            .border_color(rd.rule)
                            .child(
                                with_paragraphs(
                                    div().id("attribution").role(Role::Label),
                                    vec![attribution.clone().into()],
                                )
                                .text_role(&ty.meta)
                                .text_color(rd.meta)
                                .child(attribution),
                            )
                            .child(
                                with_paragraphs(
                                    div().id("quoted").role(Role::Group),
                                    plain_paragraphs(&quoted),
                                )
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

/// A small icon button (an attachment's Download, not built yet).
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
            // The subject has the whole column: the actions are in the
            // toolbar above, so it wraps at the column's edge.
            div()
                .id("subject")
                .role(Role::Heading)
                // AccessKit's level is zero-based: this is a level 1 heading.
                .aria_level(0)
                .aria_label(h.subject.clone())
                .pb_4()
                .border_b_1()
                .border_color(rd.rule)
                .text_role(&ty.subject)
                .text_color(rd.subject)
                .child(h.subject.clone()),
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
                                        .id("from")
                                        .role(Role::Label)
                                        .aria_value(format!(
                                            "From {}, {}",
                                            h.from_name, h.from_detail
                                        ))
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
                                        .id("date")
                                        .role(Role::Label)
                                        .aria_value(h.date.clone())
                                        .flex_none()
                                        .text_role(&ty.meta)
                                        .text_color(rd.meta)
                                        .child(h.date.clone()),
                                ),
                        )
                        // Unknown until the body is here, and a message sent
                        // only to Bcc names nobody.
                        .when(!h.to.is_empty(), |list| {
                            list.child(
                                h_flex()
                                    .id("to")
                                    .role(Role::Label)
                                    .aria_value(format!("To {}", h.to))
                                    .text_role(&ty.meta)
                                    .child(label("To"))
                                    .child(div().flex_1().min_w_0().truncate().child(h.to.clone())),
                            )
                        })
                        .when_some(h.cc.clone(), |list, cc| {
                            list.child(
                                h_flex()
                                    .id("cc")
                                    .role(Role::Label)
                                    .aria_value(format!("Cc {cc}"))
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
        .role(Role::Group)
        .aria_label(format!("{}, {}", a.name, human_size(a.size)))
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
        .child(
            action(
                "download",
                IconName::Download,
                "Download (not built yet)",
                cx,
            )
            .role(Role::Button)
            .aria_label(format!("Download {}", a.name))
            .aria_description("Not built yet"),
        )
        .into_any_element()
}
