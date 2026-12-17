//! Replying to and forwarding a message: who it goes to, its subject, the
//! original's text and files, and what threads it under the original.
//!
//! The original's text goes into the new message as plain text, so it can be
//! edited: its `text/plain` part, or text made from the HTML, where links are
//! written as Markdown and so stay links.

use std::collections::HashSet;

use jiff::ZonedDateTime;

use crate::compose::{Address, Attachment};
use crate::html::{self, Block, Inline};
use crate::mime::{Message, decode_words, split_addresses};

/// How many `References` a reply carries: the thread's first message and the
/// latest ones, so a long thread's header doesn't grow without end.
const MAX_REFERENCES: usize = 50;

/// Fewer words than this in a `text/plain` part next to an HTML one may be
/// "your mail client can't show this": the HTML says it better.
const PLAIN_WORDS: usize = 20;

/// The message being answered or passed on.
#[derive(Debug, Clone)]
pub struct Original {
    pub from: Option<Address>,
    /// Where the sender wants replies, if not at `from`.
    pub reply_to: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    /// When it was sent, in the zone to show it in.
    pub date: ZonedDateTime,
    pub text: String,
    /// The `References` of a reply: the thread so far, ending with this
    /// message. Empty when it has no Message-ID.
    pub thread: Vec<String>,
    pub attachments: Vec<Attachment>,
}

impl Original {
    pub fn parse(raw: &[u8], date: ZonedDateTime) -> Self {
        let message = Message::parse(raw);
        Self {
            from: address_list(&message, "from").into_iter().next(),
            reply_to: address_list(&message, "reply-to"),
            to: address_list(&message, "to"),
            cc: address_list(&message, "cc"),
            subject: message.subject(),
            date,
            text: text(&message),
            thread: thread(&message),
            attachments: files(&message),
        }
    }
}

/// What a reply or a forward starts with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    pub body: String,
    /// See [`crate::compose::Outgoing::references`].
    pub references: Vec<String>,
    pub attachments: Vec<Attachment>,
}

/// An answer to `original` from `me`, to everyone it was addressed to if
/// `all`. The text leaves room above the quote for what the user writes.
pub fn reply(original: Original, me: &str, all: bool) -> Response {
    let is_me = |address: &Address| address.email.eq_ignore_ascii_case(me);
    let sender: Vec<Address> = original.from.iter().cloned().collect();
    let mut to = if original.reply_to.is_empty() {
        sender.clone()
    } else {
        original.reply_to.clone()
    };
    // Going on from a message of our own: to those it was for.
    if all || to.iter().all(is_me) {
        to.extend(original.to.iter().cloned());
    }
    let mut seen = HashSet::new();
    let mut others = |list: Vec<Address>| -> Vec<Address> {
        list.into_iter()
            .filter(|address| !is_me(address) && seen.insert(address.email.to_ascii_lowercase()))
            .collect()
    };
    let mut to = others(to);
    let cc = if all {
        others(original.cc.clone())
    } else {
        Vec::new()
    };
    if to.is_empty() && cc.is_empty() {
        // A note to oneself.
        to = sender;
    }
    let who = original.from.as_ref().map_or("someone", Address::label);
    let body = format!(
        "\n\nOn {}, {} wrote:\n{}",
        original.date.strftime("%a, %-d %b %Y at %H:%M"),
        one_line(who),
        quote(&original.text)
    );
    Response {
        to,
        cc,
        subject: prefixed("Re:", &["re:"], &original.subject),
        body: body.trim_end().to_owned(),
        references: original.thread,
        attachments: Vec::new(),
    }
}

/// `original` passed on, to nobody yet: its headers, text and files.
pub fn forward(original: Original) -> Response {
    let list = |addresses: &[Address]| addresses.iter().map(written).collect::<Vec<_>>().join(", ");
    let mut body = String::from("\n\n---------- Forwarded message ----------\n");
    for (name, value) in [
        ("From", list(original.from.as_slice())),
        (
            "Date",
            // With the zone: whoever reads it may be in another.
            original
                .date
                .strftime("%a, %-d %b %Y at %H:%M %z")
                .to_string(),
        ),
        ("Subject", one_line(&original.subject)),
        ("To", list(&original.to)),
        ("Cc", list(&original.cc)),
    ] {
        if !value.is_empty() {
            body.push_str(&format!("{name}: {value}\n"));
        }
    }
    body.push('\n');
    body.push_str(&original.text);
    Response {
        subject: prefixed("Fwd:", &["fwd:", "fw:"], &original.subject),
        body: body.trim_end().to_owned(),
        attachments: original.attachments,
        ..Response::default()
    }
}

/// `prefix` before the subject, unless it starts with one of `same` already.
fn prefixed(prefix: &str, same: &[&str], subject: &str) -> String {
    let subject = one_line(subject);
    let lower = subject.to_lowercase();
    if same.iter().any(|p| lower.starts_with(p)) {
        return subject;
    }
    format!("{prefix} {subject}").trim_end().to_owned()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn written(address: &Address) -> String {
    match &address.name {
        Some(name) => format!("{} <{}>", one_line(name), address.email),
        None => address.email.clone(),
    }
}

fn quote(text: &str) -> String {
    text.lines()
        .map(|line| match line {
            "" => ">".to_owned(),
            line => format!("> {line}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// --- reading the original ---------------------------------------------------

/// The addresses in a header that can be written to.
pub(crate) fn address_list(message: &Message, header: &str) -> Vec<Address> {
    // Split before decoding: an encoded name may hold a comma.
    split_addresses(message.headers().get(header).unwrap_or_default())
        .iter()
        .filter_map(|piece| Address::parse(&decode_words(piece)))
        .collect()
}

/// The `<…>` message ids in a header. Anything that couldn't go back into one
/// as it is, is left out.
pub(crate) fn message_ids(header: &str) -> Vec<String> {
    header
        .split('<')
        .skip(1)
        .filter_map(|piece| piece.split_once('>'))
        .map(|(id, _)| id)
        .filter(|id| !id.is_empty() && id.len() <= 900 && id.bytes().all(|b| b.is_ascii_graphic()))
        .map(|id| format!("<{id}>"))
        .collect()
}

/// RFC 5322 3.6.4: the original's `References`, or else the one message it
/// answers, then the original itself.
fn thread(message: &Message) -> Vec<String> {
    let ids = |name: &str| message_ids(message.headers().get(name).unwrap_or_default());
    let Some(id) = ids("message-id").into_iter().next() else {
        return Vec::new();
    };
    let mut thread = ids("references");
    if thread.is_empty() {
        thread = ids("in-reply-to");
        if thread.len() > 1 {
            thread.clear();
        }
    }
    thread.retain(|known| *known != id);
    thread.push(id);
    if thread.len() > MAX_REFERENCES {
        thread.drain(1..=thread.len() - MAX_REFERENCES);
    }
    thread
}

/// Everything that isn't the text: the attachments, and the pictures shown in
/// the text, which the forwarded text can't show.
fn files(message: &Message) -> Vec<Attachment> {
    message
        .root
        .leaves()
        .into_iter()
        .filter(|part| {
            let kind = &part.content_type.value;
            part.is_attachment() || !(kind.starts_with("text/") || kind.starts_with("multipart/"))
        })
        .map(Attachment::of_part)
        .collect()
}

fn text(message: &Message) -> String {
    let plain = message.plain().filter(|text| !text.trim().is_empty());
    let enough = |text: &String| text.split_whitespace().nth(PLAIN_WORDS - 1).is_some();
    let text = match (plain, message.html()) {
        (Some(plain), Some(_)) if enough(&plain) => plain,
        (plain, Some(html)) => {
            let mut blocks = html::to_blocks(&html);
            html::group_short_lines(&mut blocks);
            let text = blocks_text(&blocks);
            if text.trim().is_empty() {
                plain.unwrap_or_default()
            } else {
                text
            }
        }
        (plain, None) => plain.unwrap_or_default(),
    };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.join("\n").trim_matches('\n').to_owned()
}

// --- text from HTML ---------------------------------------------------------

fn blocks_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .map(block_text)
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn block_text(block: &Block) -> String {
    match block {
        Block::Heading(_, inlines) | Block::Paragraph(inlines) => inline_text(inlines),
        Block::Gap => String::new(),
        Block::List { start, items } => items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let marker = match start {
                    Some(n) => format!("{}. ", *n as usize + ix),
                    None => "- ".to_owned(),
                };
                let indent = format!("\n{}", " ".repeat(marker.len()));
                format!("{marker}{}", blocks_text(item).replace('\n', &indent))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Quote(inner) => quote(&blocks_text(inner)),
        Block::Image(image) => image_text(&image.alt),
        Block::Pre(text) => text.clone(),
        Block::Rule => "---".to_owned(),
        Block::Table { rows, .. } => rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| one_line(&inline_text(cell)))
                    .filter(|cell| !cell.is_empty())
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn inline_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    let mut ix = 0;
    while let Some(inline) = inlines.get(ix) {
        ix += 1;
        match inline {
            Inline::Break => out.push('\n'),
            Inline::Image(image) => out.push_str(&image_text(&image.alt)),
            Inline::Text { text, link, .. } => {
                // A link's runs, whatever their styles, are one link.
                let mut text = text.clone();
                while let Some(Inline::Text {
                    text: more,
                    link: same,
                    ..
                }) = inlines.get(ix)
                    && same == link
                {
                    text.push_str(more);
                    ix += 1;
                }
                match link {
                    Some(href) => out.push_str(&link_text(&text, href)),
                    None => out.push_str(&text),
                }
            }
        }
    }
    out
}

/// `[text](address)`, or the address alone when the text only repeats it.
fn link_text(text: &str, href: &str) -> String {
    let label = text.trim();
    let bare = |s: &str| {
        let s = s.strip_prefix("mailto:").unwrap_or(s);
        let s = s.split_once("://").map_or(s, |(_, rest)| rest);
        s.trim_end_matches('/').to_lowercase()
    };
    if label.is_empty() || bare(label) == bare(href) {
        return text.to_owned();
    }
    let lead = &text[..text.len() - text.trim_start().len()];
    let trail = &text[text.trim_end().len()..];
    let label = label.replace('[', "(").replace(']', ")");
    format!("{lead}[{label}]({}){trail}", crate::markdown::url(href))
}

fn image_text(alt: &str) -> String {
    match one_line(alt) {
        alt if alt.is_empty() => alt,
        alt => format!("({alt})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::Outgoing;

    const ME: &str = "me@example.com";

    fn date() -> ZonedDateTime {
        "2026-12-17T09:30:00+01:00[+01:00]".parse().unwrap()
    }

    fn original(headers: &str, rest: &str) -> Original {
        let raw = format!("{headers}\n{rest}").replace('\n', "\r\n");
        Original::parse(raw.as_bytes(), date())
    }

    fn emails(list: &[Address]) -> Vec<&str> {
        list.iter().map(|a| a.email.as_str()).collect()
    }

    const TEAM: &str = "From: Alice <alice@example.org>\n\
        To: Me <ME@example.com>, \"Doe, Bob\" <bob@example.org>\n\
        Cc: carol@example.org, ALICE@example.org, me@example.com\n\
        Bcc: secret@example.org\n\
        Subject: Lunch\n\
        Message-ID: <3@example.org>\n\
        In-Reply-To: <2@example.org>\n\
        References: <1@example.org>\n <2@example.org>\n";

    #[test]
    fn a_reply_goes_to_the_sender_and_quotes_the_text() {
        let reply = reply(original(TEAM, "At noon?\n\n> Where\n-- \nA\n\n"), ME, false);
        assert_eq!(
            reply.to,
            [Address::new(Some("Alice".into()), "alice@example.org")]
        );
        assert!(reply.cc.is_empty() && reply.attachments.is_empty());
        assert_eq!(reply.subject, "Re: Lunch");
        assert_eq!(
            reply.body,
            "\n\nOn Thu, 17 Dec 2026 at 09:30, Alice wrote:\n\
             > At noon?\n>\n> > Where\n> --\n> A"
        );
        assert_eq!(
            reply.references,
            ["<1@example.org>", "<2@example.org>", "<3@example.org>"]
        );
    }

    #[test]
    fn a_reply_to_all_leaves_out_me_and_names_everyone_once() {
        let reply = reply(original(TEAM, "x"), ME, true);
        assert_eq!(emails(&reply.to), ["alice@example.org", "bob@example.org"]);
        assert_eq!(emails(&reply.cc), ["carol@example.org"]);
    }

    #[test]
    fn reply_to_wins_over_the_sender() {
        let headers = format!("Reply-To: list@example.net\n{TEAM}");
        let one = reply(original(&headers, "x"), ME, false);
        assert_eq!(emails(&one.to), ["list@example.net"]);
        let all = reply(original(&headers, "x"), ME, true);
        assert_eq!(emails(&all.to), ["list@example.net", "bob@example.org"]);
        // Alice was also in Cc.
        assert_eq!(emails(&all.cc), ["carol@example.org", "ALICE@example.org"]);
    }

    #[test]
    fn replying_to_a_message_of_mine_goes_on_to_its_recipients() {
        let sent = "From: me@example.com\nTo: bob@example.org\nCc: carol@example.org\n";
        let one = reply(original(sent, "x"), ME, false);
        assert_eq!(emails(&one.to), ["bob@example.org"]);
        assert!(one.cc.is_empty());
        let all = reply(original(sent, "x"), ME, true);
        assert_eq!(emails(&all.cc), ["carol@example.org"]);
        let note = reply(
            original("From: me@example.com\nTo: me@example.com\n", "x"),
            ME,
            true,
        );
        assert_eq!(emails(&note.to), [ME]);
    }

    #[test]
    fn prefixes_do_not_stack() {
        let re = |s: &str| prefixed("Re:", &["re:"], s);
        assert_eq!(re("RE: Lunch"), "RE: Lunch");
        assert_eq!(re("Fwd: Lunch"), "Re: Fwd: Lunch");
        assert_eq!(re("Report"), "Re: Report");
        assert_eq!(re(""), "Re:");
        let fwd = |s: &str| forward(original(&format!("Subject: {s}\n"), "x")).subject;
        assert_eq!(fwd("FW: Lunch"), "FW: Lunch");
        assert_eq!(fwd("Re: Lunch"), "Fwd: Re: Lunch");
    }

    #[test]
    fn a_thread_is_built_from_what_the_original_has() {
        let thread = |headers: &str| original(headers, "x").thread;
        assert!(thread("References: <1@a>\n").is_empty());
        assert_eq!(
            thread("Message-ID: <2@a>\nIn-Reply-To: <1@a>\n"),
            ["<1@a>", "<2@a>"]
        );
        assert_eq!(
            thread("Message-ID: <3@a>\nIn-Reply-To: <1@a> <2@a>\n"),
            ["<3@a>"]
        );
        assert_eq!(thread("Message-ID: <a b@c> <2@a>\n"), ["<2@a>"]);
        let long: String = (0..80).map(|i| format!(" <{i}@a>")).collect();
        let long = thread(&format!("Message-ID: <80@a>\nReferences:{long}\n"));
        assert_eq!(long.len(), MAX_REFERENCES);
        assert_eq!((long[0].as_str(), long[1].as_str()), ("<0@a>", "<32@a>"));
        assert_eq!(long.last().unwrap(), "<80@a>");
    }

    const FILES: &str = "From: Alice <alice@example.org>\nTo: me@example.com\nSubject: Photos\n\
        Message-ID: <1@example.org>\n\
        Content-Type: multipart/mixed; boundary=m\n";
    const FILES_BODY: &str = "--m\nContent-Type: multipart/related; boundary=r\n\n\
        --r\nContent-Type: text/html\n\n\
        <p>See <a href=\"https://example.org/a\">the <b>album</b></a></p><img src=\"cid:1\" alt=\"Us\">\n\
        --r\nContent-Type: image/png\nContent-ID: <1>\nContent-Disposition: inline\n\
        Content-Transfer-Encoding: base64\n\niVBORw==\n--r--\n\
        --m\nContent-Type: application/pdf; name=\"a.pdf\"\nContent-Disposition: attachment\n\
        Content-Transfer-Encoding: base64\n\nJVBERg==\n\
        --m\nContent-Type: message/rfc822\n\nSubject: inner\n\nhi\n\
        --m\nContent-Type: text/plain; name=\"notes.txt\"\nContent-Disposition: attachment\n\nnote\n--m--\n";

    #[test]
    fn a_forward_carries_the_headers_the_text_and_every_file() {
        let forward = forward(original(FILES, FILES_BODY));
        assert!(forward.to.is_empty() && forward.references.is_empty());
        assert_eq!(forward.subject, "Fwd: Photos");
        assert_eq!(
            forward.body,
            "\n\n---------- Forwarded message ----------\n\
             From: Alice <alice@example.org>\n\
             Date: Thu, 17 Dec 2026 at 09:30 +0100\n\
             Subject: Photos\n\
             To: me@example.com\n\n\
             See [the album](https://example.org/a)\n\n(Us)"
        );
        let files: Vec<_> = forward
            .attachments
            .iter()
            .map(|a| (a.name.as_str(), a.mime_type.as_str(), a.bytes.as_slice()))
            .collect();
        assert_eq!(
            files,
            [
                ("image.png", "image/png", &b"\x89PNG"[..]),
                ("a.pdf", "application/pdf", b"%PDF"),
                ("message.eml", "message/rfc822", b"Subject: inner\r\n\r\nhi"),
                ("notes.txt", "text/plain", b"note"),
            ]
        );
    }

    #[test]
    fn a_forward_sent_on_still_has_the_files() {
        let forward = forward(original(FILES, FILES_BODY));
        let sent = Outgoing {
            from: Address::new(None, ME),
            to: vec![Address::new(None, "bob@example.org")],
            cc: vec![],
            subject: forward.subject,
            body: forward.body,
            references: forward.references,
            attachments: forward.attachments.clone(),
        }
        .build(&date(), "u");
        let received = Outgoing::parse(&sent).attachments;
        let bytes = |list: &[Attachment]| list.iter().map(|a| a.bytes.clone()).collect::<Vec<_>>();
        assert_eq!(bytes(&received), bytes(&forward.attachments));
    }

    #[test]
    fn a_stub_of_plain_text_gives_way_to_the_html() {
        let headers = "Content-Type: multipart/alternative; boundary=b\n";
        let body = |plain: &str| {
            format!(
                "--b\nContent-Type: text/plain\n\n{plain}\n\
                 --b\nContent-Type: text/html\n\n<ul><li>one<li>two</ul>\
                 <blockquote>old</blockquote>\n--b--\n"
            )
        };
        let stub = original(headers, &body("Your client can't show this."));
        assert_eq!(stub.text, "- one\n- two\n\n> old");
        let plain = "word ".repeat(PLAIN_WORDS);
        assert_eq!(original(headers, &body(&plain)).text, plain.trim_end());
    }
}
