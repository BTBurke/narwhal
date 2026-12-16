//! A plain-text body as screen readers get it: paragraphs, exposed as
//! synthetic accessible nodes under the element that draws the text.
//!
//! A bare string child puts nothing in the accessibility tree. `TextView`
//! (markdown, and every real message) exposes its own text as a document
//! with text runs, so only plain bodies need this. Synthetic nodes add
//! nothing to layout or paint, and nothing is read twice: the drawn text has
//! no nodes of its own.

use std::rc::Rc;

use gpui_kit::*;

/// Paragraphs of plain text: split at blank lines, each one's lines joined
/// so it reads as one run.
pub(crate) fn plain_paragraphs(text: &str) -> Vec<SharedString> {
    let mut out = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            if !current.is_empty() {
                out.push(current.join(" ").into());
                current.clear();
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        out.push(current.join(" ").into());
    }
    out
}

/// Expose `paragraphs` as paragraph nodes under `element`'s node.
pub(crate) fn with_paragraphs<E: StatefulInteractiveElement>(
    element: E,
    paragraphs: Rc<Vec<SharedString>>,
) -> E {
    element.a11y_synthetic_children(move |b| {
        for (ix, text) in paragraphs.iter().enumerate() {
            let mut node = accesskit::Node::new(Role::Paragraph);
            node.set_label(text.to_string());
            let id = b.synthetic_node_id(ix);
            b.push_child(id, node);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::plain_paragraphs;

    #[test]
    fn plain_text_splits_at_blank_lines() {
        let text = "Hi Avery,\n\nLunch on\nFriday?\n\n\n  Alice  ";
        assert_eq!(
            plain_paragraphs(text),
            ["Hi Avery,", "Lunch on Friday?", "Alice"]
        );
    }
}
