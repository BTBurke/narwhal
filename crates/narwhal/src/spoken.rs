//! What a screen reader reads of an open message.
//!
//! The document that holds a message always has text runs and, while it has
//! focus, a caret at its start (`reading_document`). Orca needs both. It
//! remembers whether a document has text from the first time it looks, which
//! may be before the body is there. And it keeps one reading position for
//! the whole app, which only a caret event resets: without one, say-all
//! starts a message as far in as it got in the last.
//!
//! `TextView` (markdown, and every real message) exposes its own text as
//! runs. A bare string child puts nothing in the accessibility tree, so
//! plain bodies get runs under the element that draws them
//! (`with_paragraphs`). They add nothing to layout or paint.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use fixtures::MessageId;
use gpui_kit::*;

/// AccessKit's per-run lists hold `u8`s.
const RUN_CHARACTERS: usize = u8::MAX as usize;

/// When the caret moves after focus arrives, and to which character.
///
/// Orca looks the caret up when it handles the focus (some 50 ms later), and
/// ignores a caret event for a place it already knows, without going back
/// there. So there is no caret at first, and the move that counts, to the
/// start, comes from somewhere else. The moves are apart because Orca drops
/// a caret event when a newer one is waiting.
const CARET_MOVES: [(Duration, usize); 2] = [
    (Duration::from_millis(500), 1),
    (Duration::from_millis(750), 0),
];

/// The message a document has had focus on, and since when.
#[derive(Default)]
pub(crate) struct ReadingCaret(Cell<Option<(Option<MessageId>, Instant)>>);

impl ReadingCaret {
    /// The caret's place now, and whether focus has just arrived.
    fn step(
        &self,
        message: Option<MessageId>,
        focused: bool,
        now: Instant,
    ) -> (Option<usize>, bool) {
        if !focused {
            self.0.set(None);
            return (None, false);
        }
        match self.0.get() {
            Some((shown, since)) if shown == message => {
                let place = CARET_MOVES.iter().rev().find(|(at, _)| now - since >= *at);
                (place.map(|(_, place)| *place), false)
            }
            _ => {
                self.0.set(Some((message, now)));
                (None, true)
            }
        }
    }
}

/// The document that shows `message` (None: nothing, or several). It is one
/// node whatever it shows: replacing a node that has focus sends Orca off to
/// the list's row.
pub(crate) fn reading_document(
    id: &'static str,
    message: Option<MessageId>,
    name: SharedString,
    focus: &FocusHandle,
    caret: &ReadingCaret,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    // Coming back from another window counts as new focus.
    let focused = window.is_window_active() && focus.is_focused(window);
    let (place, arrived) = caret.step(message, focused, Instant::now());
    if arrived {
        let view = window.current_view();
        cx.spawn(async move |cx| {
            let mut waited = Duration::ZERO;
            for (at, _) in CARET_MOVES {
                cx.background_executor().timer(at - waited).await;
                waited = at;
                cx.update(|cx| cx.notify(view));
            }
        })
        .detach();
    }
    // A space before everything else: the caret's place, and what gives the
    // document text before its body is there.
    let start = Rc::new(Cell::new(None));
    let start_id = start.clone();
    div()
        .id(id)
        .role(Role::Document)
        .aria_label(name)
        .a11y_synthetic_children(move |b| {
            if let Some((node, character_index)) = start.get().zip(place) {
                let caret = accesskit::TextPosition {
                    node,
                    character_index,
                };
                b.parent_node()
                    .set_text_selection(accesskit::TextSelection {
                        anchor: caret,
                        focus: caret,
                    });
            }
        })
        .child(
            div()
                .id("start")
                .role(Role::Group)
                .absolute()
                .a11y_synthetic_children(move |b| {
                    // Not an object for clients to visit. `role` refuses
                    // this one, as it's otherwise a mistake.
                    b.parent_node().set_role(Role::GenericContainer);
                    let id = b.synthetic_node_id("run");
                    if b.push_child(id, text_run(" ")) {
                        start_id.set(Some(id));
                    }
                }),
        )
}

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

fn text_run(text: &str) -> accesskit::Node {
    let mut node = accesskit::Node::new(Role::TextRun);
    node.set_value(text);
    node.set_character_lengths(text.chars().map(|c| c.len_utf8() as u8).collect::<Vec<_>>());
    node
}

/// `paragraphs` cut into runs, each paragraph ending in a line break.
fn runs(paragraphs: &[SharedString]) -> Vec<String> {
    let mut out = Vec::new();
    for paragraph in paragraphs {
        let chars: Vec<char> = paragraph.chars().chain(['\n']).collect();
        out.extend(chars.chunks(RUN_CHARACTERS).map(String::from_iter));
    }
    out
}

/// Expose `paragraphs` as text under `element`'s node.
pub(crate) fn with_paragraphs<E: StatefulInteractiveElement>(
    element: E,
    paragraphs: Vec<SharedString>,
) -> E {
    element.a11y_synthetic_children(move |b| {
        let runs = runs(&paragraphs);
        let ids: Vec<_> = (0..runs.len()).map(|ix| b.synthetic_node_id(ix)).collect();
        for (ix, text) in runs.iter().enumerate() {
            let mut node = text_run(text);
            if ix > 0 && !runs[ix - 1].ends_with('\n') {
                node.set_previous_on_line(ids[ix - 1]);
            }
            if !text.ends_with('\n') {
                node.set_next_on_line(ids[ix + 1]);
            }
            b.push_child(ids[ix], node);
        }
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use fixtures::MessageId;

    use super::{RUN_CHARACTERS, ReadingCaret, plain_paragraphs, runs};

    #[test]
    fn plain_text_splits_at_blank_lines() {
        let text = "Hi Avery,\n\nLunch on\nFriday?\n\n\n  Alice  ";
        assert_eq!(
            plain_paragraphs(text),
            ["Hi Avery,", "Lunch on Friday?", "Alice"]
        );
    }

    #[test]
    fn long_paragraphs_are_cut_into_runs_that_add_up() {
        let long = "é".repeat(600);
        let runs = runs(&["Hi".into(), long.clone().into()]);
        assert_eq!(runs.len(), 4);
        assert_eq!(runs.concat(), format!("Hi\n{long}\n"));
        assert!(runs.iter().all(|r| r.chars().count() <= RUN_CHARACTERS));
    }

    #[test]
    fn the_caret_moves_to_the_start_after_focus_for_each_message() {
        let caret = ReadingCaret::default();
        let (a, b) = (Some(MessageId(1)), Some(MessageId(2)));
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(caret.step(a, false, at(0)), (None, false));
        assert_eq!(caret.step(a, true, at(0)), (None, true));
        assert_eq!(caret.step(a, true, at(499)), (None, false));
        assert_eq!(caret.step(a, true, at(500)), (Some(1), false));
        assert_eq!(caret.step(a, true, at(750)), (Some(0), false));
        // Another message, or focus coming back, starts over.
        assert_eq!(caret.step(b, true, at(800)), (None, true));
        assert_eq!(caret.step(b, true, at(1600)), (Some(0), false));
        assert_eq!(caret.step(b, false, at(1700)), (None, false));
        assert_eq!(caret.step(b, true, at(1800)), (None, true));
    }
}
