//! A quiet, centred message for a pane with nothing to show.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, v_flex};
use gpui_kit::*;

use crate::theme::{ActiveTokens as _, TextRole as _};

pub fn empty_state(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    cx: &App,
) -> impl IntoElement {
    let t = cx.tokens();
    let ui = &t.typography.ui;
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .text_color(t.colors.text.secondary)
        .child(Icon::new(icon).large().text_color(t.colors.text.tertiary))
        .child(
            div()
                .text_role(&ui.body)
                .font_weight(ui.body.strong())
                .child(title.into()),
        )
        .child(
            div()
                .text_role(&ui.caption)
                .text_center()
                .max_w(px(260.))
                .child(hint.into()),
        )
}
