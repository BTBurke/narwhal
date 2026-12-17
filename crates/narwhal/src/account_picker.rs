//! The mail account picker: a row pinned at the top of the folder list that
//! names the mailbox the window shows (its address and colour), and opens a
//! menu of mail accounts. With one account, as in the alpha (comail only),
//! the menu lists just that one; more accounts, and a unified inbox
//! colour-coded by account, come later and start here.
//!
//! The account's colour is a hue from its address, drawn in the avatar tone
//! (never the coral that means unread).
//!
//! Like the view settings menu, the open menu sits over the window on a
//! transparent layer that closes it on any click outside; Escape closes it
//! too. It takes the keyboard while open (`popup_menu.rs`).
//!
//! From the keyboard, `switch-account` picks from the same accounts in the
//! palette, as `go-to-folder` does folders, or takes an address.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::popup_menu::{self, MenuKey};
use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, TextRole as _};

const MENU_WIDTH: f32 = 280.;

/// One mail account as the picker shows it.
pub(crate) struct MailAccount {
    /// What `switch-account` takes: the bare address.
    pub(crate) address: String,
    /// The address as shown, which may say it's a guess or unknown.
    pub(crate) label: SharedString,
    /// What kind of account: "comail", or the demo.
    pub(crate) kind: &'static str,
    hue: f32,
}

impl Shell {
    /// A press on the picker's row: open the menu and take the keyboard, or
    /// close it.
    pub(crate) fn toggle_account_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.account_menu_open {
            self.close_account_menu(window, cx);
            return;
        }
        if self.mail_accounts().is_empty() {
            return;
        }
        self.account_menu_open = true;
        self.settings_open = false;
        self.connection_open = false;
        // The current account is listed first.
        self.focus_menu(0, window, cx);
        cx.notify();
    }

    pub(crate) fn close_account_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.account_menu_open {
            self.account_menu_open = false;
            self.leave_menu(window, cx);
            cx.notify();
        }
    }

    fn account_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = MenuKey::of(&event.keystroke) else {
            return;
        };
        cx.stop_propagation();
        match key {
            MenuKey::Move(by) => {
                let len = self.mail_accounts().len();
                self.menu_cursor = popup_menu::step(self.menu_cursor, by, len);
                cx.notify();
            }
            MenuKey::Pick => self.pick_account(self.menu_cursor, window, cx),
            MenuKey::Close => self.close_account_menu(window, cx),
        }
    }

    /// Picking a row of the menu: close it and switch, as `switch-account`.
    fn pick_account(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_account_menu(window, cx);
        if let Some(account) = self.mail_accounts().into_iter().nth(ix)
            && let Err(error) = self.switch_account(&account.address, cx)
        {
            self.notify_error(error, cx);
        }
    }

    /// Show the mail account with this address. There is one account until
    /// multi-account, so the only match is the one already shown, and this
    /// says so; switching the store goes here.
    pub(crate) fn switch_account(
        &mut self,
        address: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let accounts = self.mail_accounts();
        if accounts.is_empty() {
            return Err("no mail account: sign in first".into());
        }
        find_account(accounts.iter().map(|a| a.address.as_str()), address)
            .ok_or("no mail account with that address")?;
        self.notify_user("Already showing this mail account", cx);
        Ok(())
    }

    /// The mail accounts, the one shown first. Empty while signed out.
    pub(crate) fn mail_accounts(&self) -> Vec<MailAccount> {
        let kind = if self.comail.is_none() {
            "Demo mailbox"
        } else if self.account.is_some() {
            "comail"
        } else {
            return Vec::new();
        };
        let label = self.mail_address_label();
        let email = &self.store.me().email;
        let address = if email.is_empty() {
            label.to_string()
        } else {
            email.clone()
        };
        let hue = account_hue(email);
        vec![MailAccount {
            address,
            label,
            kind,
            hue,
        }]
    }

    /// The row at the top of the folder list; `None` while signed out.
    pub(crate) fn render_account_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let current = self.mail_accounts().into_iter().next()?;
        let t = cx.tokens();
        let sb = t.components.sidebar.clone();
        let ui = t.typography.ui.clone();
        let tone = t.avatar;
        let hover = sb.hover;
        Some(
            h_flex()
                .id("account-picker")
                .role(Role::Button)
                .aria_label(format!("Mail account: {}", current.label))
                .aria_expanded(self.account_menu_open)
                .flex_none()
                .mx_2()
                .mt_2()
                .mb_1()
                .h(t.density.sidebar_item_height)
                .px_2()
                .gap_2()
                .rounded(t.shape.radius_md)
                .text_color(sb.text)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .when(self.account_menu_open, |row| row.bg(hover))
                .child(dot(current.hue, tone))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_role(&ui.body)
                        .font_weight(ui.body.strong())
                        .child(current.label),
                )
                .child(
                    Icon::new(IconName::ChevronDown)
                        .size(px(14.))
                        .text_color(sb.icon),
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_account_menu(window, cx)))
                .into_any_element(),
        )
    }

    /// The open menu and the layer behind it; `None` while closed.
    pub(crate) fn render_account_menu(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.account_menu_open {
            return None;
        }
        let accounts = self.mail_accounts();
        if accounts.is_empty() {
            return None;
        }
        let t = cx.tokens();
        let menu = t.components.menu.clone();
        let ui = t.typography.ui.clone();
        let tone = t.avatar;
        let hover = menu.hover;
        let focused = self.menu_focus.is_focused(window);
        let cursor = self.menu_cursor;
        // Just under the picker row: the band, the row's margin and height.
        let top = t.density.title_bar_height + px(8.) + t.density.sidebar_item_height + px(4.);

        let rows = accounts.into_iter().enumerate().map(|(i, account)| {
            h_flex()
                .id(("mail-account", i))
                .role(Role::MenuItemRadio)
                .aria_label(format!("{}, {}", account.label, account.kind))
                .aria_toggled(if i == 0 {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .when(i == cursor, |row| row.aria_active_descendant())
                .when(i == cursor && focused, |row| row.bg(hover))
                .min_h(px(40.))
                .px_2()
                .py_1()
                .gap_2()
                .rounded(t.shape.radius_sm)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(div().flex_none().w(px(16.)).when(i == 0, |d| {
                    d.child(
                        Icon::new(IconName::Check)
                            .size(px(16.))
                            .text_color(menu.check),
                    )
                }))
                .child(dot(account.hue, tone))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_role(&ui.body)
                                .text_color(menu.text)
                                .child(account.label),
                        )
                        .child(
                            div()
                                .text_role(&ui.caption)
                                .text_color(menu.shortcut)
                                .child(account.kind),
                        ),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.pick_account(i, window, cx)))
        });

        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("account-menu-dismiss")
                        .role(Role::Button)
                        .aria_label("Close mail accounts")
                        .on_a11y_action(AccessibleAction::Click, {
                            let this = cx.entity().downgrade();
                            move |_, window, cx| {
                                this.update(cx, |this, cx| this.close_account_menu(window, cx))
                                    .ok();
                            }
                        })
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.close_account_menu(window, cx)),
                        ),
                )
                .child(
                    v_flex()
                        .id("account-menu")
                        .role(Role::Menu)
                        .aria_label("Mail accounts")
                        .track_focus(&self.menu_focus)
                        .on_key_down(cx.listener(Self::account_menu_key))
                        .occlude()
                        .absolute()
                        .left(px(8.))
                        .top(top)
                        .w(px(MENU_WIDTH))
                        .p_1()
                        .rounded(t.shape.radius_lg)
                        .border_1()
                        .border_color(menu.border)
                        .bg(menu.background)
                        .shadow_lg()
                        .child(
                            div()
                                .px_2()
                                .pt_1p5()
                                .pb_1()
                                .text_role(&ui.caption)
                                .font_weight(ui.caption.strong())
                                .text_color(menu.heading)
                                .child("Mail accounts"),
                        )
                        .children(rows),
                )
                .into_any_element(),
        )
    }
}

/// The account's colour mark: the account's hue at mid lightness, strong
/// enough for a small dot on a light or dark sidebar (the avatar tone is a
/// pastel made to sit behind text).
fn dot(hue: f32, _tone: crate::theme::tokens::AvatarTone) -> Div {
    div()
        .flex_none()
        .size(px(10.))
        .rounded_full()
        .bg(hsla(hue, 0.62, 0.52, 1.))
}

/// A steady hue for a mail account, from its address (0 to 1).
pub(crate) fn account_hue(address: &str) -> f32 {
    let hash = address.to_lowercase().bytes().fold(2166136261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    });
    (hash % 360) as f32 / 360.
}

/// Which account has this address; case doesn't matter.
fn find_account<'a>(mut addresses: impl Iterator<Item = &'a str>, want: &str) -> Option<usize> {
    let want = want.trim().to_lowercase();
    addresses.position(|a| a.to_lowercase() == want)
}

#[cfg(test)]
mod tests {
    use super::find_account;

    #[test]
    fn accounts_are_found_by_whole_address_in_any_case() {
        let find = |want| find_account(["me@home.example", "me@work.example"].into_iter(), want);
        assert_eq!(find("me@work.example"), Some(1));
        assert_eq!(find(" Me@Home.example "), Some(0));
        assert_eq!(find("me"), None);
        assert_eq!(find(""), None);
    }
}
