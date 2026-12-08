//! Which messages are selected in the list. A click selects one; Ctrl/Cmd
//! toggles one; Shift extends from the anchor (the last plain or toggled
//! click), as in a file manager.

use std::collections::HashSet;

use fixtures::MessageId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickKind {
    Replace,
    Toggle,
    Extend,
}

#[derive(Clone, Debug, Default)]
pub struct Selection {
    ids: HashSet<MessageId>,
    anchor: Option<MessageId>,
    /// The message the reader shows: the one last clicked, while selected.
    primary: Option<MessageId>,
}

impl Selection {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn contains(&self, id: MessageId) -> bool {
        self.ids.contains(&id)
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn primary(&self) -> Option<MessageId> {
        self.primary
    }

    /// Where keyboard movement starts: the primary, else the anchor.
    pub fn cursor(&self) -> Option<MessageId> {
        self.primary.or(self.anchor)
    }

    /// Every selected message, in no particular order.
    pub fn ids(&self) -> Vec<MessageId> {
        self.ids.iter().copied().collect()
    }

    /// Keep only the messages `keep` says yes to; the primary and anchor go
    /// with them.
    pub fn retain(&mut self, mut keep: impl FnMut(MessageId) -> bool) {
        self.ids.retain(|&id| keep(id));
        if self.primary.is_some_and(|id| !self.ids.contains(&id)) {
            self.primary = None;
        }
        if self.anchor.is_some_and(|id| !self.ids.contains(&id)) {
            self.anchor = self.primary;
        }
    }

    /// Select all of `order`, keeping the primary if it is among them.
    pub fn select_all(&mut self, order: &[MessageId]) {
        self.ids = order.iter().copied().collect();
        self.anchor = order.first().copied();
        if self.primary.is_none_or(|id| !self.ids.contains(&id)) {
            self.primary = self.anchor;
        }
    }

    /// Apply a click on `id`. `order` is the list as shown, for ranges.
    pub fn click(&mut self, id: MessageId, kind: ClickKind, order: &[MessageId]) {
        match kind {
            ClickKind::Replace => {
                self.ids.clear();
                self.ids.insert(id);
                self.anchor = Some(id);
                self.primary = Some(id);
            }
            ClickKind::Toggle => {
                if self.ids.remove(&id) {
                    if self.primary == Some(id) {
                        self.primary = None;
                    }
                } else {
                    self.ids.insert(id);
                    self.primary = Some(id);
                }
                self.anchor = Some(id);
            }
            ClickKind::Extend => {
                let position = |m| order.iter().position(|&o| o == m);
                let (Some(from), Some(to)) = (self.anchor.and_then(position), position(id)) else {
                    return self.click(id, ClickKind::Replace, order);
                };
                let range = if from <= to { from..=to } else { to..=from };
                self.ids.clear();
                self.ids.extend(&order[range]);
                self.primary = Some(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: u32) -> Vec<MessageId> {
        (0..n).map(MessageId).collect()
    }

    fn selected(s: &Selection, order: &[MessageId]) -> Vec<u32> {
        order
            .iter()
            .filter(|&&id| s.contains(id))
            .map(|id| id.0)
            .collect()
    }

    #[test]
    fn click_toggle_and_extend() {
        let order = ids(10);
        let mut s = Selection::default();

        s.click(MessageId(2), ClickKind::Replace, &order);
        assert_eq!(selected(&s, &order), [2]);
        assert_eq!(s.primary(), Some(MessageId(2)));

        s.click(MessageId(5), ClickKind::Extend, &order);
        assert_eq!(selected(&s, &order), [2, 3, 4, 5]);
        assert_eq!(s.primary(), Some(MessageId(5)));

        // Extending again re-ranges from the same anchor.
        s.click(MessageId(0), ClickKind::Extend, &order);
        assert_eq!(selected(&s, &order), [0, 1, 2]);

        s.click(MessageId(7), ClickKind::Toggle, &order);
        assert_eq!(selected(&s, &order), [0, 1, 2, 7]);
        s.click(MessageId(1), ClickKind::Toggle, &order);
        assert_eq!(selected(&s, &order), [0, 2, 7]);
        assert_eq!(s.primary(), Some(MessageId(7)));

        // The toggle moved the anchor to 1.
        s.click(MessageId(3), ClickKind::Extend, &order);
        assert_eq!(selected(&s, &order), [1, 2, 3]);
    }

    #[test]
    fn retain_drops_the_cursor_with_its_message() {
        let order = ids(6);
        let mut s = Selection::default();
        s.click(MessageId(1), ClickKind::Replace, &order);
        s.click(MessageId(3), ClickKind::Extend, &order);
        s.retain(|id| id.0 != 3);
        assert_eq!(selected(&s, &order), [1, 2]);
        assert_eq!(s.primary(), None);
        assert_eq!(s.cursor(), Some(MessageId(1)));
        s.retain(|_| false);
        assert_eq!(s.cursor(), None);
    }

    #[test]
    fn extend_without_an_anchor_selects_one() {
        let order = ids(4);
        let mut s = Selection::default();
        s.click(MessageId(3), ClickKind::Extend, &order);
        assert_eq!(selected(&s, &order), [3]);
    }

    #[test]
    fn toggling_off_the_primary_clears_the_reader() {
        let order = ids(4);
        let mut s = Selection::default();
        s.click(MessageId(1), ClickKind::Replace, &order);
        s.click(MessageId(1), ClickKind::Toggle, &order);
        assert_eq!(s.len(), 0);
        assert_eq!(s.primary(), None);
    }
}
