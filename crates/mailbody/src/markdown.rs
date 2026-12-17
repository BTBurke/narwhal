//! Reader blocks to Markdown for the app's `TextView`.
//!
//! Runs of remote images become one fenced block with the info string
//! [`IMAGE_FENCE`] holding a JSON array of [`ImageBlock`]; the app renders
//! them as placeholders, so Markdown never triggers a network request. `cid:` images arrive here
//! already rewritten to `data:` URLs and render as real images.

use serde::{Deserialize, Serialize};

use crate::html::{Block, Image, Inline};

/// Info string of the fenced block that carries a remote image.
pub const IMAGE_FENCE: &str = "mail-image";

/// Info string of the fenced block that carries a table without a header
/// row (receipt lines, key and value pairs): a JSON array of rows of
/// [`TableCell`]. Markdown tables need a header, so these render natively.
pub const TABLE_FENCE: &str = "mail-table";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TableCell {
    pub text: String,
    pub bold: bool,
    /// The cell's first link, if it has one.
    pub link: Option<String>,
}

/// A blocked remote image, as the app's placeholder renderer reads it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageBlock {
    pub src: String,
    pub alt: String,
    pub link: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

pub fn to_markdown(blocks: &[Block]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut ix = 0;
    while ix < blocks.len() {
        if let Block::Image(img) = &blocks[ix]
            && !img.src.starts_with("data:")
        {
            let mut run = Vec::new();
            while let Some(Block::Image(img)) = blocks.get(ix) {
                if img.src.starts_with("data:") {
                    break;
                }
                run.push(img);
                ix += 1;
            }
            out.push(remote_images(&run));
            continue;
        }
        let md = block(&blocks[ix]);
        if !md.is_empty() {
            out.push(md);
        }
        ix += 1;
    }
    out.join("\n\n")
}

fn block(b: &Block) -> String {
    match b {
        Block::Heading(level, inlines) => {
            let text = inline(inlines, false);
            format!("{} {}", "#".repeat(usize::from(*level)), text)
        }
        Block::Paragraph(inlines) => inline(inlines, false),
        Block::Gap => String::new(),
        Block::List { start, items } => items
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let marker = match start {
                    Some(n) => format!("{}. ", *n as usize + ix),
                    None => "- ".to_owned(),
                };
                let pad = " ".repeat(marker.len());
                let body = to_markdown(item);
                let mut lines = body.lines();
                let first = lines.next().unwrap_or_default();
                let rest: Vec<String> = lines
                    .map(|l| {
                        if l.is_empty() {
                            String::new()
                        } else {
                            format!("{pad}{l}")
                        }
                    })
                    .collect();
                std::iter::once(format!("{marker}{first}"))
                    .chain(rest)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Quote(inner) => to_markdown(inner)
            .lines()
            .map(|l| {
                if l.is_empty() {
                    ">".to_owned()
                } else {
                    format!("> {l}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Image(img) => inline_image(img),
        Block::Pre(text) => {
            let fence = "`".repeat(longest_run(text, '`').max(2) + 1);
            format!("{fence}\n{text}\n{fence}")
        }
        Block::Rule => "---".to_owned(),
        Block::Table { header, rows } => table(*header, rows),
    }
}

/// A `data:` image (a resolved `cid:`), shown for real.
fn inline_image(img: &Image) -> String {
    let md = format!("![{}]({})", escape(&img.alt, false), img.src);
    match &img.link {
        Some(link) => format!("[{md}]({})", url(link)),
        None => md,
    }
}

fn remote_images(run: &[&Image]) -> String {
    let payload: Vec<ImageBlock> = run
        .iter()
        .map(|img| ImageBlock {
            src: img.src.clone(),
            alt: img.alt.clone(),
            link: img.link.as_deref().map(str::to_owned),
            width: img.width,
            height: img.height,
        })
        .collect();
    let json = serde_json::to_string(&payload).expect("plain data serializes");
    format!("```{IMAGE_FENCE}\n{json}\n```")
}

fn table(header: bool, rows: &[Vec<Vec<Inline>>]) -> String {
    let width = rows.first().map_or(0, Vec::len);
    let line = |cells: &[Vec<Inline>]| {
        let cells: Vec<String> = cells.iter().map(|c| inline(c, true)).collect();
        format!("| {} |", cells.join(" | "))
    };
    if !header {
        return plain_table(rows);
    }
    let mut out = vec![line(&rows[0])];
    out.push(format!("|{}", " --- |".repeat(width)));
    out.extend(rows[1..].iter().map(|r| line(r)));
    out.join("\n")
}

fn plain_table(rows: &[Vec<Vec<Inline>>]) -> String {
    let rows: Vec<Vec<TableCell>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| {
                    let mut text = String::new();
                    let mut bold = !cell.is_empty();
                    let mut link = None;
                    for i in cell {
                        if let Inline::Text {
                            text: t,
                            bold: b,
                            link: l,
                            ..
                        } = i
                        {
                            text.push_str(t);
                            bold &= *b || t.trim().is_empty();
                            if link.is_none() {
                                link = l.as_deref().map(str::to_owned);
                            }
                        }
                    }
                    TableCell { text, bold, link }
                })
                .collect()
        })
        .collect();
    let json = serde_json::to_string(&rows).expect("plain data serializes");
    format!("```{TABLE_FENCE}\n{json}\n```")
}

/// Inline Markdown for a run, grouping adjacent text with the same link and
/// emphasis.
fn inline(inlines: &[Inline], in_table: bool) -> String {
    let mut out = String::new();
    let mut ix = 0;
    while ix < inlines.len() {
        match &inlines[ix] {
            Inline::Break => {
                out.push_str(if in_table { " " } else { "\\\n" });
                ix += 1;
            }
            Inline::Image(img) => {
                out.push_str(&escape(&img.alt, in_table));
                ix += 1;
            }
            Inline::Text { link, .. } => {
                // A link's runs, with their own emphasis, as one link.
                let start = ix;
                while ix < inlines.len()
                    && matches!(&inlines[ix], Inline::Text { link: l, .. } if l == link)
                {
                    ix += 1;
                }
                let text = emphasis(&inlines[start..ix], in_table);
                match link {
                    Some(href) if !text.trim().is_empty() => {
                        let (lead, core, trail) = split_space(&text);
                        out.push_str(lead);
                        out.push_str(&format!("[{core}]({})", url(href)));
                        out.push_str(trail);
                    }
                    _ => out.push_str(&text),
                }
            }
        }
    }
    escape_line_starts(&out)
}

fn emphasis(runs: &[Inline], in_table: bool) -> String {
    let mut out = String::new();
    let mut ix = 0;
    while ix < runs.len() {
        let Inline::Text {
            bold, italic, code, ..
        } = &runs[ix]
        else {
            ix += 1;
            continue;
        };
        let (bold, italic, code) = (*bold, *italic, *code);
        let mut text = String::new();
        while let Some(Inline::Text {
            text: t,
            bold: b,
            italic: i,
            code: c,
            ..
        }) = runs.get(ix)
        {
            if *b != bold || *i != italic || *c != code {
                break;
            }
            text.push_str(t);
            ix += 1;
        }
        let escaped = if code && !text.trim().is_empty() {
            let (lead, core, trail) = split_space(&text);
            let ticks = "`".repeat(longest_run(core, '`') + 1);
            let pad = if core.starts_with('`') || core.ends_with('`') {
                " "
            } else {
                ""
            };
            let core = if in_table {
                core.replace('|', "\\|")
            } else {
                core.to_owned()
            };
            format!("{lead}{ticks}{pad}{core}{pad}{ticks}{trail}")
        } else {
            escape(&text, in_table)
        };
        let marker = match (bold, italic) {
            (true, true) => "***",
            (true, false) => "**",
            (false, true) => "*",
            (false, false) => "",
        };
        if marker.is_empty() || escaped.trim().is_empty() {
            out.push_str(&escaped);
        } else {
            let (lead, core, trail) = split_space(&escaped);
            out.push_str(&format!("{lead}{marker}{core}{marker}{trail}"));
        }
    }
    out
}

fn split_space(s: &str) -> (&str, &str, &str) {
    let core_start = s.len() - s.trim_start().len();
    let core_end = s.trim_end().len();
    (&s[..core_start], &s[core_start..core_end], &s[core_end..])
}

/// Plain text as Markdown: blank lines separate paragraphs, line breaks
/// stay line breaks, and nothing in the text is read as syntax.
pub fn plain_to_markdown(text: &str) -> String {
    text.replace("\r\n", "\n")
        .split("\n\n")
        .map(|para| {
            let lines: Vec<String> = para
                .lines()
                .map(|l| escape_line_starts(&escape(l.trim_end(), false)))
                .collect();
            lines.join("\\\n")
        })
        .filter(|p| !p.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Escape Markdown punctuation in text.
fn escape(text: &str, in_table: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '`'
                | '*'
                | '_'
                | '['
                | ']'
                | '<'
                | '>'
                | '#'
                | '~'
                | '&'
                | '!'
                | '{'
                | '}'
                | '$'
        ) || (in_table && c == '|')
        {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Text at the start of a line that Markdown would read as a list item,
/// heading underline or block quote.
fn escape_line_starts(md: &str) -> String {
    md.split('\n')
        .map(|line| {
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            let rest = &line[digits..];
            if digits > 0 && digits < 10 && (rest.starts_with(". ") || rest.starts_with(") ")) {
                format!("{}\\{}", &line[..digits], rest)
            } else if line.starts_with(['-', '+', '=', '|']) || (line.starts_with("    ")) {
                format!("\\{}", line.trim_start())
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A link destination Markdown accepts without angle brackets.
pub(crate) fn url(href: &str) -> String {
    let mut out = String::with_capacity(href.len());
    for c in href.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\n' | '\r' | '\t' => {}
            c => out.push(c),
        }
    }
    out
}

fn longest_run(text: &str, ch: char) -> usize {
    let (mut best, mut cur) = (0, 0);
    for c in text.chars() {
        if c == ch {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::to_blocks;

    fn md(html: &str) -> String {
        to_markdown(&to_blocks(html))
    }

    #[test]
    fn links_and_emphasis() {
        assert_eq!(
            md(r#"<p>Read <a href="https://x.com/a b"><b>the post</b> now</a>.</p>"#),
            "Read [**the post** now](https://x.com/a%20b)."
        );
    }

    #[test]
    fn escapes() {
        assert_eq!(md("<p>- 1. *not* a list</p>"), "\\- 1. \\*not\\* a list");
        assert_eq!(md("<p>2026. A year</p>"), "2026\\. A year");
    }

    #[test]
    fn lists_and_breaks() {
        assert_eq!(
            md("<ul><li>One<br>two</li><li>Three</li></ul>"),
            "- One\\\n  two\n- Three"
        );
    }

    #[test]
    fn code_and_start() {
        assert_eq!(md("<p>Use <code>go vet</code> now</p>"), "Use `go vet` now");
        assert_eq!(
            md(r#"<ol start="3"><li>a</li><li>b</li></ol>"#),
            "3. a\n4. b"
        );
    }

    #[test]
    fn image_runs_group_and_icons_become_words() {
        let out = md(
            r#"<p><img src="https://x/a.png" width="600"></p><p><img src="https://x/b.png" width="600"></p>
            <p><a href="https://fb"><img src="https://x/f.png" alt="Facebook" width="20" height="20"></a></p>"#,
        );
        assert_eq!(out.matches("```mail-image").count(), 1, "{out}");
        assert!(out.ends_with("[Facebook](https://fb)"), "{out}");
    }

    #[test]
    fn receipt_rows_merge() {
        let out = md(
            "<table><tr><td>Total</td><td>₹220</td></tr></table><div></div><table><tr><td>Fee</td><td>₹2</td></tr></table>",
        );
        assert!(
            out.starts_with("```mail-table\n[[{\"text\":\"Total\""),
            "{out}"
        );
        assert!(out.contains("\"Fee\""), "{out}");
    }

    #[test]
    fn plain_text() {
        assert_eq!(
            plain_to_markdown("Hi *all*\r\n- not a list\r\n\r\nBye"),
            "Hi \\*all\\*\\\n\\- not a list\n\nBye"
        );
    }

    #[test]
    fn remote_image_fence() {
        let out = md(r#"<img src="https://x/a.png" alt="Hero" width="600">"#);
        assert!(out.starts_with("```mail-image\n[{"), "{out}");
        assert!(out.contains("\"width\":600"));
    }
}
