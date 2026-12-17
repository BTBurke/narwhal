//! Raw mail to what the reader shows: headers, a Markdown reader view of
//! the HTML part (or the plain text), the sender's "view online" link and
//! the attachments.
//!
//! No gpui here, so the conversion is quick to test on real mail.

pub mod compose;
pub mod html;
pub mod markdown;
pub mod mime;
pub mod respond;

use base64::Engine as _;

use html::{Block, Inline};
pub use markdown::{IMAGE_FENCE, ImageBlock, TABLE_FENCE, TableCell};
pub use mime::{AttachmentInfo, Message};

/// What the reader shows for one message.
#[derive(Debug, Clone)]
pub struct Reader {
    pub body: ReaderBody,
    /// The sender's hosted copy ("View in browser"), when the HTML has one.
    pub view_online: Option<String>,
    /// The `text/plain` alternative, when the message has one with content.
    pub plain: Option<String>,
    /// The start of the text, for the message list.
    pub snippet: String,
    /// Every remote image the reader view shows a placeholder for, in
    /// order, once each: what "Load images" fetches.
    pub remote_urls: Vec<String>,
    pub stats: Stats,
}

#[derive(Debug, Clone)]
pub enum ReaderBody {
    /// Converted from HTML.
    Markdown(String),
    /// Only a plain-text part.
    Plain(String),
    Empty,
}

/// How much survived conversion; the reader uses it to tell a mostly-image
/// message from one that reads fine.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    /// Characters of text in the reader view.
    pub text_chars: usize,
    /// Remote images shown as placeholders.
    pub remote_images: usize,
    /// `cid:` images shown inline.
    pub inline_images: usize,
    pub links: usize,
}

impl Stats {
    /// Too little text for the reader view to stand on its own.
    pub fn mostly_images(&self) -> bool {
        self.text_chars < 400 && self.remote_images >= 2
    }
}

/// Build the reader view of a parsed message.
pub fn reader(message: &Message) -> Reader {
    let plain = message
        .plain()
        .filter(|p| p.split_whitespace().take(20).count() >= 20);
    let Some(html) = message.html() else {
        let text = message.plain().unwrap_or_default();
        return Reader {
            snippet: snippet(text.split_whitespace()),
            body: if text.trim().is_empty() {
                ReaderBody::Empty
            } else {
                ReaderBody::Plain(text)
            },
            view_online: None,
            plain: None,
            remote_urls: Vec::new(),
            stats: Stats::default(),
        };
    };
    let mut blocks = html::to_blocks(&html);
    resolve_cid(&mut blocks, message);
    let view_online = take_view_online(&mut blocks);
    html::group_short_lines(&mut blocks);
    while matches!(blocks.first(), Some(Block::Rule)) {
        blocks.remove(0);
    }
    let stats = stats(&blocks);
    let mut remote_urls: Vec<String> = Vec::new();
    each_block(&mut blocks, &mut |b| {
        if let Block::Image(img) = b
            && !img.src.starts_with("data:")
            && !remote_urls.contains(&img.src)
        {
            remote_urls.push(img.src.clone());
        }
    });
    let words: Vec<String> = blocks
        .iter()
        .filter_map(|b| match b {
            Block::Paragraph(i) | Block::Heading(_, i) => Some(i),
            _ => None,
        })
        .flatten()
        .filter_map(|i| match i {
            Inline::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    Reader {
        snippet: snippet(words.iter().flat_map(|w| w.split_whitespace())),
        body: ReaderBody::Markdown(markdown::to_markdown(&blocks)),
        view_online,
        plain,
        remote_urls,
        stats,
    }
}

fn snippet<'a>(words: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for w in words {
        if out.len() + w.len() > 200 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// Parse raw RFC 5322 bytes and build the reader view.
pub fn reader_from_raw(raw: &[u8]) -> (Message, Reader) {
    let message = Message::parse(raw);
    let reader = reader(&message);
    (message, reader)
}

fn each_block(blocks: &mut [Block], f: &mut dyn FnMut(&mut Block)) {
    for b in blocks {
        f(b);
        match b {
            Block::List { items, .. } => {
                for item in items {
                    each_block(item, f);
                }
            }
            Block::Quote(inner) => each_block(inner, f),
            _ => {}
        }
    }
}

/// Inline images travel in the message; show them as `data:` URLs.
fn resolve_cid(blocks: &mut [Block], message: &Message) {
    each_block(blocks, &mut |b| {
        if let Block::Image(img) = b {
            let Some(cid) = img.src.strip_prefix("cid:") else {
                return;
            };
            if let Some((mime, bytes)) = message.inline(cid) {
                img.src = format!(
                    "data:{mime};base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                );
            }
        }
    });
}

fn stats(blocks: &[Block]) -> Stats {
    let mut s = Stats::default();
    let mut blocks = blocks.to_vec();
    each_block(&mut blocks, &mut |b| match b {
        Block::Image(img) if img.src.starts_with("data:") => s.inline_images += 1,
        Block::Image(_) => s.remote_images += 1,
        Block::Heading(_, i) | Block::Paragraph(i) => count(i, &mut s),
        Block::Table { rows, .. } => {
            for cell in rows.iter().flatten() {
                count(cell, &mut s);
            }
        }
        Block::Pre(t) => s.text_chars += t.chars().count(),
        _ => {}
    });
    s
}

fn count(inlines: &[Inline], s: &mut Stats) {
    let mut last_link = None;
    for i in inlines {
        if let Inline::Text { text, link, .. } = i {
            s.text_chars += text.chars().count();
            if link.is_some() && *link != last_link {
                s.links += 1;
            }
            last_link = link.clone();
        }
    }
}

/// Link wording senders use for the hosted copy of a message.
fn is_view_online(text: &str) -> bool {
    let t = text.to_lowercase();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    const PHRASES: &[&str] = &[
        "view in browser",
        "view in your browser",
        "view it in your browser",
        "view this email in your browser",
        "view this email in a browser",
        "open in browser",
        "web version",
        "view online",
        "view it online",
        "view this email online",
        "view this message online",
        "read online",
        "online version",
        "view as a web page",
        "view as webpage",
        "view on the web",
        "view email in browser",
        "display problems",
        "trouble viewing",
        "having trouble",
        "not displaying",
        "can't see this email",
        "cannot see this email",
        "can't view this email",
        "cannot view this email",
        "unable to view this email",
        "can't view this message",
        "click here to view",
        "view this email in your mobile",
        "view this message in your mobile",
        "view this message in your browser",
    ];
    PHRASES.iter().any(|p| t.contains(p))
}

/// Find the view-online link near the top or bottom, and take it (and
/// separators left dangling) out of the body: the reader shows it as a
/// banner instead.
fn take_view_online(blocks: &mut Vec<Block>) -> Option<String> {
    const HEAD: usize = 8;
    const TAIL: usize = 12;
    let n = blocks.len();
    let order: Vec<usize> = (0..n.min(HEAD))
        .chain(n.saturating_sub(TAIL).max(HEAD.min(n))..n)
        .collect();
    for ix in order {
        let Block::Paragraph(inlines) = &blocks[ix] else {
            continue;
        };
        let para_text: String = inlines
            .iter()
            .filter_map(|i| match i {
                Inline::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        // Group the paragraph's text by link.
        let mut links: Vec<(std::rc::Rc<str>, String)> = Vec::new();
        for i in inlines {
            if let Inline::Text {
                text,
                link: Some(l),
                ..
            } = i
            {
                match links.iter_mut().find(|(h, _)| h == l) {
                    Some((_, t)) => t.push_str(text),
                    None => links.push((l.clone(), text.clone())),
                }
            }
        }
        let found = links.iter().find(|(href, text)| {
            href.starts_with("http")
                && (is_view_online(text)
                    // "Having trouble viewing this email? Click here."
                    || (text.split_whitespace().count() <= 3
                        && is_view_online(&para_text)
                        && links.len() == 1))
        });
        let Some((href, _)) = found.cloned() else {
            continue;
        };
        let Block::Paragraph(inlines) = &mut blocks[ix] else {
            unreachable!()
        };
        inlines.retain(|i| !matches!(i, Inline::Text { link: Some(l), .. } if *l == href));
        tidy_after_removal(inlines);
        let rest: String = inlines
            .iter()
            .filter_map(|i| match i {
                Inline::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if rest.trim().is_empty() || is_view_online(&rest) && rest.len() < 80 {
            blocks.remove(ix);
        }
        return Some(href.to_string());
    }
    None
}

/// Drop separators and lead-ins left at the edges of a paragraph after a
/// link was removed: "|", "—", "Having trouble viewing?".
fn tidy_after_removal(inlines: &mut Vec<Inline>) {
    let junk = |i: &Inline| match i {
        Inline::Break => true,
        Inline::Text {
            text, link: None, ..
        } => text
            .trim()
            .chars()
            .all(|c| c.is_whitespace() || "|·•—–-:".contains(c)),
        _ => false,
    };
    while inlines.last().is_some_and(junk) {
        inlines.pop();
    }
    while inlines.first().is_some_and(junk) {
        inlines.remove(0);
    }
    // Trailing separators inside the last run: "December 4 — ".
    if let Some(Inline::Text { text, .. }) = inlines.last_mut() {
        let trimmed = text.trim_end_matches(|c: char| c.is_whitespace() || "|·•—–-:".contains(c));
        text.truncate(trimmed.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_online_becomes_banner() {
        let mut blocks = html::to_blocks(
            r#"<p>#627 — December 4 — <a href="https://g.com/issues/627">Read the Web Version</a></p><p>Body</p>"#,
        );
        assert_eq!(
            take_view_online(&mut blocks).as_deref(),
            Some("https://g.com/issues/627")
        );
        assert_eq!(
            markdown::to_markdown(&blocks),
            "\\#627 — December 4\n\nBody"
        );
    }

    #[test]
    fn trouble_viewing_click_here() {
        let mut blocks = html::to_blocks(
            r#"<p>Having trouble viewing this email? <a href="https://x.com/v">Click here</a></p><p>Body</p>"#,
        );
        assert_eq!(
            take_view_online(&mut blocks).as_deref(),
            Some("https://x.com/v")
        );
        assert_eq!(markdown::to_markdown(&blocks), "Body");
    }

    #[test]
    fn a_composed_message_reads_with_its_paragraphs() {
        let html = compose::to_html(
            "Another test.\n\nA list:\n- test 1\n- test 2\n\nA full paragraph.\n\nSincerely,\n\nMe",
        );
        let raw = format!("Content-Type: text/html; charset=utf-8\r\n\r\n{html}");
        let ReaderBody::Markdown(md) = reader_from_raw(raw.as_bytes()).1.body else {
            panic!("not HTML");
        };
        assert_eq!(
            md,
            "Another test.\n\nA list:\n\n- test 1\n- test 2\n\nA full paragraph.\n\nSincerely,\n\nMe"
        );
    }
}
