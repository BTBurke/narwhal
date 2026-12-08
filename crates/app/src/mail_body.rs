//! The reader body of a real message: HTML converted to Markdown by
//! `mailbody`, shown in one `TextView` so selection runs across the whole
//! message and links open in the system browser.
//!
//! Remote images are never fetched here. They arrive as fenced blocks
//! (`mailbody::IMAGE_FENCE`) and render as quiet placeholders with their
//! alt text; a banner above the body offers the sender's hosted copy.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use fixtures::MessageId;
use gpui_kit::assets::IconName;
use gpui_kit::base::markdown_ast::Node;
use gpui_kit::component::{Icon, h_flex, text::TextView, tooltip::Tooltip, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mailbody::{IMAGE_FENCE, ImageBlock, Reader, ReaderBody, TABLE_FENCE, TableCell};

use crate::theme::{ActiveTokens as _, TextRole as _};

/// A parsed message, kept while it is open.
pub(crate) struct OpenMail {
    pub reader: Reader,
    pub markdown: SharedString,
}

impl OpenMail {
    pub fn parse(raw: &[u8]) -> Self {
        let (_, reader) = mailbody::reader_from_raw(raw);
        let markdown = match &reader.body {
            ReaderBody::Markdown(md) => md.clone().into(),
            _ => SharedString::default(),
        };
        Self { reader, markdown }
    }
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

/// A run of blocked remote images. Images with alt text or a link get a
/// row each (a linked one opens its link); the rest are counted.
fn render_images(node: &gpui_kit::base::MarkdownNode, _: &mut Window, cx: &mut App) -> AnyElement {
    let Some(images) = node.data::<Vec<ImageBlock>>() else {
        return div().into_any_element();
    };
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

impl crate::shell::Shell {
    /// The open real message, parsed once and kept while it stays open.
    pub(crate) fn open_mail(&mut self, id: MessageId) -> Option<std::rc::Rc<OpenMail>> {
        if self.mail.as_ref().is_none_or(|(cached, _)| *cached != id) {
            let raw = self.store.raw(id)?;
            self.mail = Some((id, std::rc::Rc::new(OpenMail::parse(&raw))));
        }
        self.mail.as_ref().map(|(_, m)| m.clone())
    }

    /// Real mail scrolls through the TextView's own virtualised list, with
    /// the header held above it: laying out a whole newsletter every frame
    /// ran at 35-40 fps in release, the list at 55-60. `MAIL_READER_LIST=0`
    /// brings back the single scrolling page for comparison.
    pub(crate) fn virtual_body(&self) -> bool {
        static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            std::env::var_os("MAIL_READER_LIST").is_none_or(|v| v != "0")
        });
        *ON
    }

    pub(crate) fn render_mail_body(
        &mut self,
        id: MessageId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let virtual_body = self.virtual_body();
        let Some(mail) = self.open_mail(id) else {
            return div().into_any_element();
        };
        let t = cx.tokens();
        let rd = t.components.reader.clone();
        let ty = t.typography.reader.clone();

        let banner = banner(&mail.reader, cx);
        let body = match &mail.reader.body {
            ReaderBody::Markdown(_) => TextView::markdown(("mail", id.0), mail.markdown.clone())
                .selectable(true)
                // Mail HTML is untrusted; the converter escapes it, and this
                // keeps anything that slips through as text.
                .markdown_extensions(gpui_kit::base::MarkdownExtensions::default().raw_html(false))
                .link_tooltip(|url, window, cx| url_tooltip(url, window, cx))
                .markdown_block_parser(parse_fence)
                .markdown_block_renderer(IMAGE_FENCE, render_images)
                .markdown_block_renderer(TABLE_FENCE, render_table)
                .scrollable(virtual_body)
                .when(virtual_body, |view| view.pr_4())
                .into_any_element(),
            ReaderBody::Plain(text) => div().child(text.clone()).into_any_element(),
            ReaderBody::Empty => div()
                .text_color(rd.meta)
                .child("This message has no text.")
                .into_any_element(),
        };
        v_flex()
            .gap_5()
            .when(virtual_body, |col| col.size_full())
            .children(banner)
            .child(
                div()
                    .when(virtual_body, |d| d.flex_1().min_h_0())
                    .text_role(&ty.body)
                    .text_color(rd.body)
                    .child(body),
            )
            .into_any_element()
    }
}

/// Above the body: the sender's hosted copy, and how many images are off.
fn banner(reader: &Reader, cx: &App) -> Option<AnyElement> {
    let t = cx.tokens();
    let rd = t.components.reader.clone();
    let ty = t.typography.reader.clone();
    let radius = t.shape.radius_md;
    let hover = t.colors.state.hover;
    let stats = reader.stats;
    let images = match stats.remote_images {
        0 => None,
        1 => Some("1 image not loaded".to_owned()),
        n => Some(format!("{n} images not loaded")),
    };

    let (title, detail): (SharedString, Option<String>) =
        match (&reader.view_online, stats.mostly_images()) {
            (Some(url), true) => (
                "This email is mostly images. Open it in your browser to see it as sent.".into(),
                Some(
                    [Some(host(url).to_owned()), images]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · "),
                ),
            ),
            (Some(url), false) => (
                "View in browser".into(),
                Some(
                    [Some(host(url).to_owned()), images]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · "),
                ),
            ),
            (None, true) => (
                "This email is mostly images, and remote images are off.".into(),
                images,
            ),
            (None, false) => {
                // Only a count: one quiet line.
                return images.map(|text| {
                    h_flex()
                        .gap_2()
                        .items_center()
                        .text_role(&ty.meta)
                        .text_color(rd.meta)
                        .child(Icon::new(IconName::Images).size(px(16.)))
                        .child(text)
                        .into_any_element()
                });
            }
        };

    let mostly = stats.mostly_images();
    let card = h_flex()
        .id("view-online")
        .gap_3()
        .items_center()
        .px_4()
        .py_3()
        .rounded(radius)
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
    Some(match reader.view_online.clone() {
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
