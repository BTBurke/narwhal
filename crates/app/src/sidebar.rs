//! The folder tree: role folders first, then the user's folders, indented by
//! depth, with unread counts.

use fixtures::{Mailbox, MailboxRole};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shell::Shell;

const ROW_HEIGHT: f32 = 28.;
const INDENT: f32 = 14.;

fn icon_for(mailbox: &Mailbox) -> IconName {
    match mailbox.role {
        Some(MailboxRole::Inbox) => IconName::Inbox,
        Some(MailboxRole::Drafts) => IconName::FilePen,
        Some(MailboxRole::Sent) => IconName::Send,
        Some(MailboxRole::Archive) => IconName::Archive,
        Some(MailboxRole::Spam) => IconName::ShieldAlert,
        Some(MailboxRole::Trash) => IconName::Trash,
        None => IconName::FolderClosed,
    }
}

impl Shell {
    pub(crate) fn render_sidebar(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let store = self.store.clone();
        let rows = store.mailboxes().iter().map(|mailbox| {
            let selected = self.folder == Some(mailbox.id);
            let depth = store.depth(mailbox.id);
            let id = mailbox.id;
            // A gap between the role folders and the user's own.
            let first_custom = mailbox.role.is_none()
                && mailbox.parent.is_none()
                && store
                    .mailboxes()
                    .iter()
                    .find(|m| m.role.is_none())
                    .is_some_and(|m| m.id == mailbox.id);

            h_flex()
                .id(("folder", mailbox.id.0))
                .when(first_custom, |row| row.mt_3())
                .h(px(ROW_HEIGHT))
                .flex_none()
                .mx_2()
                .pl(px(8. + INDENT * depth as f32))
                .pr_2()
                .gap_2()
                .rounded(theme.radius)
                .text_sm()
                .cursor_pointer()
                .map(|row| {
                    if selected {
                        row.bg(theme.sidebar_accent)
                            .text_color(theme.sidebar_accent_foreground)
                    } else {
                        row.text_color(theme.sidebar_foreground)
                            .hover(|row| row.bg(theme.sidebar_accent.opacity(0.5)))
                    }
                })
                .child(
                    Icon::new(icon_for(mailbox))
                        .small()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .when(mailbox.unread > 0, |name| {
                            name.font_weight(FontWeight::MEDIUM)
                        })
                        .child(mailbox.name.clone()),
                )
                .when(mailbox.unread > 0, |row| {
                    row.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(mailbox.unread.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.select_folder(id, cx)))
        });

        v_flex()
            .id("sidebar")
            .size_full()
            .py_2()
            .overflow_y_scroll()
            .children(rows)
    }
}
