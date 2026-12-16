//! The reader body of a real message: HTML converted to Markdown by
//! `mailbody`, shown in one `TextView` so selection runs across the whole
//! message and links open in the system browser.
//!
//! Remote images arrive as fenced blocks (`mailbody::IMAGE_FENCE`) and
//! render as quiet placeholders with their alt text until the reader
//! presses "Load images"; then [`crate::remote_images`] fetches them and the
//! same blocks show the pictures. A banner above the body offers the
//! sender's hosted copy.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use fixtures::{MailStore, MessageId};
use gpui_kit::assets::IconName;
use gpui_kit::base::markdown_ast::Node;
use gpui_kit::component::{Icon, h_flex, text::TextView, tooltip::Tooltip, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;

use mailbody::{IMAGE_FENCE, ImageBlock, ReaderBody, TABLE_FENCE, TableCell};
use serde::{Deserialize, Serialize};

use crate::reader::{
    AttachmentData, HeaderData, ReaderState, attachment_card, reader_measure, render_header,
};
use crate::remote_images::{self, ImageState};

use crate::theme::{ActiveTokens as _, TextRole as _};

/// Info strings of the blocks the app adds around the message's own
/// Markdown: the header (with the view-online banner) and attachments.
const HEADER_FENCE: &str = "mail-header";
const ATTACHMENTS_FENCE: &str = "mail-attachments";
/// Room below the last line, inside the scrolling list.
const END_FENCE: &str = "mail-end";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BannerData {
    view_online: Option<String>,
    /// Remote images, once each: what "Load images" fetches.
    images: Vec<String>,
    mostly_images: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HeaderBlock {
    header: HeaderData,
    banner: BannerData,
}

/// A parsed message, kept while it is open: the Markdown the reader shows,
/// header and attachments included so they scroll with the body.
pub(crate) struct OpenMail {
    /// Held here rather than by the element, so the layout can be measured
    /// again when images arrive.
    state: Entity<gpui_kit::base::TextViewState>,
    /// [`remote_images::generation`] the layout was last measured at.
    images_seen: std::cell::Cell<u64>,
}

fn fence(info: &str, data: &impl Serialize) -> String {
    let json = serde_json::to_string(data).expect("plain data serializes");
    format!("```{info}\n{json}\n```")
}

impl OpenMail {
    fn markdown(raw: &[u8], header: HeaderData, attachments: Vec<AttachmentData>) -> String {
        let (_, reader) = mailbody::reader_from_raw(raw);
        let banner = BannerData {
            view_online: reader.view_online.clone(),
            images: reader.remote_urls.clone(),
            mostly_images: reader.stats.mostly_images(),
        };
        let body = match &reader.body {
            ReaderBody::Markdown(md) => md.clone(),
            ReaderBody::Plain(text) => mailbody::markdown::plain_to_markdown(text),
            ReaderBody::Empty => "*This message has no text.*".to_owned(),
        };
        let mut parts = vec![fence(HEADER_FENCE, &HeaderBlock { header, banner }), body];
        if !attachments.is_empty() {
            parts.push(fence(ATTACHMENTS_FENCE, &attachments));
        }
        parts.push(fence(END_FENCE, &()));
        parts.join("\n\n")
    }
}

fn render_header_block(
    node: &gpui_kit::base::MarkdownNode,
    _: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(block) = node.data::<HeaderBlock>() else {
        return div().into_any_element();
    };
    v_flex()
        .pt_6()
        .pb_2()
        .gap_5()
        .child(render_header(&block.header, cx))
        .children(banner(&block.banner, cx))
        .into_any_element()
}

fn render_attachments(
    node: &gpui_kit::base::MarkdownNode,
    _: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(list) = node.data::<Vec<AttachmentData>>() else {
        return div().into_any_element();
    };
    v_flex()
        .pt_2()
        .gap_3()
        .children(
            list.iter()
                .enumerate()
                .map(|(ix, a)| attachment_card(ix, a, cx)),
        )
        .into_any_element()
}

/// The host of a URL, for showing where a link goes.
fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    host.split(':').next().unwrap_or(host)
}

/// Where a link goes, readable: no scheme, and long tracking paths cut to
/// their start so the host stays the first thing seen.
fn shorten(url: &str) -> SharedString {
    const MAX: usize = 64;
    let bare = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    if bare.chars().count() <= MAX {
        return bare.to_owned().into();
    }
    let cut: String = bare.chars().take(MAX).collect();
    format!("{cut}…").into()
}

fn url_tooltip(url: &str, window: &mut Window, cx: &mut App) -> AnyView {
    Tooltip::new(shorten(url)).build(window, cx)
}

fn parse_fence(
    node: &Node,
    _: &gpui_kit::base::MarkdownParseContext<'_>,
) -> Option<gpui_kit::base::MarkdownNode> {
    let Node::Code(code) = node else {
        return None;
    };
    match code.lang.as_deref() {
        Some(IMAGE_FENCE) => image_node(&code.value),
        // Copying across the header gives the subject, not the JSON.
        Some(HEADER_FENCE) => {
            let block: HeaderBlock = serde_json::from_str(&code.value).ok()?;
            let text = block.header.subject().to_owned();
            Some(gpui_kit::base::MarkdownNode::new(HEADER_FENCE, block).text(text))
        }
        Some(END_FENCE) => Some(gpui_kit::base::MarkdownNode::new(END_FENCE, ()).text("")),
        Some(ATTACHMENTS_FENCE) => {
            let list: Vec<AttachmentData> = serde_json::from_str(&code.value).ok()?;
            Some(gpui_kit::base::MarkdownNode::new(ATTACHMENTS_FENCE, list).text(""))
        }
        Some(TABLE_FENCE) => {
            let rows: Vec<Vec<TableCell>> = serde_json::from_str(&code.value).ok()?;
            let text = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| c.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\t")
                })
                .collect::<Vec<_>>()
                .join("\n");
            Some(gpui_kit::base::MarkdownNode::new(TABLE_FENCE, rows).text(text))
        }
        _ => None,
    }
}

fn image_node(json: &str) -> Option<gpui_kit::base::MarkdownNode> {
    let images: Vec<ImageBlock> = serde_json::from_str(json).ok()?;
    // Copying a selection over the placeholder gives its alt text.
    let text = images
        .iter()
        .map(|i| i.alt.trim())
        .filter(|a| !a.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Some(gpui_kit::base::MarkdownNode::new(IMAGE_FENCE, images).text(text))
}

fn element_id(prefix: &str, key: &str) -> ElementId {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    ElementId::Name(format!("{prefix}-{:x}", h.finish()).into())
}

/// A run of remote images: the pictures once "Load images" has asked for
/// them, otherwise placeholders.
fn render_images(node: &gpui_kit::base::MarkdownNode, _: &mut Window, cx: &mut App) -> AnyElement {
    let Some(images) = node.data::<Vec<ImageBlock>>() else {
        return div().into_any_element();
    };
    if images
        .iter()
        .any(|i| remote_images::state(&i.src, cx).is_some())
    {
        return v_flex()
            .gap_3()
            .my_1()
            .children(
                images
                    .iter()
                    .enumerate()
                    .map(|(ix, img)| loaded_image(ix, img, cx)),
            )
            .into_any_element();
    }
    blocked_images(images, cx)
}

/// One requested image: the picture, a box of its final size while it
/// loads, or the placeholder row if it failed.
fn loaded_image(ix: usize, block: &ImageBlock, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let muted = t.colors.surface.muted;
    let radius = t.shape.radius_md;
    // The size the sender laid the image out at, in CSS px; the column
    // width caps it.
    let declared = match (block.width, block.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
        _ => None,
    };
    let sized = |w: u32, h: u32| {
        div()
            .id(element_id("mail-pic", &format!("{ix}{}", block.src)))
            // A definite width capped by the column, not a percentage: the
            // list measures items without a definite width, and a
            // percentage there gave the box the height of a full-width one.
            .w(px(w as f32))
            .max_w_full()
            .aspect_ratio(w as f32 / h as f32)
    };
    let el = match remote_images::state(&block.src, cx) {
        Some(ImageState::Loaded {
            image,
            width,
            height,
        }) => {
            let (w, h) = match (declared, block.width) {
                (Some(size), _) => size,
                // Width only: keep the image's own proportions.
                (None, Some(w)) if *width > 0 => (
                    w,
                    (u64::from(w) * u64::from(*height) / u64::from(*width)).max(1) as u32,
                ),
                _ => (*width, (*height).max(1)),
            };
            // No element id, so an animated GIF shows its first frame: gpui
            // animates by redrawing the whole window every frame while one
            // is visible (~47% CPU in a debug build for a two-frame GIF).
            sized(w.max(1), h).child(img(image.clone()).size_full())
        }
        Some(ImageState::Loading) => match declared {
            Some((w, h)) => sized(w, h).rounded(radius).bg(muted),
            None => return placeholder_row(ix, block, "Loading image…", cx),
        },
        Some(ImageState::Failed) | None => {
            return placeholder_row(ix, block, "Image couldn't be loaded", cx);
        }
    };
    match block.link.clone() {
        Some(link) => {
            let tip = link.clone();
            el.cursor_pointer()
                .tooltip(move |window, cx| url_tooltip(&tip, window, cx))
                .on_click(move |_, _, cx| cx.open_url(&link))
                .into_any_element()
        }
        None => el.into_any_element(),
    }
}

/// A one-line stand-in: the alt text (or `fallback`), linked if the
/// image was.
fn placeholder_row(ix: usize, img: &ImageBlock, fallback: &str, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let hover = t.colors.state.hover;
    let label: SharedString = if img.alt.trim().is_empty() {
        fallback.to_owned().into()
    } else {
        img.alt.trim().to_owned().into()
    };
    h_flex()
        .id(element_id("mail-img", &format!("{ix}{}", img.src)))
        .gap_2()
        .items_center()
        .px_3()
        .py_1p5()
        .rounded(t.shape.radius_md)
        .bg(t.colors.surface.muted)
        .text_role(&ty.meta)
        .text_color(rd.meta)
        .child(Icon::new(IconName::Image).size(px(16.)).flex_none())
        .child(div().flex_1().min_w_0().truncate().child(label))
        .when_some(img.link.clone(), |row, link| {
            let tip = link.clone();
            row.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(Icon::new(IconName::ExternalLink).size(px(14.)).flex_none())
                .tooltip(move |window, cx| url_tooltip(&tip, window, cx))
                .on_click(move |_, _, cx| cx.open_url(&link))
        })
        .into_any_element()
}

/// Blocked images. Images with alt text or a link get a row each (a
/// linked one opens its link); the rest are counted.
fn blocked_images(images: &[ImageBlock], cx: &App) -> AnyElement {
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let muted = t.colors.surface.muted;
    let hover = t.colors.state.hover;
    let radius = t.shape.radius_md;

    let labelled: Vec<&ImageBlock> = images
        .iter()
        .filter(|i| !i.alt.trim().is_empty() || i.link.is_some())
        .collect();
    let unlabelled = images.len() - labelled.len();
    // Logos and decorations with nothing to say: the count above the body
    // covers them.
    let small =
        |i: &ImageBlock| i.width.is_some_and(|w| w < 200) && i.height.is_some_and(|h| h < 120);
    if labelled.is_empty() && images.iter().all(small) {
        return div().into_any_element();
    }

    let rows = labelled.into_iter().enumerate().map(|(ix, img)| {
        let label: SharedString = if img.alt.trim().is_empty() {
            format!(
                "Image linking to {}",
                host(img.link.as_deref().unwrap_or_default())
            )
            .into()
        } else {
            img.alt.trim().to_owned().into()
        };
        h_flex()
            .id(element_id("mail-img", &format!("{ix}{}", img.src)))
            .gap_2()
            .items_center()
            .px_3()
            .py_1p5()
            .rounded(radius)
            .bg(muted)
            .text_role(&ty.meta)
            .text_color(rd.meta)
            .child(Icon::new(IconName::Image).size(px(16.)).flex_none())
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when_some(img.link.clone(), |row, link| {
                let tip = link.clone();
                row.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(Icon::new(IconName::ExternalLink).size(px(14.)).flex_none())
                    .tooltip(move |window, cx| url_tooltip(&tip, window, cx))
                    .on_click(move |_, _, cx| cx.open_url(&link))
            })
    });
    let rest = (unlabelled > 0).then(|| {
        let what = match (unlabelled, images.len() == unlabelled) {
            (1, true) => "Image not loaded".to_owned(),
            (n, true) => format!("{n} images not loaded"),
            (1, false) => "1 more image not loaded".to_owned(),
            (n, false) => format!("{n} more images not loaded"),
        };
        h_flex()
            .gap_2()
            .items_center()
            .px_3()
            .py_1p5()
            .text_role(&ty.meta)
            .text_color(rd.meta)
            .child(
                Icon::new(if unlabelled > 1 {
                    IconName::Images
                } else {
                    IconName::Image
                })
                .size(px(16.)),
            )
            .child(what)
    });
    v_flex()
        .gap_1()
        .my_1()
        .children(rows)
        .children(rest)
        .into_any_element()
}

/// A table without a header row, usually a receipt: labels on the left,
/// amounts on the right, a hairline between rows.
fn render_table(node: &gpui_kit::base::MarkdownNode, _: &mut Window, cx: &mut App) -> AnyElement {
    let Some(rows) = node.data::<Vec<Vec<TableCell>>>() else {
        return div().into_any_element();
    };
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let link_color = rd.link;
    let last = rows.len().saturating_sub(1);
    let row_els = rows.iter().enumerate().map(|(r, row)| {
        let cols = row.len();
        h_flex()
            .gap_4()
            .py_1p5()
            .items_baseline()
            .when(r < last, |row| row.border_b_1().border_color(rd.rule))
            .children(row.iter().enumerate().map(|(c, cell)| {
                let text: SharedString = cell.text.trim().to_owned().into();
                div()
                    .id(element_id("mail-cell", &format!("{r}:{c}:{}", cell.text)))
                    .when(c == 0, |d| d.flex_1().min_w_0())
                    .when(c > 0, |d| d.flex_none())
                    .when(c + 1 == cols && cols > 1, |d| d.text_right())
                    .when(cell.bold, |d| d.font_weight(ty.sender.weight))
                    .child(text)
                    .when_some(cell.link.clone(), |d, link| {
                        let tip = link.clone();
                        d.text_color(link_color)
                            .cursor_pointer()
                            .tooltip(move |window, cx| url_tooltip(&tip, window, cx))
                            .on_click(move |_, _, cx| cx.open_url(&link))
                    })
            }))
    });
    v_flex().my_1().children(row_els).into_any_element()
}

/// The open real message, parsed once and kept while it stays open.
fn open_mail(
    store: &MailStore,
    state: &mut ReaderState,
    id: MessageId,
    cx: &mut App,
) -> Option<Rc<OpenMail>> {
    if state.mail.as_ref().is_none_or(|(cached, _)| *cached != id) {
        let raw = store.raw(id)?;
        let header = HeaderData::new(store, id);
        let attachments = store
            .message(id)
            .attachments
            .iter()
            .map(AttachmentData::from)
            .collect();
        let markdown = OpenMail::markdown(&raw, header, attachments);
        let text = cx.new(|cx| gpui_kit::base::TextViewState::markdown(&markdown, cx));
        state.mail = Some((
            id,
            Rc::new(OpenMail {
                state: text,
                images_seen: std::cell::Cell::new(remote_images::generation(cx)),
            }),
        ));
    }
    state.mail.as_ref().map(|(_, m)| m.clone())
}

/// The reading pane for a real message. The whole message, header
/// included, is one `TextView` in its virtualised list mode: laying out
/// a long newsletter in full every frame ran at 35-40 fps in release,
/// the list at 55-60.
pub(crate) fn render_mail(
    store: &MailStore,
    state: &mut ReaderState,
    id: MessageId,
    request_body: &mut dyn FnMut(MessageId),
    cx: &mut App,
) -> AnyElement {
    if store.raw(id).is_none_or(|raw| raw.is_empty()) {
        // A comail message whose body the local store hasn't downloaded
        // yet: show its header and ask the sync worker for the body.
        request_body(id);
        return render_body_pending(store, state, id, cx);
    }
    let Some(mail) = open_mail(store, state, id, cx) else {
        return div().into_any_element();
    };
    // An image arrived (or started loading): its block changed height,
    // which the list only learns by measuring again.
    let generation = remote_images::generation(cx);
    if mail.images_seen.replace(generation) != generation {
        mail.state
            .update(cx, |state, cx| state.invalidate_inline_layout(cx));
    }
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let body = TextView::new(&mail.state)
        .selectable(true)
        // Mail HTML is untrusted; the converter escapes it, and this
        // keeps anything that slips through as text.
        .markdown_extensions(gpui_kit::base::MarkdownExtensions::default().raw_html(false))
        .link_tooltip(|url, window, cx| url_tooltip(url, window, cx))
        .markdown_block_parser(parse_fence)
        .markdown_block_renderer(HEADER_FENCE, render_header_block)
        .markdown_block_renderer(IMAGE_FENCE, render_images)
        .markdown_block_renderer(TABLE_FENCE, render_table)
        .markdown_block_renderer(ATTACHMENTS_FENCE, render_attachments)
        .markdown_block_renderer(END_FENCE, |_, _, _| div().h_6())
        .scrollable(true);
    // The list scrolls the whole view, so its scrollbar stays at the edge;
    // the column is centred by padding the list's sides equally. The width
    // is last frame's (the canvas below records it, and asks for another
    // frame when it changed).
    let measure = f32::from(reader_measure(cx));
    let side = ((state.width.get() - measure) / 2.).max(0.);
    // 32 px before the text; after it 16, and 16 more to keep it clear of
    // the scrollbar, which overlays the list.
    let body = body.pl(px(side + 32.)).pr(px(side + 32.));
    let width = state.width.clone();
    v_flex()
        .id("reader")
        .relative()
        .size_full()
        .bg(rd.background)
        .font_family(crate::theme::font(
            &cx.tokens().typography.fonts.reading,
            cx,
        ))
        .text_role(&ty.body)
        .text_color(rd.body)
        .child(body)
        .child(
            canvas(
                move |bounds, window, _| {
                    let w = f32::from(bounds.size.width);
                    if (width.replace(w) - w).abs() > 0.5 {
                        window.refresh();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .children(crate::reader_timing::marker())
        .into_any_element()
}

/// A comail message whose body is still downloading: its header, then a
/// short placeholder in place of the body.
fn render_body_pending(
    store: &MailStore,
    state: &ReaderState,
    id: MessageId,
    cx: &mut App,
) -> AnyElement {
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let header = render_header(&HeaderData::new(store, id), cx);
    div()
        .id("reader")
        .size_full()
        .bg(rd.background)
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
                .max_w(reader_measure(cx))
                .px_8()
                .py_6()
                .gap_6()
                .child(header)
                .child(
                    div()
                        .id("downloading")
                        .role(Role::Label)
                        .aria_value("Downloading this message…")
                        .text_role(&ty.body)
                        .text_color(rd.meta)
                        .child("Downloading this message…"),
                ),
        )
        .children(crate::reader_timing::marker())
        .into_any_element()
}

/// Above the body: the sender's hosted copy, then the images line.
fn banner(b: &BannerData, cx: &App) -> Option<AnyElement> {
    let card = view_online_card(b, cx);
    let images = images_line(&b.images, cx);
    if card.is_none() && images.is_none() {
        return None;
    }
    Some(
        v_flex()
            .gap_3()
            .children(card)
            .children(images)
            .into_any_element(),
    )
}

fn view_online_card(b: &BannerData, cx: &App) -> Option<AnyElement> {
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let hover = t.colors.state.hover;
    let (title, detail): (SharedString, Option<String>) = match (&b.view_online, b.mostly_images) {
        (Some(url), true) => (
            "This email is mostly images. Open it in your browser to see it as sent.".into(),
            Some(host(url).to_owned()),
        ),
        (Some(url), false) => ("View in browser".into(), Some(host(url).to_owned())),
        (None, true) => ("This email is mostly images.".into(), None),
        (None, false) => return None,
    };
    let mostly = b.mostly_images;
    let card = h_flex()
        .id("view-online")
        .gap_3()
        .items_center()
        .px_4()
        .py_3()
        .rounded(t.shape.radius_md)
        .border_1()
        .border_color(rd.attachment_border)
        .child(
            Icon::new(if mostly {
                IconName::Images
            } else {
                IconName::Globe
            })
            .size(px(20.))
            .text_color(rd.meta)
            .flex_none(),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_role(&ty.sender)
                        .font_weight(if mostly {
                            ty.sender.weight
                        } else {
                            ty.body.weight
                        })
                        .text_color(rd.body)
                        .child(title),
                )
                .when_some(detail, |col, detail| {
                    col.child(
                        div()
                            .text_role(&ty.meta)
                            .text_color(rd.meta)
                            .truncate()
                            .child(detail),
                    )
                }),
        );
    Some(match b.view_online.clone() {
        Some(url) => {
            let tip = url.clone();
            card.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(
                    Icon::new(IconName::ExternalLink)
                        .size(px(16.))
                        .text_color(rd.meta)
                        .flex_none(),
                )
                .tooltip(move |window, cx| url_tooltip(&tip, window, cx))
                .on_click(move |_, _, cx| cx.open_url(&url))
                .into_any_element()
        }
        None => card.into_any_element(),
    })
}

/// How many remote images there are, with the one choice: load them all.
/// Shows progress while they load and goes away once they're in.
fn images_line(urls: &[String], cx: &App) -> Option<AnyElement> {
    if urls.is_empty() {
        return None;
    }
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let hover = t.colors.state.hover;
    let total = urls.len();
    let (asked, done) = remote_images::progress(urls, cx);
    let failed = urls
        .iter()
        .filter(|u| matches!(remote_images::state(u, cx), Some(ImageState::Failed)))
        .count();
    let text = if asked == 0 {
        match total {
            1 => "1 image not loaded".to_owned(),
            n => format!("{n} images not loaded"),
        }
    } else if done < asked {
        format!("Loading images… {done} of {asked}")
    } else if failed > 0 {
        match failed {
            1 => "1 image couldn't be loaded".to_owned(),
            n => format!("{n} images couldn't be loaded"),
        }
    } else {
        return None;
    };
    let urls = urls.to_vec();
    Some(
        h_flex()
            .gap_2()
            .items_center()
            .text_role(&ty.meta)
            .text_color(rd.meta)
            .child(Icon::new(IconName::Images).size(px(16.)))
            .child(text)
            .when(asked == 0, |row| {
                row.child(
                    div()
                        .id("load-images")
                        .ml_2()
                        .px_3()
                        .py_0p5()
                        .rounded(t.shape.radius_md)
                        .border_1()
                        .border_color(rd.attachment_border)
                        .text_color(rd.body)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .child("Load images")
                        .tooltip(|window, cx| {
                            Tooltip::new("Fetch this email's images from the sender's servers")
                                .build(window, cx)
                        })
                        .on_click(move |_, _, cx| remote_images::load(urls.clone(), cx)),
                )
            })
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's own `test` attribute.
    use super::host;

    #[test]
    fn hosts() {
        assert_eq!(
            host("https://golangweekly.com/issues/627"),
            "golangweekly.com"
        );
        assert_eq!(host("https://a.b.in:443/x?y"), "a.b.in");
    }
}
