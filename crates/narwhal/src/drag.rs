//! Dragging messages from the list onto a folder in the sidebar moves them
//! there, through the same `move-to-folder` command the keys and the palette
//! run.
//!
//! A row drags the whole selection when it is part of it, or just itself
//! (which becomes the selection on drop). A pill with the subject, or
//! "N messages", follows the pointer; a folder lights up as a target unless
//! every dragged message is already in it (with the hover colour, as under
//! the pointer); a drop anywhere else does nothing.

use fixtures::{MailStore, MailboxId, MessageId};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::*;

use crate::commands::{Cmd, Step};
use crate::message_list::selection::ClickKind;
use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, TextRole as _};

/// What a drag carries: the messages, and the folders they're in, so a
/// target can tell whether the drop would change anything.
#[derive(Clone, Debug)]
pub(crate) struct DraggedMessages {
    pub ids: Vec<MessageId>,
    pub folders: Vec<MailboxId>,
    label: SharedString,
}

impl DraggedMessages {
    pub(crate) fn new(store: &MailStore, ids: Vec<MessageId>) -> Self {
        let mut folders: Vec<MailboxId> = ids.iter().map(|&id| store.message(id).mailbox).collect();
        folders.sort_by_key(|f| f.0);
        folders.dedup();
        let label = match ids.as_slice() {
            [one] => match store.message(*one).subject.as_str() {
                "" => "(no subject)".to_owned(),
                subject => subject.to_owned(),
            },
            many => format!("{} messages", many.len()),
        };
        Self {
            ids,
            folders,
            label: label.into(),
        }
    }

    /// Whether dropping on `folder` would move anything: not when every
    /// message is in it already.
    pub(crate) fn moves_to(&self, folder: MailboxId) -> bool {
        self.folders.iter().any(|&f| f != folder)
    }

    /// The pill that follows the pointer.
    pub(crate) fn preview(&self, cx: &mut App) -> Entity<DragPreview> {
        let label = self.label.clone();
        cx.new(|_| DragPreview { label })
    }
}

pub(crate) struct DragPreview {
    label: SharedString,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let menu = t.components.menu.clone();
        let ui = t.typography.ui.clone();
        h_flex()
            .max_w(px(320.))
            .h(px(30.))
            .px_3()
            .gap_2()
            .rounded(t.shape.radius_md)
            .bg(menu.background)
            .border_1()
            .border_color(menu.border)
            .shadow_lg()
            .text_role(&ui.body)
            .text_color(menu.text)
            .child(Icon::new(IconName::Mail).size(px(14.)).flex_none())
            .child(div().min_w_0().truncate().child(self.label.clone()))
    }
}

impl Shell {
    /// What dragging the row for `id` carries: the selection when the row is
    /// in it, else just the row.
    pub(crate) fn drag_for(&self, id: MessageId) -> DraggedMessages {
        let ids = if self.selection.contains(id) {
            self.selection.ids()
        } else {
            vec![id]
        };
        DraggedMessages::new(&self.store, ids)
    }

    /// Messages dropped on a folder: move them there as `move-to-folder`
    /// would.
    pub(crate) fn drop_on_folder(
        &mut self,
        dragged: &DraggedMessages,
        to: MailboxId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !dragged.moves_to(to) {
            return;
        }
        let live: Vec<MessageId> = dragged
            .ids
            .iter()
            .copied()
            .filter(|&id| self.store.exists(id))
            .collect();
        let Some(&first) = live.first() else { return };
        // A row dragged from outside the selection becomes the selection.
        if self.selection.ids() != live {
            let order = self.list_order().to_vec();
            self.selection.click(first, ClickKind::Replace, &order);
        }
        let path = crate::shell::folder_path(&self.store, to).join("/");
        self.run_steps(vec![Step::with_arg(Cmd::MoveToFolder, path)], window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::DraggedMessages;
    use fixtures::MailboxRole;

    #[test]
    fn drags_name_their_messages_and_skip_their_own_folder() {
        let store = fixtures::generate(&fixtures::GenerateOptions::default());
        let inbox = store.mailbox_by_role(MailboxRole::Inbox).id;
        let archive = store.mailbox_by_role(MailboxRole::Archive).id;
        let one = store.messages_in(inbox)[0];
        let drag = DraggedMessages::new(&store, vec![one]);
        assert_eq!(drag.label.as_ref(), store.message(one).subject);
        assert!(!drag.moves_to(inbox));
        assert!(drag.moves_to(archive));

        let mixed = vec![one, store.messages_in(archive)[0]];
        let drag = DraggedMessages::new(&store, mixed);
        assert_eq!(drag.label.as_ref(), "2 messages");
        // Some of them would move either way.
        assert!(drag.moves_to(inbox));
        assert!(drag.moves_to(archive));
    }
}
