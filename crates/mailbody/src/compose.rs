//! Outgoing mail: what the compose window holds, turned into the RFC 5322
//! bytes that are stored in Sent and delivered unchanged (`docs/comail.md`,
//! "Sending").
//!
//! The text the user typed goes out twice, as `multipart/alternative`: as it
//! is (`text/plain`) and rendered as Markdown (`text/html`). Plain text is
//! meant to survive the rendering, so the parts of Markdown that surprise
//! someone who isn't writing it are off: a single line break stays one, an
//! indented line isn't code, `-- ` under a line doesn't make it a heading,
//! and HTML is shown as text.
//!
//! Bcc recipients are never in the bytes: every recipient gets the same ones.

use base64::Engine as _;
use jiff::ZonedDateTime;
use markdown::mdast::{AlignKind, Node};
use markdown::{Constructs, ParseOptions};

use crate::mime::{Body, Message, Part, split_addresses};
use crate::respond::{address_list, message_ids};

/// The longest line we write, without its CRLF (RFC 5322 2.1.1).
const LINE: usize = 76;

/// A mailbox: an address and the name shown with it, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    pub fn new(name: Option<String>, email: impl Into<String>) -> Self {
        Self {
            name: name.filter(|name| !name.trim().is_empty()),
            email: email.into(),
        }
    }

    /// `alice@example.com`, `<alice@example.com>` or `Alice <alice@…>`.
    /// `None` when there is no address we could send to.
    pub fn parse(text: &str) -> Option<Self> {
        let (name, email) = crate::mime::parse_address(text.trim());
        valid_email(&email).then(|| Self::new(name.filter(|name| *name != email), email))
    }

    /// The name, or the address when there is none.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.email)
    }
}

/// `text` as the addresses it lists, separated by commas, semicolons or line
/// breaks outside quotes, and the pieces that aren't an address, as typed.
pub fn parse_addresses(text: &str) -> (Vec<Address>, Vec<String>) {
    // Outlook and pasted columns separate with these; a comma is the one
    // separator `split_addresses` knows.
    let mut quoted = false;
    let text: String = text
        .chars()
        .map(|c| match c {
            '"' => {
                quoted = !quoted;
                c
            }
            ';' | '\n' | '\r' | '\t' if !quoted => ',',
            c => c,
        })
        .collect();
    let (mut found, mut rest) = (Vec::new(), Vec::new());
    for piece in split_addresses(&text) {
        match Address::parse(&piece) {
            Some(address) => found.push(address),
            None => rest.push(piece.trim().to_owned()),
        }
    }
    (found, rest)
}

/// Whether `email` is an address we can send to: printable ASCII with one
/// `@`, a dotted domain, and none of the characters that would need quoting.
/// comail's own check is looser; this one is about typos.
pub fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    let dotted = |part: &str| part.split('.').all(|label| !label.is_empty());
    email.len() <= 254
        && local.len() <= 64
        && dotted(local)
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~.".contains(&b))
        && domain.contains('.')
        && dotted(domain)
        && domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// A file to send along.
#[derive(Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl Attachment {
    /// A part of a received message as a file. One that came without a name
    /// gets one that says what it is.
    pub(crate) fn of_part(part: &Part) -> Self {
        let mime_type = part.content_type.value.clone();
        let name = part
            .filename()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| match mime_type.split_once('/') {
                Some(("message", "rfc822")) => "message.eml".to_owned(),
                Some(("image", kind)) if kind.bytes().all(|b| b.is_ascii_alphanumeric()) => {
                    format!("image.{kind}")
                }
                _ => "Untitled".to_owned(),
            });
        Self {
            name,
            mime_type,
            bytes: match &part.body {
                Body::Leaf(bytes) => bytes.clone(),
                Body::Multi(_) => Vec::new(),
            },
        }
    }
}

impl std::fmt::Debug for Attachment {
    // Contents and names are the user's; only the size is safe to log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attachment")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// A message being written, without its Bcc (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    /// Plain text or Markdown, as typed.
    pub body: String,
    /// The thread this answers, as `<…>` message ids: the first message, down
    /// to the one being replied to. Empty when it starts a thread.
    pub references: Vec<String>,
    pub attachments: Vec<Attachment>,
}

impl Outgoing {
    /// The message's bytes, CRLF throughout. `unique` (a UUID) names the
    /// message and separates its parts.
    pub fn build(&self, date: &ZonedDateTime, unique: &str) -> Vec<u8> {
        let mut out = String::new();
        header(&mut out, "Date", &rfc2822(date));
        address_header(&mut out, "From", std::slice::from_ref(&self.from));
        if self.to.is_empty() && self.cc.is_empty() {
            // Everyone is in Bcc.
            header(&mut out, "To", "undisclosed-recipients:;");
        }
        address_header(&mut out, "To", &self.to);
        address_header(&mut out, "Cc", &self.cc);
        header(&mut out, "Subject", &header_text(&self.subject, 9));
        let domain = self.from.email.rsplit('@').next().unwrap_or("localhost");
        header(&mut out, "Message-ID", &format!("<{unique}@{domain}>"));
        if let Some(answered) = self.references.last() {
            header(&mut out, "In-Reply-To", answered);
            header(&mut out, "References", &self.references.join("\r\n "));
        }
        header(&mut out, "MIME-Version", "1.0");

        let alternative = format!("alt-{unique}");
        if self.attachments.is_empty() {
            self.alternative(&mut out, &alternative);
            return out.into_bytes();
        }
        let mixed = format!("mix-{unique}");
        header(
            &mut out,
            "Content-Type",
            &format!("multipart/mixed;\r\n boundary=\"{mixed}\""),
        );
        out.push_str(&format!("\r\n--{mixed}\r\n"));
        self.alternative(&mut out, &alternative);
        for attachment in &self.attachments {
            out.push_str(&format!("\r\n--{mixed}\r\n"));
            attachment_part(&mut out, attachment);
        }
        out.push_str(&format!("\r\n--{mixed}--\r\n"));
        out.into_bytes()
    }

    fn alternative(&self, out: &mut String, boundary: &str) {
        header(
            out,
            "Content-Type",
            &format!("multipart/alternative;\r\n boundary=\"{boundary}\""),
        );
        for (kind, text) in [
            ("text/plain", self.body.clone()),
            ("text/html", to_html(&self.body)),
        ] {
            out.push_str(&format!("\r\n--{boundary}\r\n"));
            header(out, "Content-Type", &format!("{kind}; charset=utf-8"));
            header(out, "Content-Transfer-Encoding", "quoted-printable");
            out.push_str("\r\n");
            quoted_printable(out, &text);
        }
        out.push_str(&format!("\r\n--{boundary}--\r\n"));
    }

    /// A sent message's bytes back as something to edit: what
    /// [`Outgoing::build`] was given.
    pub fn parse(raw: &[u8]) -> Self {
        let message = Message::parse(raw);
        let (name, email) = message.from();
        let attachments = message
            .root
            .leaves()
            .into_iter()
            .filter(|part| part.is_attachment())
            .map(Attachment::of_part)
            .collect();
        Self {
            from: Address::new(name, email),
            to: address_list(&message, "to"),
            cc: address_list(&message, "cc"),
            subject: message.subject(),
            body: message
                .plain()
                .unwrap_or_default()
                .replace("\r\n", "\n")
                .trim_end_matches('\n')
                .to_owned(),
            references: message_ids(message.headers().get("references").unwrap_or_default()),
            attachments,
        }
    }
}

// --- headers --------------------------------------------------------------

fn header(out: &mut String, name: &str, value: &str) {
    out.push_str(name);
    out.push_str(": ");
    out.push_str(value);
    out.push_str("\r\n");
}

/// `Thu, 17 Dec 2026 09:30:00 +0100`.
fn rfc2822(date: &ZonedDateTime) -> String {
    date.strftime("%a, %d %b %Y %H:%M:%S %z").to_string()
}

/// One address per line, so no line grows with the list.
fn address_header(out: &mut String, name: &str, addresses: &[Address]) {
    if addresses.is_empty() {
        return;
    }
    let list: Vec<String> = addresses.iter().map(address_text).collect();
    header(out, name, &list.join(",\r\n "));
}

fn address_text(address: &Address) -> String {
    let Some(name) = &address.name else {
        return address.email.clone();
    };
    let name = one_line(name);
    let atoms = |c: char| c.is_ascii_alphanumeric() || " !#$%&'*+-/=?^_`{|}~".contains(c);
    let name = if !name.is_ascii() || name.contains("=?") || name.len() > 60 {
        encoded_words(&name, 0)
    } else if name.chars().all(atoms) {
        name
    } else {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    };
    format!("{name} <{}>", address.email)
}

/// Free text for a header whose name and colon take `used` characters: as it
/// is when it is short ASCII, else RFC 2047 encoded words, folded.
fn header_text(text: &str, used: usize) -> String {
    let text = one_line(text);
    if text.is_ascii() && !text.contains("=?") && used + text.len() <= LINE {
        text
    } else {
        encoded_words(&text, used)
    }
}

/// Control characters (a pasted line break above all) as spaces: a header
/// value can't start another header.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// `text` as base64 encoded words of whole characters, each at most 75
/// characters long and on a line of its own.
fn encoded_words(text: &str, used: usize) -> String {
    // `=?utf-8?B?` and `?=` take 12; what is left holds 4 for every 3 bytes.
    let room = |used: usize| (75 - 12 - used) / 4 * 3;
    let mut words = vec![String::new()];
    for c in text.chars() {
        let limit = room(if words.len() == 1 { used } else { 0 });
        let word = words.last_mut().expect("never empty");
        if word.len() + c.len_utf8() > limit {
            words.push(c.to_string());
        } else {
            word.push(c);
        }
    }
    words
        .iter()
        .map(|word| {
            let encoded = base64::engine::general_purpose::STANDARD.encode(word);
            format!("=?utf-8?B?{encoded}?=")
        })
        .collect::<Vec<_>>()
        .join("\r\n ")
}

// --- bodies ---------------------------------------------------------------

/// RFC 2045 6.7: lines of at most 76 characters, CRLF between the text's own
/// lines, and no line ending in a space a relay could strip.
fn quoted_printable(out: &mut String, text: &str) {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push_str("\r\n");
        }
        let bytes = line.as_bytes();
        let mut column = 0;
        for (at, &byte) in bytes.iter().enumerate() {
            let last = at + 1 == bytes.len();
            let plain = match byte {
                b'=' => false,
                b' ' | b'\t' => !last,
                // A line starting with "From " or a lone "." is altered by
                // some relays, which would break the signature.
                b'F' | b'.' if at == 0 => false,
                b'!'..=b'~' => true,
                _ => false,
            };
            let width = if plain { 1 } else { 3 };
            // Keep a column for the `=` that continues the line.
            if column + width > LINE - 1 {
                out.push_str("=\r\n");
                column = 0;
            }
            if plain {
                out.push(byte as char);
            } else {
                out.push_str(&format!("={byte:02X}"));
            }
            column += width;
        }
    }
}

fn attachment_part(out: &mut String, attachment: &Attachment) {
    // RFC 2046 allows no base64 on these, and base64 is all we write.
    let kind = attachment.mime_type.to_ascii_lowercase();
    let composite = kind.starts_with("message/") || kind.starts_with("multipart/");
    let token = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    let valid = kind
        .split_once('/')
        .is_some_and(|(a, b)| token(a) && token(b));
    let kind = if valid && !composite {
        kind.as_str()
    } else {
        "application/octet-stream"
    };
    header(out, "Content-Type", kind);
    header(out, "Content-Transfer-Encoding", "base64");
    header(
        out,
        "Content-Disposition",
        &format!("attachment;\r\n {}", filename_param(&attachment.name)),
    );
    out.push_str("\r\n");
    let encoded = base64::engine::general_purpose::STANDARD.encode(&attachment.bytes);
    out.reserve(encoded.len() + encoded.len() / LINE * 2 + 2);
    let mut rest = encoded.as_str();
    while !rest.is_empty() {
        let (line, tail) = rest.split_at(rest.len().min(LINE));
        out.push_str(line);
        out.push_str("\r\n");
        rest = tail;
    }
}

fn filename_param(name: &str) -> String {
    let name = one_line(name);
    let simple = name
        .chars()
        .all(|c| c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ');
    if simple {
        return format!("filename=\"{name}\"");
    }
    let mut out = String::from("filename*=utf-8''");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

// --- Markdown to HTML -----------------------------------------------------

fn parse_options() -> ParseOptions {
    ParseOptions {
        constructs: Constructs {
            // See the module docs: these change what plain text means.
            code_indented: false,
            heading_setext: false,
            html_flow: false,
            html_text: false,
            gfm_footnote_definition: false,
            gfm_label_start_footnote: false,
            ..Constructs::gfm()
        },
        ..ParseOptions::gfm()
    }
}

/// The HTML part for `text`: a whole document, styled inline (mail clients
/// drop style sheets), with nothing in it the text didn't say.
pub fn to_html(text: &str) -> String {
    let mut body = String::new();
    match markdown::to_mdast(text, &parse_options()) {
        Ok(tree) => render(&tree, false, &mut body),
        // Only MDX can fail to parse, and it is off.
        Err(_) => body.push_str(&format!("<p>{}</p>\n", escape_lines(text))),
    }
    format!(
        "<!DOCTYPE html>\n<html>\n<head><meta charset=\"utf-8\"></head>\n<body>\n{body}</body>\n</html>\n"
    )
}

const QUOTE_STYLE: &str = "margin:0 0 0 0.8ex;border-left:2px solid #ccc;padding-left:1ex";
const PRE_STYLE: &str = "background:#f5f5f5;padding:8px;white-space:pre-wrap";
const CELL_STYLE: &str = "border:1px solid #ccc;padding:4px 8px";

/// `tight`: in a list without blank lines, whose paragraphs are bare.
fn render(node: &Node, tight: bool, out: &mut String) {
    let all = |nodes: &[Node], out: &mut String| nodes.iter().for_each(|n| render(n, false, out));
    let wrap = |open: &str, nodes: &[Node], close: &str, out: &mut String| {
        out.push_str(open);
        all(nodes, out);
        out.push_str(close);
    };
    match node {
        Node::Root(n) => all(&n.children, out),
        Node::Paragraph(n) if tight => all(&n.children, out),
        Node::Paragraph(n) => wrap("<p>", &n.children, "</p>\n", out),
        Node::Heading(n) => {
            let (open, close) = (format!("<h{}>", n.depth), format!("</h{}>\n", n.depth));
            wrap(&open, &n.children, &close, out);
        }
        Node::Blockquote(n) => wrap(
            &format!("<blockquote style=\"{QUOTE_STYLE}\">\n"),
            &n.children,
            "</blockquote>\n",
            out,
        ),
        Node::List(n) => {
            let tag = if n.ordered { "ol" } else { "ul" };
            match n.start {
                Some(start) if n.ordered && start != 1 => {
                    out.push_str(&format!("<ol start=\"{start}\">\n"))
                }
                _ => out.push_str(&format!("<{tag}>\n")),
            }
            for child in &n.children {
                let Node::ListItem(item) = child else {
                    continue;
                };
                out.push_str("<li>");
                match item.checked {
                    Some(true) => out.push_str("\u{2611} "),
                    Some(false) => out.push_str("\u{2610} "),
                    None => {}
                }
                let tight = !n.spread && !item.spread;
                item.children.iter().for_each(|n| render(n, tight, out));
                out.push_str("</li>\n");
            }
            out.push_str(&format!("</{tag}>\n"));
        }
        Node::ListItem(n) => all(&n.children, out),
        Node::Code(n) => out.push_str(&format!(
            "<pre style=\"{PRE_STYLE}\"><code>{}</code></pre>\n",
            escape(&n.value)
        )),
        Node::ThematicBreak(_) => out.push_str("<hr>\n"),
        Node::Table(n) => {
            out.push_str("<table style=\"border-collapse:collapse\">\n");
            for (row, child) in n.children.iter().enumerate() {
                let Node::TableRow(cells) = child else {
                    continue;
                };
                let tag = if row == 0 { "th" } else { "td" };
                out.push_str("<tr>");
                for (column, cell) in cells.children.iter().enumerate() {
                    let align = match n.align.get(column) {
                        Some(AlignKind::Right) => ";text-align:right",
                        Some(AlignKind::Center) => ";text-align:center",
                        _ => ";text-align:left",
                    };
                    let open = format!("<{tag} style=\"{CELL_STYLE}{align}\">");
                    wrap(
                        &open,
                        cell.children().map_or(&[][..], Vec::as_slice),
                        &format!("</{tag}>"),
                        out,
                    );
                }
                out.push_str("</tr>\n");
            }
            out.push_str("</table>\n");
        }
        Node::Text(n) => out.push_str(&escape_lines(&n.value)),
        Node::Emphasis(n) => wrap("<em>", &n.children, "</em>", out),
        Node::Strong(n) => wrap("<strong>", &n.children, "</strong>", out),
        Node::Delete(n) => wrap("<del>", &n.children, "</del>", out),
        Node::InlineCode(n) => out.push_str(&format!("<code>{}</code>", escape(&n.value))),
        Node::Break(_) => out.push_str("<br>\n"),
        Node::Link(n) if safe_link(&n.url) => {
            let open = format!("<a href=\"{}\">", escape(&n.url));
            wrap(&open, &n.children, "</a>", out);
        }
        Node::Link(n) => all(&n.children, out),
        Node::Image(n) if web_link(&n.url) => out.push_str(&format!(
            "<img src=\"{}\" alt=\"{}\">",
            escape(&n.url),
            escape(&n.alt)
        )),
        Node::Image(n) => out.push_str(&escape(&n.alt)),
        // Reference links keep their text; their definitions aren't shown.
        Node::LinkReference(n) => all(&n.children, out),
        Node::ImageReference(n) => out.push_str(&escape(&n.alt)),
        Node::Definition(n) => out.push_str(&format!(
            "<p>[{}]: {}</p>\n",
            escape(&n.identifier),
            escape(&n.url)
        )),
        other => out.push_str(&escape_lines(&other.to_string())),
    }
}

fn web_link(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    url.starts_with("https://") || url.starts_with("http://")
}

fn safe_link(url: &str) -> bool {
    web_link(url) || url.to_ascii_lowercase().starts_with("mailto:")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Text with its line breaks kept.
fn escape_lines(text: &str) -> String {
    escape(text).replace('\n', "<br>\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIQUE: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    fn date() -> ZonedDateTime {
        "2026-12-17T09:30:00+01:00[+01:00]".parse().unwrap()
    }

    fn outgoing(subject: &str, body: &str) -> Outgoing {
        Outgoing {
            from: Address::new(Some("Me Myself".into()), "me@example.com"),
            to: vec![Address::new(None, "alice@example.org")],
            cc: vec![],
            subject: subject.into(),
            body: body.into(),
            references: vec![],
            attachments: vec![],
        }
    }

    fn body_html(text: &str) -> String {
        let html = to_html(text);
        let start = html.find("<body>\n").unwrap() + 7;
        html[start..html.find("</body>").unwrap()].to_owned()
    }

    /// CRLF only, ASCII only, no line over the limit.
    fn assert_wire_safe(raw: &[u8]) {
        assert!(raw.is_ascii());
        let text = std::str::from_utf8(raw).unwrap();
        assert!(!text.replace("\r\n", "").contains(['\r', '\n']));
        for line in text.split("\r\n") {
            assert!(line.len() <= 78, "{} long: {line}", line.len());
        }
    }

    #[test]
    fn a_message_has_both_parts_and_parses_back() {
        let message = outgoing("Lunch?", "Hi *Alice*,\n\nnoon?\n-- \nMe");
        let raw = message.build(&date(), UNIQUE);
        assert_wire_safe(&raw);
        let text = String::from_utf8(raw.clone()).unwrap();
        assert!(text.starts_with(
            "Date: Thu, 17 Dec 2026 09:30:00 +0100\r\nFrom: Me Myself <me@example.com>\r\n\
             To: alice@example.org\r\nSubject: Lunch?\r\n"
        ));
        assert!(text.contains(&format!("Message-ID: <{UNIQUE}@example.com>\r\n")));
        let parsed = Message::parse(&raw);
        assert_eq!(parsed.root.content_type.value, "multipart/alternative");
        assert!(parsed.html().unwrap().contains("<em>Alice</em>"));
        assert!(parsed.attachments().is_empty());
        assert_eq!(parsed.date(), Some(date().timestamp()));
        assert_eq!(Outgoing::parse(&raw), message);
    }

    #[test]
    fn other_alphabets_long_lines_and_attachments_survive() {
        let mut message = outgoing(
            "Grüße aus Zürich und 東京: ein sehr langer Betreff, der gefaltet werden muss 🐋",
            &format!(
                "From here on: ünïcödé = fun \n{}\n.\n\ttab\t\nend",
                "long ".repeat(400)
            ),
        );
        message.from.name = Some("Zoë \"Z\" Ångström".into());
        message.to = vec![
            Address::new(Some("Doe, Jane".into()), "jane@example.org"),
            Address::new(Some("山田, 太郎".into()), "taro@example.jp"),
        ];
        message.cc = (0..20)
            .map(|i| Address::new(None, format!("person{i}@example.net")))
            .collect();
        message.attachments = vec![
            Attachment {
                name: "report \"final\" ü.pdf".into(),
                mime_type: "application/pdf".into(),
                bytes: (0..=255).cycle().take(1000).collect(),
            },
            Attachment {
                name: "empty.txt".into(),
                mime_type: "text/plain".into(),
                bytes: vec![],
            },
        ];
        let raw = message.build(&date(), UNIQUE);
        assert_wire_safe(&raw);
        // The last space of the body's first line is kept too.
        assert_eq!(Outgoing::parse(&raw), message);
        let parsed = Message::parse(&raw);
        assert_eq!(parsed.root.content_type.value, "multipart/mixed");
        assert_eq!(parsed.attachments().len(), 2);
    }

    #[test]
    fn a_reply_names_the_message_it_answers_and_the_thread() {
        let mut message = outgoing("Re: Lunch?", "Yes");
        message.references = vec!["<1@example.org>".into(), "<2@example.org>".into()];
        let raw = message.build(&date(), UNIQUE);
        assert_wire_safe(&raw);
        let headers = Message::parse(&raw).root.headers;
        assert_eq!(headers.get("in-reply-to"), Some("<2@example.org>"));
        assert_eq!(
            headers.get("references"),
            Some("<1@example.org> <2@example.org>")
        );
        assert_eq!(Outgoing::parse(&raw), message);
        let first = outgoing("Lunch?", "Noon").build(&date(), UNIQUE);
        assert_eq!(Message::parse(&first).headers().get("references"), None);
    }

    #[test]
    fn a_header_value_cannot_start_another_header() {
        let mut message = outgoing("Hi\r\nBcc: eve@example.com", "x");
        message.to[0].name = Some("A\nX-Evil: 1".into());
        message.attachments = vec![Attachment {
            name: "a\r\nX-Evil: 1".into(),
            mime_type: "text/plain\r\nX-Evil: 1".into(),
            bytes: b"x".to_vec(),
        }];
        let raw = String::from_utf8(message.build(&date(), UNIQUE)).unwrap();
        assert!(!raw.contains("\r\nBcc:") && !raw.contains("\r\nX-Evil"));
    }

    #[test]
    fn only_bcc_names_nobody() {
        let mut message = outgoing("x", "y");
        message.to.clear();
        let raw = String::from_utf8(message.build(&date(), UNIQUE)).unwrap();
        assert!(raw.contains("\r\nTo: undisclosed-recipients:;\r\n"));
    }

    #[test]
    fn an_attached_message_is_sent_as_bytes() {
        let mut message = outgoing("x", "y");
        message.attachments = vec![Attachment {
            name: "old.eml".into(),
            mime_type: "message/rfc822".into(),
            bytes: b"Subject: old\r\n\r\nbody".to_vec(),
        }];
        let raw = message.build(&date(), UNIQUE);
        assert_eq!(
            Outgoing::parse(&raw).attachments[0].bytes,
            message.attachments[0].bytes
        );
        assert!(!String::from_utf8(raw).unwrap().contains("message/rfc822"));
    }

    #[test]
    fn plain_text_keeps_its_shape() {
        assert_eq!(
            body_html("Dear Bob,\nsee you at <noon> & bring 2 < 3\n\n    Best\n-- \nMe"),
            "<p>Dear Bob,<br>\nsee you at &lt;noon&gt; &amp; bring 2 &lt; 3</p>\n\
             <p>Best<br>\n--<br>\nMe</p>\n"
        );
    }

    #[test]
    fn markdown_renders() {
        assert_eq!(
            body_html("# Plan\n\n- a\n- **b**\n\n3. c\n\n> quoted\n\n`x<y` ~~no~~"),
            format!(
                "<h1>Plan</h1>\n<ul>\n<li>a</li>\n<li><strong>b</strong></li>\n</ul>\n\
                 <ol start=\"3\">\n<li>c</li>\n</ol>\n\
                 <blockquote style=\"{QUOTE_STYLE}\">\n<p>quoted</p>\n</blockquote>\n\
                 <p><code>x&lt;y</code> <del>no</del></p>\n"
            )
        );
        let table = body_html("| a | b |\n|---|--:|\n| 1 | 2 |");
        assert!(table.contains("<th ") && table.contains("text-align:right\">2</td>"));
    }

    #[test]
    fn unsafe_links_lose_their_target() {
        let html = body_html(
            "[a](javascript:alert(1)) [b](https://example.com/?q=\"x\") ![c](file:///etc/passwd)\n\
             <script>alert(1)</script>",
        );
        assert!(
            !html.contains("javascript") && !html.contains("file:") && !html.contains("<script")
        );
        assert!(html.contains("<a href=\"https://example.com/"));
    }

    #[test]
    fn address_lists() {
        let (found, rest) = parse_addresses(
            "alice@example.com, \"Doe, Jane\" <jane@example.org>; bob\nBob B <bob@example.net>,",
        );
        assert_eq!(
            found,
            [
                Address::new(None, "alice@example.com"),
                Address::new(Some("Doe, Jane".into()), "jane@example.org"),
                Address::new(Some("Bob B".into()), "bob@example.net"),
            ]
        );
        assert_eq!(rest, ["bob"]);
    }

    #[test]
    fn email_addresses() {
        for good in [
            "a@example.com",
            "a.b+tag@mail.example.org",
            "o'neil@ex-ample.co",
        ] {
            assert!(valid_email(good), "{good}");
        }
        for bad in [
            "a",
            "@example.com",
            "a@localhost",
            "a@example.com.",
            "a b@example.com",
            "a@b@c.com",
            "a..b@example.com",
            "ü@example.com",
            "a@exa_mple.com",
            "a@example.com\r\nX: 1",
        ] {
            assert!(!valid_email(bad), "{bad}");
        }
    }
}
