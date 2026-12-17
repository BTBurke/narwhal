//! A small MIME reader: enough of RFC 5322, 2045-2047 and 2231 to find the
//! readable parts of a message, its attachments and its inline images.
//!
//! It is lenient: malformed input gives a best-effort tree, never an error.

use base64::Engine as _;
use encoding_rs::Encoding;

/// Header fields in their original order, values unfolded but not decoded.
#[derive(Debug, Default, Clone)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    /// The first field with this name (case-insensitive), raw.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The first field with this name with RFC 2047 encoded words decoded.
    pub fn text(&self, name: &str) -> Option<String> {
        self.get(name).map(decode_words)
    }

    fn parse(raw: &[u8]) -> Self {
        let text = latin1_or_utf8(raw);
        let mut fields: Vec<(String, String)> = Vec::new();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.starts_with([' ', '\t']) {
                if let Some((_, value)) = fields.last_mut() {
                    value.push(' ');
                    value.push_str(line.trim());
                }
            } else if let Some((name, value)) = line.split_once(':') {
                fields.push((name.trim().to_owned(), value.trim().to_owned()));
            }
        }
        Self(fields)
    }
}

/// A `Content-Type` or `Content-Disposition` value: the main token,
/// lowercased, and its parameters (names lowercased, RFC 2231 decoded).
#[derive(Debug, Clone, Default)]
pub struct HeaderValue {
    pub value: String,
    params: Vec<(String, String)>,
}

impl HeaderValue {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn parse(raw: &str) -> Self {
        let mut pieces = split_params(raw).into_iter();
        let value = pieces
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        // RFC 2231 continuations (`name*0*=`, `name*1=`) are joined in order.
        let mut params: Vec<(String, String)> = Vec::new();
        let mut continued: Vec<(String, usize, bool, String)> = Vec::new();
        for piece in pieces {
            let Some((name, val)) = piece.split_once('=') else {
                continue;
            };
            let name = name.trim().to_ascii_lowercase();
            let val = unquote(val.trim());
            let (base, extended) = match name.strip_suffix('*') {
                Some(base) => (base.to_owned(), true),
                None => (name.clone(), false),
            };
            if let Some((base, index)) = base.split_once('*')
                && let Ok(index) = index.parse::<usize>()
            {
                continued.push((base.to_owned(), index, extended, val));
                continue;
            }
            let val = if extended {
                decode_2231(&val, true)
            } else {
                val
            };
            params.push((base, val));
        }
        continued.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        let mut joined: Vec<(String, String)> = Vec::new();
        for (base, index, extended, val) in continued {
            if index == 0 {
                joined.push((base.clone(), String::new()));
            }
            let Some((_, acc)) = joined.iter_mut().find(|(n, _)| *n == base) else {
                continue;
            };
            if extended {
                // Only the first segment carries `charset'lang'`.
                acc.push_str(&decode_2231(&val, index == 0));
            } else {
                acc.push_str(&val);
            }
        }
        for (name, val) in joined {
            if !params.iter().any(|(n, _)| *n == name) {
                params.push((name, val));
            }
        }
        Self { value, params }
    }
}

/// One node of the MIME tree.
#[derive(Debug, Clone)]
pub struct Part {
    pub headers: Headers,
    pub content_type: HeaderValue,
    pub body: Body,
}

#[derive(Debug, Clone)]
pub enum Body {
    /// Transfer encoding already undone; charset not yet applied.
    Leaf(Vec<u8>),
    Multi(Vec<Part>),
}

/// An attachment as the reader lists it.
#[derive(Debug, Clone)]
pub struct AttachmentInfo {
    pub name: String,
    pub mime_type: String,
    pub size: u64,
}

impl Part {
    pub fn parse(raw: &[u8]) -> Self {
        Self::parse_with_default(raw, "text/plain")
    }

    fn parse_with_default(raw: &[u8], default_type: &str) -> Self {
        let (head, body) = split_head(raw);
        let headers = Headers::parse(head);
        let content_type = HeaderValue::parse(headers.get("content-type").unwrap_or(default_type));
        let body = if content_type.value.starts_with("multipart/") {
            let inner_default = if content_type.value == "multipart/digest" {
                "message/rfc822"
            } else {
                "text/plain"
            };
            match content_type.param("boundary") {
                Some(b) => Body::Multi(
                    split_multipart(body, b.as_bytes())
                        .into_iter()
                        .map(|p| Part::parse_with_default(p, inner_default))
                        .collect(),
                ),
                None => Body::Leaf(body.to_vec()),
            }
        } else {
            let encoding = headers
                .get("content-transfer-encoding")
                .unwrap_or("7bit")
                .trim()
                .to_ascii_lowercase();
            Body::Leaf(match encoding.as_str() {
                "base64" => decode_base64(body),
                "quoted-printable" => decode_qp(body),
                _ => body.to_vec(),
            })
        };
        Self {
            headers,
            content_type,
            body,
        }
    }

    pub fn is_attachment(&self) -> bool {
        let disposition = self.disposition();
        disposition.value == "attachment"
            || (!self.content_type.value.starts_with("text/")
                && !self.content_type.value.starts_with("multipart/")
                && self.headers.get("content-id").is_none())
            || (disposition.value != "inline"
                && self.filename().is_some()
                && !self.content_type.value.starts_with("image/"))
    }

    pub fn disposition(&self) -> HeaderValue {
        HeaderValue::parse(self.headers.get("content-disposition").unwrap_or(""))
    }

    pub fn filename(&self) -> Option<String> {
        self.disposition()
            .param("filename")
            .or_else(|| self.content_type.param("name"))
            .map(decode_words)
    }

    /// The decoded text of a `text/*` leaf.
    pub fn text(&self) -> Option<String> {
        let Body::Leaf(bytes) = &self.body else {
            return None;
        };
        let label = self.content_type.param("charset").unwrap_or("utf-8");
        let encoding = Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);
        Some(encoding.decode(bytes).0.into_owned())
    }

    pub(crate) fn leaves(&self) -> Vec<&Part> {
        match &self.body {
            Body::Leaf(_) => vec![self],
            Body::Multi(parts) => parts.iter().flat_map(Part::leaves).collect(),
        }
    }

    /// The best part of this type to read: inside a `multipart/alternative`
    /// the last matching alternative wins (they are ordered plain to rich).
    fn best(&self, mime: &str) -> Option<&Part> {
        match &self.body {
            Body::Leaf(_) => {
                (self.content_type.value == mime && !self.is_attachment_text()).then_some(self)
            }
            Body::Multi(parts) => {
                if self.content_type.value == "multipart/alternative" {
                    parts.iter().rev().find_map(|p| p.best(mime))
                } else {
                    parts.iter().find_map(|p| p.best(mime))
                }
            }
        }
    }

    fn is_attachment_text(&self) -> bool {
        self.disposition().value == "attachment"
    }
}

/// A parsed message.
#[derive(Debug, Clone)]
pub struct Message {
    pub root: Part,
}

impl Message {
    pub fn parse(raw: &[u8]) -> Self {
        Self {
            root: Part::parse(raw),
        }
    }

    pub fn headers(&self) -> &Headers {
        &self.root.headers
    }

    pub fn subject(&self) -> String {
        self.headers().text("subject").unwrap_or_default()
    }

    /// The `From` display name (if any) and address.
    pub fn from(&self) -> (Option<String>, String) {
        parse_address(&self.headers().text("from").unwrap_or_default())
    }

    /// Recipients from `To` as display name (or address when unnamed).
    pub fn to(&self) -> Vec<(Option<String>, String)> {
        self.addresses("to")
    }

    /// Recipients from `Cc`, as [`Self::to`].
    pub fn cc(&self) -> Vec<(Option<String>, String)> {
        self.addresses("cc")
    }

    fn addresses(&self, header: &str) -> Vec<(Option<String>, String)> {
        self.headers()
            .text(header)
            .map(|v| {
                split_addresses(&v)
                    .iter()
                    .map(|a| parse_address(a))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn date(&self) -> Option<jiff::Timestamp> {
        let raw = self.headers().get("date")?;
        // Some senders add a "(UTC)" comment or use a bare zone name.
        let cleaned = match raw.find('(') {
            Some(at) => raw[..at].trim(),
            None => raw.trim(),
        };
        jiff::fmt::rfc2822::parse(cleaned)
            .ok()
            .map(|z| z.timestamp())
    }

    pub fn html(&self) -> Option<String> {
        self.root.best("text/html").and_then(Part::text)
    }

    pub fn plain(&self) -> Option<String> {
        self.root.best("text/plain").and_then(Part::text)
    }

    pub fn attachments(&self) -> Vec<AttachmentInfo> {
        self.root
            .leaves()
            .into_iter()
            .filter(|p| p.is_attachment())
            .map(|p| AttachmentInfo {
                name: p.filename().unwrap_or_else(|| "Untitled".to_owned()),
                mime_type: p.content_type.value.clone(),
                size: match &p.body {
                    Body::Leaf(b) => b.len() as u64,
                    Body::Multi(_) => 0,
                },
            })
            .collect()
    }

    /// The bytes and type of the part with this `Content-ID` (without the
    /// angle brackets), for `cid:` references.
    pub fn inline(&self, cid: &str) -> Option<(&str, &[u8])> {
        self.root.leaves().into_iter().find_map(|p| {
            let id = p.headers.get("content-id")?;
            let id = id.trim().trim_start_matches('<').trim_end_matches('>');
            match &p.body {
                Body::Leaf(bytes) if id == cid => Some((p.content_type.value.as_str(), &bytes[..])),
                _ => None,
            }
        })
    }
}

fn split_head(raw: &[u8]) -> (&[u8], &[u8]) {
    // A part that starts with a blank line has no headers.
    if raw.starts_with(b"\r\n") {
        return (&[], &raw[2..]);
    }
    if raw.starts_with(b"\n") {
        return (&[], &raw[1..]);
    }
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'\n' {
            let rest = &raw[i + 1..];
            if rest.starts_with(b"\r\n") {
                return (&raw[..i + 1], &rest[2..]);
            }
            if rest.starts_with(b"\n") {
                return (&raw[..i + 1], &rest[1..]);
            }
        }
        i += 1;
    }
    (raw, &[])
}

/// The bodies between `--boundary` lines, up to `--boundary--`.
fn split_multipart<'a>(body: &'a [u8], boundary: &[u8]) -> Vec<&'a [u8]> {
    let mut delimiter = b"--".to_vec();
    delimiter.extend_from_slice(boundary);
    let mut parts = Vec::new();
    let mut start: Option<usize> = None;
    let mut line_start = 0;
    while line_start <= body.len() {
        let line_end = body[line_start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(body.len(), |p| line_start + p);
        let line = trim_cr(&body[line_start..line_end]);
        if line.starts_with(&delimiter) {
            let rest = &line[delimiter.len()..];
            let closing = rest.starts_with(b"--");
            if closing || rest.iter().all(u8::is_ascii_whitespace) {
                if let Some(s) = start {
                    // The line break before a delimiter belongs to it.
                    let mut end = line_start;
                    if end > s && body[end - 1] == b'\n' {
                        end -= 1;
                        if end > s && body[end - 1] == b'\r' {
                            end -= 1;
                        }
                    }
                    parts.push(&body[s..end.max(s)]);
                }
                if closing {
                    return parts;
                }
                start = Some((line_end + 1).min(body.len()));
            }
        }
        line_start = line_end + 1;
    }
    // Unterminated: keep what came after the last delimiter.
    if let Some(s) = start {
        parts.push(&body[s..]);
    }
    parts
}

fn trim_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn decode_base64(body: &[u8]) -> Vec<u8> {
    let clean: Vec<u8> = body
        .iter()
        .copied()
        .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        .collect();
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(&clean)
        .or_else(|_| {
            // A truncated final quantum: drop it rather than lose the part.
            let keep = clean.len() - clean.len() % 4;
            base64::engine::general_purpose::STANDARD_NO_PAD.decode(&clean[..keep])
        })
        .unwrap_or_default()
}

fn decode_qp(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        let b = body[i];
        if b == b'=' {
            let rest = &body[i + 1..];
            if rest.starts_with(b"\r\n") {
                i += 3;
                continue;
            }
            if rest.starts_with(b"\n") {
                i += 2;
                continue;
            }
            if rest.len() >= 2
                && let (Some(h), Some(l)) = (hex(rest[0]), hex(rest[1]))
            {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
            // Trailing whitespace after a soft break marker.
            let ws = rest
                .iter()
                .take_while(|c| matches!(c, b' ' | b'\t'))
                .count();
            let after = &rest[ws..];
            if ws > 0 && (after.starts_with(b"\r\n") || after.starts_with(b"\n")) {
                i += 1 + ws + if after[0] == b'\r' { 2 } else { 1 };
                continue;
            }
        }
        out.push(b);
        i += 1;
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Header bytes are meant to be ASCII; real mail sends raw UTF-8, and
/// sometimes Latin-1.
fn latin1_or_utf8(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_owned(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(raw).0.into_owned(),
    }
}

fn decode_charset(label: &str, bytes: &[u8]) -> String {
    // RFC 2231 allows a language after the charset: `utf-8*en`.
    let label = label.split('*').next().unwrap_or(label);
    let encoding = Encoding::for_label(label.trim().as_bytes()).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0.into_owned()
}

/// RFC 2047: `=?charset?B|Q?text?=` words, with the whitespace between two
/// adjacent encoded words dropped.
pub fn decode_words(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    let mut pending_space = String::new();
    let mut last_was_word = false;
    while !rest.is_empty() {
        if let Some((decoded, used)) = encoded_word(rest) {
            if !last_was_word {
                out.push_str(&pending_space);
            }
            pending_space.clear();
            out.push_str(&decoded);
            rest = &rest[used..];
            last_was_word = true;
            continue;
        }
        let ch = rest.chars().next().expect("not empty");
        if ch.is_whitespace() {
            pending_space.push(ch);
        } else {
            out.push_str(&pending_space);
            pending_space.clear();
            out.push(ch);
            last_was_word = false;
        }
        rest = &rest[ch.len_utf8()..];
    }
    out.push_str(&pending_space);
    out
}

fn encoded_word(s: &str) -> Option<(String, usize)> {
    let body = s.strip_prefix("=?")?;
    let (charset, body) = body.split_once('?')?;
    let (encoding, body) = body.split_once('?')?;
    let end = body.find("?=")?;
    let text = &body[..end];
    if text.contains(char::is_whitespace) || charset.contains(char::is_whitespace) {
        return None;
    }
    let bytes = match encoding {
        "B" | "b" => decode_base64(text.as_bytes()),
        "Q" | "q" => {
            let underscores: Vec<u8> = text
                .bytes()
                .map(|b| if b == b'_' { b' ' } else { b })
                .collect();
            decode_qp(&underscores)
        }
        _ => return None,
    };
    let used = 2 + charset.len() + 1 + encoding.len() + 1 + end + 2;
    Some((decode_charset(charset, &bytes), used))
}

/// `charset'lang'percent-encoded` (when `with_charset`), else just percent
/// decoding as UTF-8.
fn decode_2231(raw: &str, with_charset: bool) -> String {
    let (charset, text) = if with_charset {
        let mut it = raw.splitn(3, '\'');
        match (it.next(), it.next(), it.next()) {
            (Some(c), Some(_lang), Some(t)) => (c, t),
            _ => ("utf-8", raw),
        }
    } else {
        ("utf-8", raw)
    };
    let mut bytes = Vec::new();
    let raw = text.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 2 < raw.len()
            && let (Some(h), Some(l)) = (hex(raw[i + 1]), hex(raw[i + 2]))
        {
            bytes.push(h << 4 | l);
            i += 3;
            continue;
        }
        bytes.push(raw[i]);
        i += 1;
    }
    decode_charset(if charset.is_empty() { "utf-8" } else { charset }, &bytes)
}

fn unquote(s: &str) -> String {
    match s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(inner) => {
            let mut out = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        None => s.to_owned(),
    }
}

/// Split on `;` outside quotes.
fn split_params(raw: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    let mut escaped = false;
    for c in raw.chars() {
        let cur = out.last_mut().expect("never empty");
        if escaped {
            cur.push(c);
            escaped = false;
        } else if c == '\\' && quoted {
            cur.push(c);
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
            cur.push(c);
        } else if c == ';' && !quoted {
            out.push(String::new());
        } else {
            cur.push(c);
        }
    }
    out
}

/// Split an address list on commas outside quotes and angle brackets.
pub(crate) fn split_addresses(raw: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let (mut quoted, mut angle) = (false, false);
    for c in raw.chars() {
        let cur = out.last_mut().expect("never empty");
        match c {
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' if !quoted && !angle => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.retain(|a| !a.trim().is_empty());
    out
}

/// `"Name" <addr>`, `Name <addr>` or a bare `addr`.
pub fn parse_address(raw: &str) -> (Option<String>, String) {
    let raw = raw.trim();
    if let (Some(open), Some(close)) = (raw.rfind('<'), raw.rfind('>'))
        && open < close
    {
        let addr = raw[open + 1..close].trim().to_owned();
        let name = unquote(raw[..open].trim());
        let name = name.trim();
        return ((!name.is_empty()).then(|| name.to_owned()), addr);
    }
    (None, raw.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_words_join() {
        assert_eq!(
            decode_words("=?UTF-8?Q?Caf=C3=A9?= =?UTF-8?B?IG9w?= en"),
            "Café op en"
        );
        assert_eq!(decode_words("Plain subject"), "Plain subject");
    }

    #[test]
    fn qp_soft_breaks() {
        assert_eq!(decode_qp(b"a=3Db=\r\nc= \nd"), b"a=bcd");
    }

    #[test]
    fn rfc2231_filename() {
        let v = HeaderValue::parse("attachment; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf");
        assert_eq!(v.param("filename"), Some("résumé.pdf"));
        let v = HeaderValue::parse("attachment; filename*0=\"long \"; filename*1=\"name.pdf\"");
        assert_eq!(v.param("filename"), Some("long name.pdf"));
    }

    #[test]
    fn multipart_alternative_prefers_html() {
        let raw = b"Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nplain\r\n--b\r\nContent-Type: text/html; charset=windows-1252\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<p>caf=E9</p>\r\n--b--\r\n";
        let m = Message::parse(raw);
        assert_eq!(m.plain().as_deref(), Some("plain"));
        assert_eq!(m.html().as_deref(), Some("<p>café</p>"));
    }

    #[test]
    fn addresses() {
        assert_eq!(
            parse_address("\"New Delhi, CLO\" <x@y.gov>"),
            (Some("New Delhi, CLO".into()), "x@y.gov".into())
        );
        assert_eq!(split_addresses("\"A, B\" <a@b>, c@d").len(), 2);
    }
}
