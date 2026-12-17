//! The view settings menu: a gear in the status bar that opens upward over
//! the window, with the layout tweaks grouped under headings. Each option
//! shows a check when it is in effect and its keyboard shortcut.
//!
//! While open, a transparent layer over the whole window closes it on any
//! click outside (that click does nothing else), as does Escape or a second
//! press on the View button.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::message_list::options::Density;
use crate::shell::Shell;
use crate::theme::{ActiveTokens as _, AppTheme, AppearanceSetting, TextRole as _};

const WIDTH: f32 = 248.;

type PickFn = Box<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>;

struct Choice {
    id: &'static str,
    label: &'static str,
    selected: bool,
    shortcut: Option<SharedString>,
    on_pick: PickFn,
}

impl Shell {
    pub(crate) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            self.connection_open = false;
        }
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            cx.notify();
        }
    }

    /// The menu and the layer behind it; `None` while closed.
    pub(crate) fn render_settings_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.settings_open {
            return None;
        }
        let t = cx.tokens();
        let menu = t.components.menu.clone();
        let ui = t.typography.ui.clone();
        let radius = t.shape.radius_lg;
        let row_radius = t.shape.radius_sm;
        let bottom = t.density.status_bar_height + px(6.);
        let setting = cx.global::<AppTheme>().setting();
        let density = self.row_options().density;
        let sidebar_open = self.sidebar_open(window);
        let density_keys = self.keymap.shortcut("toggle-density");
        let sidebar_keys = self.keymap.shortcut("toggle-sidebar");
        let theme_keys = |value: AppearanceSetting| {
            let arg = match value {
                AppearanceSetting::System => "system",
                AppearanceSetting::Light => "light",
                AppearanceSetting::Dark => "dark",
            };
            self.keymap.shortcut(&format!("set-theme {arg}"))
        };

        let density_choice = |id, label, value: Density| Choice {
            id,
            label,
            selected: density == value,
            shortcut: (density != value).then(|| density_keys.clone()).flatten(),
            on_pick: Box::new(move |this: &mut Shell, _, cx| {
                if this.row_options().density != value {
                    this.toggle_density(cx);
                }
            }),
        };
        let theme_choice = |id, label, value: AppearanceSetting| Choice {
            id,
            label,
            selected: setting == value,
            shortcut: theme_keys(value),
            on_pick: Box::new(move |this: &mut Shell, _, cx| this.set_appearance(value, cx)),
        };
        let sidebar_choice = |id, label, open: bool| Choice {
            id,
            label,
            selected: sidebar_open == open,
            shortcut: (sidebar_open != open)
                .then(|| sidebar_keys.clone())
                .flatten(),
            on_pick: Box::new(move |this: &mut Shell, window, cx| {
                if this.sidebar_open(window) != open {
                    this.toggle_sidebar(window, cx);
                }
            }),
        };
        let groups: [(&str, Vec<Choice>); 3] = [
            (
                "Spacing",
                vec![
                    density_choice("comfortable", "Comfortable", Density::Comfortable),
                    density_choice("compact", "Compact", Density::Compact),
                ],
            ),
            (
                "Theme",
                vec![
                    theme_choice("system", "Match system", AppearanceSetting::System),
                    theme_choice("light", "Light", AppearanceSetting::Light),
                    theme_choice("dark", "Dark", AppearanceSetting::Dark),
                ],
            ),
            (
                "Sidebar",
                vec![
                    sidebar_choice("shown", "Shown", true),
                    sidebar_choice("hidden", "Hidden", false),
                ],
            ),
        ];

        let hover = menu.hover;
        let body = v_flex().children(groups.into_iter().enumerate().map(
            |(gi, (heading, choices))| {
                v_flex()
                    .id(("settings-group", gi))
                    .role(Role::Group)
                    .aria_label(heading)
                    .when(gi > 0, |g| {
                        g.mt_1().pt_1().border_t_1().border_color(menu.border)
                    })
                    .child(
                        div()
                            .px_2()
                            .pt_1p5()
                            .pb_1()
                            .text_role(&ui.caption)
                            .font_weight(ui.caption.strong())
                            .text_color(menu.heading)
                            .child(heading),
                    )
                    .children(choices.into_iter().map(|choice| {
                        let pick = choice.on_pick;
                        h_flex()
                            .id(choice.id)
                            .role(Role::MenuItemRadio)
                            .aria_label(choice.label)
                            .aria_toggled(if choice.selected {
                                Toggled::True
                            } else {
                                Toggled::False
                            })
                            .when_some(choice.shortcut.clone(), |row, keys| {
                                row.aria_keyshortcuts(keys)
                            })
                            .h(px(30.))
                            .px_2()
                            .gap_2()
                            .rounded(row_radius)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .child(div().flex_none().w(px(16.)).when(choice.selected, |d| {
                                d.child(
                                    Icon::new(IconName::Check)
                                        .size(px(16.))
                                        .text_color(menu.check),
                                )
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .text_role(&ui.body)
                                    .text_color(menu.text)
                                    .child(choice.label),
                            )
                            .when_some(choice.shortcut, |row, keys| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_role(&ui.caption)
                                        .text_color(menu.shortcut)
                                        .child(keys),
                                )
                            })
                            .on_click(
                                cx.listener(move |this, _, window, cx| pick(this, window, cx)),
                            )
                    }))
            },
        ));

        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    // Any click outside the menu closes it, and goes no
                    // further: a press on the View button while open closes
                    // the menu rather than reaching the button and
                    // reopening it.
                    div()
                        .id("settings-dismiss")
                        .role(Role::Button)
                        .aria_label("Close settings")
                        .on_a11y_action(AccessibleAction::Click, {
                            let this = cx.entity().downgrade();
                            move |_, _, cx| {
                                this.update(cx, |this, cx| this.close_settings(cx)).ok();
                            }
                        })
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| this.close_settings(cx)),
                        ),
                )
                .child(
                    v_flex()
                        .id("settings-menu")
                        .role(Role::Menu)
                        .aria_label("View settings")
                        .occlude()
                        .absolute()
                        .right(px(8.))
                        .bottom(bottom)
                        .w(px(WIDTH))
                        .p_1()
                        .rounded(radius)
                        .bg(menu.background)
                        .border_1()
                        .border_color(menu.border)
                        .shadow_lg()
                        .child(body),
                ),
        )
    }
}

impl Shell {
    pub(crate) fn set_appearance(&mut self, value: AppearanceSetting, cx: &mut Context<Self>) {
        crate::theme::set_appearance(value, cx);
        self.set_appearance_setting(value, cx);
    }
}
