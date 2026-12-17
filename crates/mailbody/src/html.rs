//! HTML mail to reader blocks.
//!
//! Marketing and newsletter mail is built from nested layout tables with
//! inline styles. We keep the content (text, links, emphasis, images, lists,
//! quotes, real data tables) and throw away the layout: every table cell
//! becomes a block boundary, so a two-column grid reads top to bottom.

use std::rc::Rc;

use html5ever::tendril::TendrilSink as _;
use markup5ever_rcdom::{Handle, NodeData, RcDom};

/// Inline content of a paragraph, heading or table cell.
#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text {
        text: String,
        bold: bool,
        italic: bool,
        code: bool,
        link: Option<Rc<str>>,
        /// Font size in px from inline styles, when set.
        size: Option<f32>,
    },
    Break,
    Image(Image),
}

impl Inline {
    fn plain(text: impl Into<String>, link: Option<Rc<str>>) -> Self {
        Inline::Text {
            text: text.into(),
            bold: false,
            italic: false,
            code: false,
            link,
            size: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub src: String,
    pub alt: String,
    pub link: Option<Rc<str>>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading(u8, Vec<Inline>),
    Paragraph(Vec<Inline>),
    /// The sender left space between the paragraphs on either side: paragraph
    /// margins or a blank line. Only [`group_short_lines`] reads it.
    Gap,
    List {
        /// The first number of an ordered list.
        start: Option<u32>,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Image(Image),
    Pre(String),
    Rule,
    Table {
        header: bool,
        rows: Vec<Vec<Vec<Inline>>>,
    },
}

/// Parse and convert a whole HTML document.
pub fn to_blocks(html: &str) -> Vec<Block> {
    let dom = html5ever::parse_document(RcDom::default(), Default::default()).one(html);
    let mut conv = Converter::default();
    let mut out = Vec::new();
    conv.walk(&dom.document, &Ctx::default(), &mut out);
    conv.flush(&mut out);
    tidy(&mut out);
    out
}

#[derive(Clone, Default)]
struct Ctx {
    bold: bool,
    italic: bool,
    code: bool,
    link: Option<Rc<str>>,
    size: Option<f32>,
    heading: Option<u8>,
}

#[derive(Default)]
struct Converter {
    para: Vec<Inline>,
    heading: Option<u8>,
    /// Space was left since the last block.
    gap: bool,
}

fn tag(node: &Handle) -> Option<&str> {
    match &node.data {
        NodeData::Element { name, .. } => Some(&name.local),
        _ => None,
    }
}

fn attr(node: &Handle, name: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else {
        return None;
    };
    attrs
        .borrow()
        .iter()
        .find(|a| &*a.name.local == name)
        .map(|a| a.value.to_string())
}

/// Inline `style` declarations, names and values lowercased and trimmed.
fn css(node: &Handle) -> Vec<(String, String)> {
    attr(node, "style")
        .map(|s| {
            s.split(';')
                .filter_map(|d| d.split_once(':'))
                .map(|(n, v)| {
                    (
                        n.trim().to_ascii_lowercase(),
                        v.trim()
                            .trim_end_matches("!important")
                            .trim()
                            .to_ascii_lowercase(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn css_get<'a>(decls: &'a [(String, String)], name: &str) -> Option<&'a str> {
    // The last declaration wins.
    decls
        .iter()
        .rev()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// A CSS length in px; `pt` converted, percentages and `auto` ignored.
fn css_px(value: &str) -> Option<f32> {
    let v = value.trim();
    if let Some(n) = v.strip_suffix("px") {
        return n.trim().parse().ok();
    }
    if let Some(n) = v.strip_suffix("pt") {
        return n.trim().parse::<f32>().ok().map(|p| p * 4. / 3.);
    }
    if let Some(n) = v.strip_suffix("em").or_else(|| v.strip_suffix("rem")) {
        return n.trim().parse::<f32>().ok().map(|e| e * 16.);
    }
    v.parse().ok()
}

fn dimension(node: &Handle, decls: &[(String, String)], name: &str) -> Option<u32> {
    css_get(decls, name)
        .and_then(css_px)
        .or_else(|| attr(node, name).and_then(|a| css_px(&a)))
        .map(|v| v.round().max(0.) as u32)
}

/// Content a sender hides from desktop clients: preheaders, mobile-only
/// copies and tracking elements.
fn hidden(node: &Handle, decls: &[(String, String)]) -> bool {
    if attr(node, "hidden").is_some() {
        return true;
    }
    if attr(node, "class").is_some_and(|c| c.to_ascii_lowercase().contains("preheader")) {
        return true;
    }
    let is = |name: &str, f: &dyn Fn(&str) -> bool| css_get(decls, name).is_some_and(f);
    is("display", &|v| v == "none")
        || is("visibility", &|v| v == "hidden")
        || is("mso-hide", &|v| v == "all")
        || is("opacity", &|v| v.parse::<f32>().is_ok_and(|o| o == 0.))
        || (is("max-height", &|v| css_px(v) == Some(0.)) && is("overflow", &|v| v == "hidden"))
}

const SKIP: &[&str] = &[
    "head", "script", "style", "title", "meta", "link", "noscript", "template", "form", "input",
    "select", "textarea", "option", "iframe", "object", "embed", "svg", "math", "video", "audio",
    "canvas", "map", "button",
];

const BLOCK: &[&str] = &[
    "address",
    "article",
    "aside",
    "center",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "header",
    "main",
    "nav",
    "p",
    "section",
    "table",
    "tbody",
    "thead",
    "tfoot",
    "tr",
    "td",
    "th",
    "caption",
    "body",
    "html",
];

/// Characters senders use to pad preheaders or that never render.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{034f}' | '\u{00ad}' | '\u{180e}'
    )
}

impl Converter {
    fn walk(&mut self, node: &Handle, ctx: &Ctx, out: &mut Vec<Block>) {
        match &node.data {
            NodeData::Document => self.children(node, ctx, out),
            NodeData::Text { contents } => {
                let text: String = contents
                    .borrow()
                    .chars()
                    .filter(|c| !invisible(*c))
                    .collect();
                if !text.is_empty() {
                    self.heading = self.heading.or(ctx.heading);
                    self.para.push(Inline::Text {
                        text,
                        bold: ctx.bold,
                        italic: ctx.italic,
                        code: ctx.code,
                        link: ctx.link.clone(),
                        size: ctx.size,
                    });
                }
            }
            NodeData::Element { .. } => self.element(node, ctx, out),
            _ => {}
        }
    }

    fn children(&mut self, node: &Handle, ctx: &Ctx, out: &mut Vec<Block>) {
        for child in node.children.borrow().iter() {
            self.walk(child, ctx, out);
        }
    }

    fn element(&mut self, node: &Handle, ctx: &Ctx, out: &mut Vec<Block>) {
        let name = tag(node).unwrap_or_default().to_owned();
        if SKIP.contains(&name.as_str()) {
            return;
        }
        let decls = css(node);
        if hidden(node, &decls) {
            return;
        }
        let mut ctx = ctx.clone();
        if matches!(name.as_str(), "b" | "strong")
            || css_get(&decls, "font-weight").is_some_and(|w| {
                w == "bold" || w == "bolder" || w.parse::<u32>().is_ok_and(|n| n >= 600)
            })
        {
            ctx.bold = true;
        }
        if css_get(&decls, "font-weight").is_some_and(|w| {
            w == "normal" || w == "lighter" || w.parse::<u32>().is_ok_and(|n| n < 600)
        }) && !matches!(name.as_str(), "b" | "strong")
        {
            ctx.bold = false;
        }
        if matches!(name.as_str(), "i" | "em" | "cite")
            || css_get(&decls, "font-style") == Some("italic")
        {
            ctx.italic = true;
        }
        if matches!(name.as_str(), "code" | "tt" | "kbd" | "samp") {
            ctx.code = true;
        }
        if let Some(size) = css_get(&decls, "font-size").and_then(css_px) {
            ctx.size = Some(size);
        }

        match name.as_str() {
            "br" => self.para.push(Inline::Break),
            "hr" => {
                self.flush(out);
                out.push(Block::Rule);
            }
            "img" => {
                if let Some(image) = image(node, &decls, &ctx) {
                    self.para.push(Inline::Image(image));
                }
            }
            "a" => {
                if let Some(href) = attr(node, "href").map(|h| h.trim().to_owned())
                    && usable_link(&href)
                {
                    ctx.link = Some(href.into());
                }
                self.children(node, &ctx, out);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush(out);
                let level = name[1..].parse::<u8>().unwrap_or(3).min(3);
                ctx.heading = Some(level);
                self.children(node, &ctx, out);
                self.flush(out);
            }
            "ul" | "ol" => {
                self.flush(out);
                let mut items = Vec::new();
                for child in node.children.borrow().iter() {
                    let mut item = Vec::new();
                    let mut inner = Converter::default();
                    inner.walk(child, &ctx, &mut item);
                    inner.flush(&mut item);
                    if !item.is_empty() {
                        items.push(item);
                    }
                }
                if !items.is_empty() {
                    let start = (name == "ol").then(|| {
                        attr(node, "start")
                            .and_then(|s| s.trim().parse().ok())
                            .unwrap_or(1)
                    });
                    out.push(Block::List { start, items });
                }
            }
            "blockquote" => {
                self.flush(out);
                let mut inner = Converter::default();
                let mut quoted = Vec::new();
                inner.children(node, &ctx, &mut quoted);
                inner.flush(&mut quoted);
                if !quoted.is_empty() {
                    out.push(Block::Quote(quoted));
                }
            }
            "pre" => {
                self.flush(out);
                let text = text_content(node);
                let text = text.trim_matches('\n');
                if !text.trim().is_empty() {
                    out.push(Block::Pre(text.to_owned()));
                }
            }
            "table" if is_data_table(node) => {
                self.flush(out);
                out.extend(data_table(node, &ctx));
            }
            _ if BLOCK.contains(&name.as_str()) => {
                self.flush(out);
                let spaced = name == "p" && has_margins(node, &decls);
                self.gap |= spaced;
                self.children(node, &ctx, out);
                // `<p>&nbsp;</p>`, as Outlook writes a blank line. A table
                // cell holding one is only padding.
                let blank = matches!(name.as_str(), "p" | "div") && blank_line(&self.para);
                self.flush(out);
                self.gap |= spaced || blank;
            }
            _ => self.children(node, &ctx, out),
        }
    }

    /// End the paragraph being collected, if it has any content.
    fn flush(&mut self, out: &mut Vec<Block>) {
        let para = std::mem::take(&mut self.para);
        let broken = para.contains(&Inline::Break);
        let inlines = normalize(para);
        let heading = self.heading.take();
        // Line breaks with no text are a blank line: `<div><br></div>`.
        self.gap |= broken && inlines.is_empty();
        // Icons (social links, arrows, bullets) say what they are in their
        // alt text; with images blocked, the words are better than a box.
        let inlines: Vec<Inline> = inlines
            .into_iter()
            .filter_map(|i| match i {
                Inline::Image(img) if img.is_icon() => {
                    let alt = icon_text(&img.alt)?;
                    Some(Inline::plain(format!(" {alt} "), img.link))
                }
                other => Some(other),
            })
            .collect();
        let inlines = normalize(inlines);
        if inlines.is_empty() {
            return;
        }
        // A paragraph of nothing but images (a hero, a banner, a product
        // grid row) becomes image blocks.
        if inlines
            .iter()
            .all(|i| matches!(i, Inline::Image(_) | Inline::Break))
        {
            out.extend(inlines.into_iter().filter_map(|i| match i {
                Inline::Image(img) => Some(Block::Image(img)),
                _ => None,
            }));
            return;
        }
        // Images inside running text stand in for words (social icons,
        // logos next to a name): keep their alt text.
        let inlines = normalize(
            inlines
                .into_iter()
                .filter_map(|i| match i {
                    Inline::Image(img) => {
                        icon_text(&img.alt).map(|alt| Inline::plain(format!(" {alt} "), img.link))
                    }
                    other => Some(other),
                })
                .collect(),
        );
        if inlines.is_empty() {
            return;
        }
        let level = heading.or_else(|| styled_heading(&inlines));
        let gap = std::mem::take(&mut self.gap);
        if gap && level.is_none() && matches!(out.last(), Some(Block::Paragraph(_))) {
            out.push(Block::Gap);
        }
        out.push(match level {
            Some(level) => Block::Heading(
                level,
                inlines
                    .into_iter()
                    .map(|i| match i {
                        Inline::Break => Inline::plain(" ", None),
                        // The heading style carries the weight.
                        Inline::Text {
                            text,
                            italic,
                            code,
                            link,
                            ..
                        } => Inline::Text {
                            text,
                            bold: false,
                            italic,
                            code,
                            link,
                            size: None,
                        },
                        other => other,
                    })
                    .collect(),
            ),
            None => Block::Paragraph(inlines),
        });
    }
}

/// Short, large text set as a paragraph is a heading in all but name.
fn styled_heading(inlines: &[Inline]) -> Option<u8> {
    let mut chars = 0;
    let mut min_size = f32::MAX;
    let mut all_bold = true;
    for i in inlines {
        if let Inline::Text {
            text, size, bold, ..
        } = i
        {
            if text.trim().is_empty() {
                continue;
            }
            chars += text.chars().count();
            min_size = min_size.min(size.unwrap_or(0.));
            all_bold &= *bold;
        }
    }
    if chars == 0 || chars > 120 {
        return None;
    }
    if min_size >= 24. {
        Some(2)
    } else if min_size >= 18. && all_bold {
        Some(3)
    } else {
        None
    }
}

/// Collapse whitespace HTML-style across runs, drop empty runs, and trim
/// at the edges and around line breaks.
/// Whether a `<p>` is set apart from its neighbours. Mail often zeroes the
/// margins, and Outlook does for its `MsoNormal` class in a stylesheet we
/// don't read: those paragraphs are single lines.
fn has_margins(p: &Handle, decls: &[(String, String)]) -> bool {
    let (mut top, mut bottom) = (true, true);
    if attr(p, "class").is_some_and(|c| c.split_whitespace().any(|c| c.starts_with("Mso"))) {
        (top, bottom) = (false, false);
    }
    let space = |v: &str| css_px(v).is_none_or(|px| px > 0.);
    for (name, value) in decls {
        match name.as_str() {
            "margin" => {
                let sides: Vec<&str> = value.split_whitespace().collect();
                if let Some(first) = sides.first() {
                    top = space(first);
                    bottom = space(sides.get(2).unwrap_or(first));
                }
            }
            "margin-top" => top = space(value),
            "margin-bottom" => bottom = space(value),
            _ => {}
        }
    }
    top || bottom
}

/// Nothing but a no-break space, which holds an empty line open.
fn blank_line(para: &[Inline]) -> bool {
    let mut held = false;
    for i in para {
        match i {
            Inline::Text { text, .. } if text.trim().is_empty() => {
                held |= text.contains('\u{a0}');
            }
            Inline::Break => {}
            _ => return false,
        }
    }
    held
}

fn normalize(inlines: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::new();
    // True when the last thing emitted ends in a space (or is the start).
    let mut space_before = true;
    for inline in inlines {
        match inline {
            Inline::Text {
                text,
                bold,
                italic,
                code,
                link,
                size,
            } => {
                let mut collapsed = String::with_capacity(text.len());
                for c in text.chars() {
                    if c.is_whitespace() {
                        if !space_before {
                            collapsed.push(' ');
                            space_before = true;
                        }
                    } else {
                        collapsed.push(c);
                        space_before = false;
                    }
                }
                if !collapsed.is_empty() {
                    out.push(Inline::Text {
                        text: collapsed,
                        bold,
                        italic,
                        code,
                        link,
                        size,
                    });
                }
            }
            Inline::Break => {
                trim_end(&mut out);
                // Collapse runs of breaks to at most two (one blank line).
                let trailing = out
                    .iter()
                    .rev()
                    .take_while(|i| **i == Inline::Break)
                    .count();
                if !out.is_empty() && trailing < 2 {
                    out.push(Inline::Break);
                }
                space_before = true;
            }
            image @ Inline::Image(_) => {
                out.push(image);
                space_before = false;
            }
        }
    }
    trim_end(&mut out);
    while out.last() == Some(&Inline::Break) {
        out.pop();
        trim_end(&mut out);
    }
    out
}

fn trim_end(out: &mut Vec<Inline>) {
    while let Some(Inline::Text { text, .. }) = out.last_mut() {
        let trimmed = text.trim_end().len();
        text.truncate(trimmed);
        if text.is_empty() {
            out.pop();
        } else {
            break;
        }
    }
}

impl Image {
    /// Small enough to be an icon rather than content.
    fn is_icon(&self) -> bool {
        match (self.width, self.height) {
            (Some(w), Some(h)) => w <= 48 && h <= 48,
            (Some(s), None) | (None, Some(s)) => s <= 32,
            (None, None) => false,
        }
    }
}

/// What an icon's alt text should read as, if anything.
fn icon_text(alt: &str) -> Option<&str> {
    let alt = alt.trim();
    match alt.to_lowercase().as_str() {
        "" | "icon" | "image" | "img" | "spacer" | "pixel" | "bullet" | "logo" => None,
        "arrow" | "right arrow" | "arrow right" | "arrow-right" => Some("→"),
        _ => Some(alt),
    }
}

fn usable_link(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    !href.is_empty()
        && !href.starts_with('#')
        && !lower.starts_with("javascript:")
        && !lower.starts_with("data:")
}

fn image(node: &Handle, decls: &[(String, String)], ctx: &Ctx) -> Option<Image> {
    let src = attr(node, "src")?.trim().to_owned();
    if src.is_empty() {
        return None;
    }
    let width = dimension(node, decls, "width");
    let height = dimension(node, decls, "height");
    let alt = attr(node, "alt")
        .unwrap_or_default()
        .chars()
        .filter(|c| !invisible(*c))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // Tracking pixels and spacer images.
    if width.is_some_and(|w| w <= 3) || height.is_some_and(|h| h <= 3) {
        return None;
    }
    if alt.is_empty() && (width.is_some_and(|w| w <= 24) || height.is_some_and(|h| h <= 24)) {
        return None;
    }
    Some(Image {
        src,
        alt,
        link: ctx.link.clone(),
        width,
        height,
    })
}

fn text_content(node: &Handle) -> String {
    let mut s = String::new();
    fn go(node: &Handle, s: &mut String) {
        match &node.data {
            NodeData::Text { contents } => s.push_str(&contents.borrow()),
            NodeData::Element { name, .. } if &*name.local == "br" => s.push('\n'),
            _ => {
                for c in node.children.borrow().iter() {
                    go(c, s);
                }
            }
        }
    }
    go(node, &mut s);
    s
}

/// The rows of a table, looking through `thead`/`tbody`/`tfoot` but not
/// into nested tables.
fn rows(table: &Handle) -> Vec<Handle> {
    let mut out = Vec::new();
    for child in table.children.borrow().iter() {
        match tag(child) {
            Some("tr") => out.push(child.clone()),
            Some("thead" | "tbody" | "tfoot") => {
                for row in child.children.borrow().iter() {
                    if tag(row) == Some("tr") {
                        out.push(row.clone());
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn cells(row: &Handle) -> Vec<Handle> {
    row.children
        .borrow()
        .iter()
        .filter(|c| matches!(tag(c), Some("td" | "th")))
        .filter(|c| !hidden(c, &css(c)))
        .cloned()
        .collect()
}

/// Whether a subtree contains an element with one of these tags.
fn contains(node: &Handle, tags: &[&str]) -> bool {
    node.children
        .borrow()
        .iter()
        .any(|c| tag(c).is_some_and(|t| tags.contains(&t)) || contains(c, tags))
}

/// A table that holds data (a receipt, an order, a schedule) rather than
/// laying out the page.
fn is_data_table(table: &Handle) -> bool {
    if contains(
        table,
        &["table", "img", "p", "div", "ul", "ol", "h1", "h2", "h3"],
    ) {
        return false;
    }
    let rows = rows(table);
    let short = |c: &Handle| text_content(c).split_whitespace().count() <= 12;
    // A lone "Total | ₹220.18" row: two short cells, not just links (a
    // nav bar).
    if rows.len() == 1 {
        let cells: Vec<Handle> = cells(&rows[0])
            .into_iter()
            .filter(|c| !text_content(c).trim().is_empty())
            .collect();
        return cells.len() == 2
            && cells.iter().all(short)
            && !cells.iter().all(|c| contains(c, &["a"]));
    }
    if rows.is_empty() {
        return false;
    }
    let widths: Vec<usize> = rows.iter().map(|r| cells(r).len()).collect();
    let max = widths.iter().copied().max().unwrap_or(0);
    if max < 2 {
        return false;
    }
    if rows
        .iter()
        .any(|r| cells(r).iter().any(|c| tag(c) == Some("th")))
    {
        return true;
    }
    // Several rows with the same number of short cells.
    let full = widths.iter().filter(|&&w| w == max).count();
    full >= 2 && rows.iter().all(|r| cells(r).iter().all(short))
}

fn data_table(table: &Handle, ctx: &Ctx) -> Vec<Block> {
    let rows = rows(table);
    let header = rows.first().is_some_and(|r| {
        let cells = cells(r);
        !cells.is_empty() && cells.iter().all(|c| tag(c) == Some("th"))
    });
    let mut out: Vec<Vec<Vec<Inline>>> = Vec::new();
    for row in &rows {
        let mut cells_out = Vec::new();
        for cell in cells(row) {
            let mut conv = Converter::default();
            let mut blocks = Vec::new();
            let mut ctx = ctx.clone();
            if tag(&cell) == Some("th") {
                ctx.bold = true;
            }
            conv.children(&cell, &ctx, &mut blocks);
            // Whatever the cell held, it reads as one line.
            let inlines = normalize(
                conv.para
                    .into_iter()
                    .filter_map(|i| match i {
                        Inline::Break => Some(Inline::plain(" ", None)),
                        Inline::Image(img) => {
                            icon_text(&img.alt).map(|alt| Inline::plain(alt, img.link))
                        }
                        other => Some(other),
                    })
                    .collect(),
            );
            cells_out.push(inlines);
        }
        if cells_out.iter().any(|c| !c.is_empty()) {
            out.push(cells_out);
        }
    }
    let width = out.iter().map(Vec::len).max().unwrap_or(0);
    if out.is_empty() || width == 0 {
        return Vec::new();
    }
    for row in &mut out {
        row.resize(width, Vec::new());
    }
    // Columns that are empty in every row are spacing.
    let keep: Vec<bool> = (0..width)
        .map(|col| out.iter().any(|row| !row[col].is_empty()))
        .collect();
    for row in &mut out {
        let mut col = 0;
        row.retain(|_| {
            col += 1;
            keep[col - 1]
        });
    }
    // One column left: it was spacing around text, not a table.
    if keep.iter().filter(|k| **k).count() < 2 {
        return out
            .into_iter()
            .flatten()
            .filter(|c| !c.is_empty())
            .map(Block::Paragraph)
            .collect();
    }
    vec![Block::Table { header, rows: out }]
}

/// Tidy the converted document: merge receipt rows that were separate
/// tables, drop repeated images and rules at the edges.
/// Longest paragraph, in characters, that still counts as one short line.
const SHORT_LINE: usize = 60;

fn short_line(inlines: &[Inline]) -> bool {
    let mut chars = 0;
    for i in inlines {
        match i {
            Inline::Text { text, .. } => chars += text.chars().count(),
            Inline::Break | Inline::Image(_) => return false,
        }
    }
    chars <= SHORT_LINE
}

/// Runs of short one-line paragraphs with no space between them (a list of
/// social links, a date over a time, a label over its value) read as one
/// group: join them into one paragraph with line breaks instead of a blank
/// line between each. Paragraphs the sender set apart stay apart. Takes the
/// [`Block::Gap`]s out.
pub fn group_short_lines(blocks: &mut Vec<Block>) {
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    // Whether the last block in `out` is a group still open to more lines.
    let mut open = false;
    for b in blocks.drain(..) {
        match b {
            Block::Paragraph(inlines) if short_line(&inlines) => {
                if open && let Some(Block::Paragraph(group)) = out.last_mut() {
                    group.push(Inline::Break);
                    group.extend(inlines);
                } else {
                    out.push(Block::Paragraph(inlines));
                }
                open = true;
            }
            Block::Gap => open = false,
            mut other => {
                match &mut other {
                    Block::Quote(inner) => group_short_lines(inner),
                    Block::List { items, .. } => items.iter_mut().for_each(group_short_lines),
                    _ => {}
                }
                out.push(other);
                open = false;
            }
        }
    }
    *blocks = out;
}

pub fn tidy(blocks: &mut Vec<Block>) {
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    for b in blocks.drain(..) {
        match (out.last_mut(), b) {
            (
                Some(Block::Table {
                    header: false,
                    rows,
                }),
                Block::Table {
                    header: false,
                    rows: more,
                },
            ) if rows.first().map(Vec::len) == more.first().map(Vec::len) => rows.extend(more),
            (Some(Block::Image(a)), Block::Image(b)) if a.src == b.src => {}
            (Some(Block::Rule), Block::Rule) | (None, Block::Rule) => {}
            (_, b) => out.push(b),
        }
    }
    while matches!(out.last(), Some(Block::Rule)) {
        out.pop();
    }
    *blocks = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .filter(|b| **b != Block::Gap)
            .map(|b| match b {
                Block::Paragraph(i) | Block::Heading(_, i) => i
                    .iter()
                    .map(|i| match i {
                        Inline::Text { text, .. } => text.clone(),
                        Inline::Break => "\n".into(),
                        Inline::Image(_) => "[img]".into(),
                    })
                    .collect(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn layout_tables_flatten() {
        let b = to_blocks(
            "<table><tr><td><p>Left <b>column</b></p></td><td><p>Right</p></td></tr></table>",
        );
        assert_eq!(text(&b), ["Left column", "Right"]);
    }

    #[test]
    fn preheader_and_pixels_dropped() {
        let b = to_blocks(
            r#"<div style="display:none;max-height:0">Preview &zwnj;&nbsp;&zwnj;</div>
               <p>Hello</p><img src="https://t.example/o.gif" width="1" height="1">"#,
        );
        assert_eq!(text(&b), ["Hello"]);
    }

    #[test]
    fn image_only_paragraph_is_image_block() {
        let b =
            to_blocks(r#"<p><a href="https://x"><img src="https://x/h.png" alt="Sale"></a></p>"#);
        let [Block::Image(img)] = &b[..] else {
            panic!("{b:?}")
        };
        assert_eq!(img.alt, "Sale");
        assert_eq!(img.link.as_deref(), Some("https://x"));
    }

    #[test]
    fn big_bold_text_is_heading() {
        let b = to_blocks(r#"<div style="font-size:28px;font-weight:700">Winter sale</div>"#);
        assert!(matches!(b[0], Block::Heading(2, _)));
    }

    #[test]
    fn short_lines_group() {
        let mut b = to_blocks(
            "<div>Facebook</div><div>LinkedIn</div><h2>Next</h2><p style='margin:0'>Dec 6</p><p style='margin:0 0 0 4px'>9:55 AM</p><p>A paragraph long enough that it would wrap onto a second line at the measure.</p><p>Alone</p>",
        );
        group_short_lines(&mut b);
        assert_eq!(
            text(&b),
            [
                "Facebook\nLinkedIn",
                "Next",
                "Dec 6\n9:55 AM",
                "A paragraph long enough that it would wrap onto a second line at the measure.",
                "Alone"
            ]
        );
    }

    fn grouped(html: &str) -> Vec<String> {
        let mut b = to_blocks(html);
        group_short_lines(&mut b);
        assert!(!b.contains(&Block::Gap));
        text(&b)
    }

    #[test]
    fn short_paragraphs_stay_apart() {
        assert_eq!(
            grouped("<p>Another test.</p>\n<p>Sincerely,</p>\n<p>Bryan</p>"),
            ["Another test.", "Sincerely,", "Bryan"]
        );
        assert_eq!(
            grouped("<p style='margin:0 0 12px'>One</p><p style='margin:0 0 12px'>Two</p>"),
            ["One", "Two"]
        );
    }

    #[test]
    fn blank_lines_keep_paragraphs_apart() {
        // Gmail, then Outlook: lines, with an empty one between paragraphs.
        assert_eq!(
            grouped("<div>Hi,</div><div><br></div><div>One</div><div>Two</div>"),
            ["Hi,", "One\nTwo"]
        );
        assert_eq!(
            grouped(
                "<p class=MsoNormal>Hi,</p><p class=MsoNormal><o:p>&nbsp;</o:p></p>\
                 <p class=MsoNormal>One</p><p class=MsoNormal>Two</p>"
            ),
            ["Hi,", "One\nTwo"]
        );
        // Padding cells and whitespace in the source are not blank lines.
        assert_eq!(
            grouped(
                "<table><tr><td><div>One</div></td><td>&nbsp;</td>\n<td><div>Two</div></td></tr></table>"
            ),
            ["One\nTwo"]
        );
    }

    #[test]
    fn receipt_is_data_table() {
        let b = to_blocks(
            "<table><tr><td>Trip fare</td><td>₹180.00</td></tr><tr><td>Booking fee</td><td>₹2.00</td></tr></table>",
        );
        assert!(matches!(&b[0], Block::Table { rows, .. } if rows.len() == 2));
    }
}
