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
        let store = self.store.clone();
        let top: Vec<MailboxId> = store.children(None).map(|m| m.id).collect();
        let items: Vec<AnyElement> = top
            .iter()
            .enumerate()
            .map(|(ix, &id)| self.render_folder(&store, id, ix, cx))
            .collect();

        // The mail account picker stays put; the folders scroll under it.
        let header = self.render_account_header(cx);
        v_flex().size_full().children(header).child(
            v_flex()
                .id("sidebar")
                .role(Role::Tree)
                .aria_label("Mailboxes")
                .aria_size_of_set(top.len())
                .flex_1()
                .min_h_0()
                .py_2()
                .gap_px()
                .overflow_y_scroll()
                .children(items),
        )
    }

    /// One folder as a tree item: its row, then its subfolders (unless
    /// collapsed) in a group under it, so the hierarchy is in the
    /// accessible tree as well as in the indent. Each group carries its own
    /// set size: AT-SPI reads "n of m" from the nearest ancestor that has
    /// one (AccessKit #875).
    fn render_folder(
        &self,
        store: &MailStore,
        id: MailboxId,
        position: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let sb = t.components.sidebar.clone();
        let ui = t.typography.ui.clone();
        let height = t.density.sidebar_item_height;
        let radius = t.shape.radius_md;
        // A drop target looks like a hovered folder.
        let drop_bg = sb.hover;

        let mailbox = store.mailbox(id);
        let depth = store.depth(id);
        let selected = self.folder == Some(id);
        let parent = has_children(store, id);
        let collapsed = self.collapsed.contains(&id);
        let (fg, count_fg) = if selected {
            (sb.selected_text, sb.selected_text)
        } else {
            (sb.text, sb.count)
        };
        let hover = sb.hover;

        // The disclosure gutter sits left of the icon on every row, like
        // code folding, so icons line up at each level whether or not a
        // folder has children. It's for the mouse: assistive technology
        // expands and collapses through the tree item's actions.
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

        let row = h_flex()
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
            );

        let children: Vec<MailboxId> = if parent && !collapsed {
            store.children(Some(id)).map(|m| m.id).collect()
        } else {
            Vec::new()
        };
        let group = (!children.is_empty()).then(|| {
            let count = children.len();
            let items: Vec<AnyElement> = children
                .into_iter()
                .enumerate()
                .map(|(ix, child)| self.render_folder(store, child, ix, cx))
                .collect();
            v_flex()
                .id(("folder-children", id.0))
                .role(Role::Group)
                .aria_size_of_set(count)
                .gap_px()
                .children(items)
        });

        let entity = cx.entity().downgrade();
        let action = move |f: fn(&mut Shell, MailboxId, &mut Context<Shell>)| {
            let entity = entity.clone();
            move |_: Option<&accesskit::ActionData>, _: &mut Window, cx: &mut App| {
                entity.update(cx, |this, cx| f(this, id, cx)).ok();
            }
        };
        v_flex()
            .id(("folder-item", id.0))
            .role(Role::TreeItem)
            .aria_label(folder_label(&mailbox.name, mailbox.unread))
            // AccessKit's level and position are zero-based.
            .aria_level(depth)
            .aria_position_in_set(position)
            .aria_selected(selected)
            .when(selected, |item| item.aria_active_descendant())
            .when(parent, |item| {
                item.aria_expanded(!collapsed)
                    .on_a11y_action(
                        AccessibleAction::Expand,
                        action(|this, id, cx| {
                            if this.collapsed.contains(&id) {
                                this.toggle_collapsed(id, cx);
                            }
                        }),
                    )
                    .on_a11y_action(
                        AccessibleAction::Collapse,
                        action(|this, id, cx| {
                            if !this.collapsed.contains(&id) {
                                this.toggle_collapsed(id, cx);
                            }
                        }),
                    )
            })
            .on_a11y_action(
                AccessibleAction::Click,
                action(|this, id, cx| this.select_folder(id, cx)),
            )
            .gap_px()
            .child(row)
            .children(group)
            .into_any_element()
    }
}

/// What a screen reader says for a folder: its name, and its unread count
/// when there is one.
fn folder_label(name: &str, unread: u32) -> String {
    if unread == 0 {
        name.to_string()
    } else {
        format!("{name}, {unread} unread")
    }
}

#[cfg(test)]
mod tests {
    use super::folder_label;

    #[test]
    fn folder_label_names_unread_only_when_there_is_some() {
        assert_eq!(folder_label("Inbox", 12), "Inbox, 12 unread");
        assert_eq!(folder_label("Archive", 0), "Archive");
    }
}
