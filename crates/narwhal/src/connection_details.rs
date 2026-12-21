//! The connection details popover: the status bar's connection widget opened,
//! showing the account, connection, sync, server, revision, pending writes,
//! last error and next retry.
//!
//! Like the view settings menu it opens upward from the status bar and a
//! transparent layer over the window closes it on any click outside; Escape
//! and a second click on the widget or its command close it too.

use std::time::Instant;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, TextRole as _};

const WIDTH: f32 = 340.;

impl Shell {
    pub(crate) fn toggle_connection_details(&mut self, cx: &mut Context<Self>) {
        self.connection_open = !self.connection_open;
        if self.connection_open {
            self.settings_open = false;
        }
        cx.notify();
    }

    pub(crate) fn close_connection_details(&mut self, cx: &mut Context<Self>) {
        if self.connection_open {
            self.connection_open = false;
            cx.notify();
        }
    }

    /// The popover and the layer behind it; `None` while closed.
    pub(crate) fn render_connection_details(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.connection_open {
            return None;
        }
        let t = cx.tokens();
        let menu = t.components.menu.clone();
        let ui = t.typography.ui.clone();
        let radius = t.shape.radius_lg;
        let row_radius = t.shape.radius_sm;
        let bottom = t.density.status_bar_height + px(6.);
        let install = self
            .comail
            .as_ref()
            .and_then(|config| config.install_host());
        let mut details = self.status.details(Instant::now(), install.as_deref());
        // Who is signed in, and the mailbox's address, before the connection.
        let mut who = Vec::new();
        if let Some(handle) = self
            .account
            .as_ref()
            .and_then(|account| account.identity())
            .and_then(|identity| identity.profile.handle.as_ref())
        {
            who.push(crate::connection_status::Detail {
                label: "Signed in as",
                value: format!("@{handle}"),
            });
        }
        if self.account.is_some() {
            who.push(crate::connection_status::Detail {
                label: "Mail address",
                value: self.mail_address_label().to_string(),
            });
        }
        details.splice(0..0, who);

        let body = v_flex().children(details.into_iter().map(|detail| {
            h_flex()
                .gap_3()
                .px_2()
                .py_1()
                .items_start()
                .child(
                    div()
                        .flex_none()
                        .w(px(112.))
                        .text_role(&ui.caption)
                        .text_color(menu.heading)
                        .child(detail.label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_role(&ui.body)
                        .text_color(menu.text)
                        .child(detail.value),
                )
        }));

        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    // Any click outside the popover closes it.
                    div()
                        .id("connection-details-dismiss")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| this.close_connection_details(cx)),
                        ),
                )
                .child(
                    v_flex()
                        .id("connection-details")
                        .occlude()
                        .absolute()
                        .right(px(8.))
                        .bottom(bottom)
                        .w(px(WIDTH))
                        .p_1()
                        .gap_1()
                        .rounded(radius)
                        .bg(menu.background)
                        .border_1()
                        .border_color(menu.border)
                        .shadow_lg()
                        .child(
                            div()
                                .px_2()
                                .pt_1p5()
                                .pb_1()
                                .rounded(row_radius)
                                .text_role(&ui.caption)
                                .font_weight(ui.caption.strong())
                                .text_color(menu.heading)
                                .child("Connection details"),
                        )
                        .child(body),
                ),
        )
    }
}
