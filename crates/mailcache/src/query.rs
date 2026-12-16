//! The search query language: free text, phrases, field operators and filters.
//!
//! The parser has no SQLite in it: it turns the typed query into a [`Query`]
//! that callers hand to [`crate::Cache::search`]. Unknown `foo:bar` operators
//! are plain text terms, never errors; a malformed date is ignored and
//! reported in [`ParsedQuery::warnings`].

use std::fmt;

/// A message field a text term can be restricted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextField {
    /// From name and address.
    From,
    /// To and Cc names and addresses.
    To,
    /// Subject line.
    Subject,
}

/// One word, phrase or field term.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextTerm {
    pub text: String,
    pub field: Option<TextField>,
    /// Exclude matches (`-term`).
    pub negated: bool,
    /// A quoted phrase (matches adjacent tokens in order).
    pub phrase: bool,
    /// A prefix match: the last bare term as the user types.
    pub prefix: bool,
}

/// Filters that are applied alongside the full-text terms.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filters {
    pub has_attachment: bool,
    /// `in:` folder paths (names or roles), all of which the message must be
    /// in.
    pub folders: Vec<String>,
    pub is_unread: bool,
    pub is_read: bool,
    pub is_flagged: bool,
    /// `before:YYYY-MM-DD`: messages dated strictly before this day.
    pub before: Option<String>,
    /// `after:YYYY-MM-DD`: messages dated strictly after this day.
    pub after: Option<String>,
    /// Folders (names or roles) to leave out. Never parsed: the caller sets
    /// it, as the app does with Spam and Trash when the query has no `in:`.
    pub exclude_folders: Vec<String>,
}

/// A parsed search query.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    pub terms: Vec<TextTerm>,
    pub filters: Filters,
}

impl Query {
    /// Parse user input into a typed query plus any warnings.
    pub fn parse(input: &str) -> ParsedQuery {
        parse_query(input)
    }
}

/// A warning the UI can show about a query. The query still runs; the
/// offending piece is ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryWarning {
    /// A `before:`/`after:` value that is not a valid `YYYY-MM-DD` date.
    BadDate { operator: String, value: String },
}

impl fmt::Display for QueryWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueryWarning::BadDate { operator, value } => {
                write!(f, "{operator}:{value} is not a YYYY-MM-DD date; ignored")
            }
        }
    }
}

/// The result of parsing: the query and any non-fatal warnings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedQuery {
    pub query: Query,
    pub warnings: Vec<QueryWarning>,
}

/// Parse user input into a typed query plus warnings.
pub fn parse_query(input: &str) -> ParsedQuery {
    Parser {
        chars: input.chars().collect(),
        pos: 0,
        query: Query::default(),
        warnings: Vec::new(),
    }
    .run()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    From,
    To,
    Subject,
    Has,
    In,
    Is,
    Before,
    After,
}

impl Operator {
    fn parse(name: &str) -> Option<Operator> {
        match name.to_ascii_lowercase().as_str() {
            "from" => Some(Operator::From),
            "to" => Some(Operator::To),
            "subject" => Some(Operator::Subject),
            "has" => Some(Operator::Has),
            "in" => Some(Operator::In),
            "is" => Some(Operator::Is),
            "before" => Some(Operator::Before),
            "after" => Some(Operator::After),
            _ => None,
        }
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    query: Query,
    warnings: Vec<QueryWarning>,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn finish(mut self) -> ParsedQuery {
        // Search as the user types: the last bare text term is a prefix.
        if let Some(last) = self.query.terms.last_mut()
            && !last.phrase
        {
            last.prefix = true;
        }
        ParsedQuery {
            query: self.query,
            warnings: self.warnings,
        }
    }

    fn parse_quoted(&mut self) -> String {
        if self.peek() == Some('"') {
            self.next();
        }
        let mut out = String::new();
        while let Some(ch) = self.next() {
            match ch {
                '\\' => {
                    if let Some(next) = self.next() {
                        out.push(next);
                    }
                }
                '"' => {
                    if self.peek() == Some('"') {
                        self.next();
                        out.push('"');
                    } else {
                        break;
                    }
                }
                _ => out.push(ch),
            }
        }
        out
    }

    fn push_term(&mut self, text: String, field: Option<TextField>, negated: bool, phrase: bool) {
        if text.is_empty() {
            return;
        }
        self.query.terms.push(TextTerm {
            text,
            field,
            negated,
            phrase,
            prefix: false,
        });
    }

    fn process_bare(&mut self, word: String, negated: bool) {
        if let Some((name, value)) = word.split_once(':')
            && let Some(op) = Operator::parse(name)
        {
            if value.is_empty() {
                // `from:` while typing: not a term yet.
                return;
            }
            if self.apply_operator(op, value.to_owned(), negated, false) {
                return;
            }
        }
        self.push_term(word, None, negated, false);
    }

    fn apply_operator(&mut self, op: Operator, value: String, negated: bool, quoted: bool) -> bool {
        match op {
            Operator::From | Operator::To | Operator::Subject => {
                let field = match op {
                    Operator::From => TextField::From,
                    Operator::To => TextField::To,
                    Operator::Subject => TextField::Subject,
                    _ => unreachable!(),
                };
                self.push_term(value, Some(field), negated, quoted);
                true
            }
            // Negated filters are not part of the language: keep the token as
            // plain text rather than silently applying it the other way.
            _ if negated => false,
            Operator::Has => {
                if value.eq_ignore_ascii_case("attachment")
                    || value.eq_ignore_ascii_case("attachments")
                {
                    self.query.filters.has_attachment = true;
                    true
                } else {
                    // Not an operator value we know: a plain term.
                    false
                }
            }
            Operator::In => {
                let folder = value.trim().trim_matches('/').to_owned();
                if !folder.is_empty() {
                    self.query.filters.folders.push(folder);
                }
                true
            }
            Operator::Is => match value.to_ascii_lowercase().as_str() {
                "unread" => {
                    self.query.filters.is_unread = true;
                    true
                }
                "read" => {
                    self.query.filters.is_read = true;
                    true
                }
                "flagged" | "starred" => {
                    self.query.filters.is_flagged = true;
                    true
                }
                _ => false,
            },
            Operator::Before | Operator::After => {
                let op_name = if matches!(op, Operator::Before) {
                    "before"
                } else {
                    "after"
                };
                if is_valid_date(&value) {
                    if matches!(op, Operator::Before) {
                        self.query.filters.before = Some(value);
                    } else {
                        self.query.filters.after = Some(value);
                    }
                } else {
                    self.warnings.push(QueryWarning::BadDate {
                        operator: op_name.to_owned(),
                        value,
                    });
                }
                true
            }
        }
    }
}

impl Parser {
    fn run(mut self) -> ParsedQuery {
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.next();
            }
            let Some(ch) = self.peek() else {
                break;
            };
            let mut negated = false;
            if ch == '-' {
                let next = self.chars.get(self.pos + 1).copied();
                if next.is_some_and(|c| !c.is_whitespace()) {
                    self.next();
                    negated = true;
                }
            }
            match self.peek() {
                None => break,
                Some('"') => {
                    let text = self.parse_quoted();
                    self.push_term(text, None, negated, true);
                }
                Some(_) => {
                    let mut word = String::new();
                    let mut operator_value = None;
                    while let Some(ch) = self.peek() {
                        if ch.is_whitespace() {
                            break;
                        }
                        if ch == '"'
                            && word.ends_with(':')
                            && Operator::parse(&word[..word.len() - 1]).is_some()
                        {
                            let name = word[..word.len() - 1].to_owned();
                            let value = self.parse_quoted();
                            operator_value = Some((name, value));
                            break;
                        }
                        word.push(ch);
                        self.next();
                    }
                    if let Some((name, value)) = operator_value {
                        if let Some(op) = Operator::parse(&name)
                            && !value.is_empty()
                        {
                            let whole = format!("{name}:{value}");
                            if !self.apply_operator(op, value, negated, true) {
                                self.push_term(whole, None, negated, true);
                            }
                        }
                    } else if !word.is_empty() {
                        self.process_bare(word, negated);
                    }
                }
            }
        }
        self.finish()
    }
}

fn is_valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let year: u32 = value[0..4].parse().unwrap_or(0);
    let month: u32 = value[5..7].parse().unwrap_or(0);
    let day: u32 = value[8..10].parse().unwrap_or(0);
    if year == 0 || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    day <= days
}
