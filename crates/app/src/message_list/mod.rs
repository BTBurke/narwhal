//! The message list: a uniform virtual list of rows over the open folder.
//!
//! A row is split so each part can be switched and styled on its own:
//!
//! - [`options`]: which parts are shown, and the density (user settings)
//! - [`style`]: how each part looks, and the row height that follows
//! - [`data`]: what each part says, from the store
//! - [`parts`]: one element per part
//! - [`row`]: where the parts go
//!
//! All rows in a density share one height, so `uniform_list` lays out a
//! 50k-message folder by arithmetic and only builds the rows on screen.

pub mod data;
pub mod options;
pub mod parts;
pub mod row;
pub mod selection;
pub mod style;
mod timing;

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::*;
use jiff::tz::TimeZone;

use crate::empty::empty_state;
use crate::shell::Shell;
use data::RowData;
use row::MessageRow;
use selection::ClickKind;
use style::RowStyle;

impl Shell {
    pub(crate) fn render_message_list(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(folder) = self.folder else {
            return empty_state(
                IconName::FolderClosed,
                "No folder selected",
                "Pick a folder on the left to see its mail.",
                cx,
            )
            .into_any_element();
        };
        let count = self.store.messages_in(folder).len();
        if count == 0 {
            return empty_state(
                IconName::Inbox,
                "Nothing here",
                format!("{} has no messages.", self.store.mailbox(folder).name),
                cx,
            )
            .into_any_element();
        }

        let options = self.row_options();
        let style = Rc::new(RowStyle::new(options.density, cx));
        let height = style.row_height(&options);

        let list = uniform_list(
            "messages",
            count,
            cx.processor(move |this: &mut Self, range: Range<usize>, _, cx| {
                let store = this.store.clone();
                let tz = TimeZone::system();
                let now = store.now().to_zoned_datetime(tz.clone());
                let rows = range.len();
                timing::measure(rows, || {
                    store.messages_in(folder)[range]
                        .iter()
                        .map(|&id| {
                            MessageRow::new(
                                RowData::new(&store, id, &now, &tz),
                                style.clone(),
                                options,
                                height,
                            )
                            .selected(this.selection.contains(id))
                            .on_click(cx.listener(
                                move |this, event: &ClickEvent, _, cx| {
                                    let m = event.modifiers();
                                    let kind = if m.shift {
                                        ClickKind::Extend
                                    } else if m.secondary(cx) {
                                        ClickKind::Toggle
                                    } else {
                                        ClickKind::Replace
                                    };
                                    this.click_message(id, kind, cx);
                                },
                            ))
                        })
                        .collect::<Vec<_>>()
                })
            }),
        )
        .track_scroll(&self.list_scroll)
        .size_full();

        if !timing::enabled() {
            return list.into_any_element();
        }
        // Painted after the list, to mark the end of its frame.
        div()
            .relative()
            .size_full()
            .child(list)
            .child(
                canvas(|_, _, _| {}, |_, _, _, _| timing::painted())
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(px(1.)),
            )
            .into_any_element()
    }
}
