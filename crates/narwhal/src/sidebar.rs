//! The folder tree: role folders first, then the user's folders, all on one
//! row height and spacing. A folder with subfolders has a chevron in the
//! gutter left of its icon that folds them away. Unread counts sit at the
//! end.

use std::collections::HashSet;

use fixtures::{MailStore, Mailbox, MailboxId, MailboxRole};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::drag::DraggedMessages;
use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, TextRole as _};

/// One level of nesting: the disclosure gutter plus the gap to the icon,
/// so a child's icon sits under its parent's name.
const INDENT: f32 = 18.;
const GUTTER: f32 = 18.;

pub(crate) fn icon_for(mailbox: &Mailbox) -> IconName {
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

fn has_children(store: &MailStore, id: MailboxId) -> bool {
    store.children(Some(id)).next().is_some()
}

/// Hidden because an ancestor is collapsed.
fn hidden(store: &MailStore, mailbox: &Mailbox, collapsed: &HashSet<MailboxId>) -> bool {
    let mut parent = mailbox.parent;
    while let Some(id) = parent {
        if collapsed.contains(&id) {
            return true;
        }
        parent = store.mailbox(id).parent;
    }
    false
}

impl Shell {
    /// Folders the sidebar shows, top to bottom.
    pub(crate) fn visible_folders(&self) -> Vec<MailboxId> {
        self.store
            .mailboxes()
            .iter()
            .filter(|m| !hidden(&self.store, m, &self.collapsed))
            .map(|m| m.id)
            .collect()
    }

    pub(crate) fn render_sidebar(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = cx.tokens();
        let sb = t.components.sidebar.clone();
        let ui = t.typography.ui.clone();
        let height = t.density.sidebar_item_height;
        let radius = t.shape.radius_md;
        let store = self.store.clone();
        // A drop target looks like a hovered folder.
        let drop_bg = sb.hover;

        let mut items: Vec<AnyElement> = Vec::new();
        for mailbox in store.mailboxes() {
            if hidden(&store, mailbox, &self.collapsed) {
                continue;
            }
            let id = mailbox.id;
            let depth = store.depth(id);
            let selected = self.folder == Some(id);
            let parent = has_children(&store, id);
            let collapsed = self.collapsed.contains(&id);
            let (fg, count_fg) = if selected {
                (sb.selected_text, sb.selected_text)
            } else {
                (sb.text, sb.count)
            };
            let hover = sb.hover;

            // The disclosure gutter sits left of the icon on every row, like
            // code folding, so icons line up at each level whether or not a
            // folder has children.
            let disclosure = div()
                .id(("collapse", id.0))
                .flex_none()
                .size(px(GUTTER))
                .flex()
                .items_center()
                .justify_center()
                .rounded(t.shape.radius_sm)
                .when(parent, |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .child(
                            Icon::new(if collapsed {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .size(px(14.)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_collapsed(id, cx);
                        }))
                });

            items.push(
                h_flex()
                    .id(("folder", id.0))
                    .h(height)
                    .flex_none()
                    .mx_2()
                    .pl(px(4. + INDENT * depth as f32))
                    .pr_3()
                    .rounded(radius)
                    .text_role(&ui.nav)
                    .text_color(fg)
                    .cursor_pointer()
                    .map(|row| {
                        if selected {
                            row.bg(sb.selected)
                        } else {
                            row.hover(move |row| row.bg(hover))
                        }
                    })
                    .child(disclosure)
                    .child(
                        Icon::new(icon_for(mailbox))
                            .size(px(18.))
                            .flex_none()
                            .mr_2p5(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(mailbox.name.clone()),
                    )
                    .when(mailbox.unread > 0, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .pl_2()
                                .text_role(&ui.caption)
                                .text_color(count_fg)
                                .child(mailbox.unread.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.select_folder(id, cx)))
                    // Messages dragged from the list: light up where a drop
                    // would move them, and move them on drop.
                    .drag_over::<DraggedMessages>(move |style, drag, _, _| {
                        // The open folder keeps its own colours: its text
                        // is for the selected background.
                        if drag.moves_to(id) && !selected {
                            style.bg(drop_bg)
                        } else {
                            style
                        }
                    })
                    .on_drop(
                        cx.listener(move |this, drag: &DraggedMessages, window, cx| {
                            this.drop_on_folder(drag, id, window, cx);
                        }),
                    )
                    .into_any_element(),
            );
        }

        // The mail account picker stays put; the folders scroll under it.
        let header = self.render_account_header(cx);
        v_flex().size_full().children(header).child(
            v_flex()
                .id("sidebar")
                .flex_1()
                .min_h_0()
                .py_2()
                .gap_px()
                .overflow_y_scroll()
                .children(items),
        )
    }
}
