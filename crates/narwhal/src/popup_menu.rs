//! What the status bar's and the sidebar's popup menus (View settings, mail
//! accounts) share: opening one takes the keyboard, so screen readers follow
//! it into the menu, and closing gives the keyboard back to where it was.
//!
//! In a menu, j/k and the arrows move, Enter and space pick, Escape closes.
//! The keys are fixed, like a dialog's, not bindings in `config.toml`. Only
//! one menu is open at a time, so they share one focus handle and cursor.

use gpui_kit::*;

use crate::shell::Shell;

/// What a key does in an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuKey {
    /// Move the cursor by this many items.
    Move(isize),
    /// Pick the item under the cursor.
    Pick,
    Close,
}

impl MenuKey {
    /// The key's meaning in a menu; `None` lets it through. Keys with a
    /// modifier (the palette's mod+k) always go through.
    pub(crate) fn of(keystroke: &Keystroke) -> Option<Self> {
        let m = keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function || m.shift {
            return None;
        }
        Self::named(&keystroke.key)
    }

    fn named(key: &str) -> Option<Self> {
        Some(match key {
            "j" | "down" => Self::Move(1),
            "k" | "up" => Self::Move(-1),
            "enter" | "space" => Self::Pick,
            "escape" => Self::Close,
            _ => return None,
        })
    }
}

/// The cursor after a move, kept on the list (no wrapping, as in the panes).
pub(crate) fn step(cursor: usize, by: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    cursor.saturating_add_signed(by).min(len - 1)
}

impl Shell {
    /// A menu just opened: remember what had the keyboard, put the cursor on
    /// `cursor`, and take the keyboard.
    pub(crate) fn focus_menu(
        &mut self,
        cursor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.menu_focus.contains_focused(window, cx) {
            self.menu_return = window.focused(cx);
        }
        self.menu_cursor = cursor;
        self.menu_focus.focus(window, cx);
    }

    /// A menu closed: give the keyboard back, if the menu still had it (a
    /// palette or dialog that closed it took the keyboard for itself).
    pub(crate) fn leave_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.menu_return.take();
        if self.menu_focus.contains_focused(window, cx) {
            match back {
                Some(handle) => handle.focus(window, cx),
                None => self.list_focus.focus(window, cx),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuKey, step};

    #[test]
    fn navigation_keys_move_and_enter_or_space_pick() {
        assert_eq!(MenuKey::named("j"), Some(MenuKey::Move(1)));
        assert_eq!(MenuKey::named("down"), Some(MenuKey::Move(1)));
        assert_eq!(MenuKey::named("k"), Some(MenuKey::Move(-1)));
        assert_eq!(MenuKey::named("up"), Some(MenuKey::Move(-1)));
        assert_eq!(MenuKey::named("enter"), Some(MenuKey::Pick));
        assert_eq!(MenuKey::named("space"), Some(MenuKey::Pick));
        assert_eq!(MenuKey::named("escape"), Some(MenuKey::Close));
        // h and l don't pick or close: navigation keys only move.
        assert_eq!(MenuKey::named("l"), None);
        assert_eq!(MenuKey::named("h"), None);
    }

    #[test]
    fn the_cursor_stays_on_the_list() {
        assert_eq!(step(0, -1, 7), 0);
        assert_eq!(step(0, 1, 7), 1);
        assert_eq!(step(6, 1, 7), 6);
        assert_eq!(step(3, 1, 0), 0);
    }
}
