//! The view settings menu: a gear in the status bar that opens upward over
//! the window, with the layout tweaks grouped under headings. Each option
//! shows a check when it is in effect and its keyboard shortcut.
//!
//! While open, a transparent layer over the whole window closes it on any
//! click outside (that click does nothing else), as does Escape or a second
//! press on the View button. Opening it takes the keyboard (`popup_menu.rs`):
//! j/k and the arrows move through the choices, Enter or space picks one.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::message_list::options::Density;
use crate::popup_menu::{self, MenuKey};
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
    pub(crate) fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(window, cx);
            return;
        }
        self.settings_open = true;
        self.connection_open = false;
        self.account_menu_open = false;
        // The cursor starts on the first choice in effect: the spacing.
        let cursor = self
            .settings_groups(window, cx)
            .into_iter()
            .flat_map(|(_, choices)| choices)
            .position(|c| c.selected)
            .unwrap_or(0);
        self.focus_menu(cursor, window, cx);
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            self.leave_menu(window, cx);
            cx.notify();
        }
    }

    fn settings_menu_key(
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
            MenuKey::Close => self.close_settings(window, cx),
            MenuKey::Move(by) => {
                let len = self
                    .settings_groups(window, cx)
                    .iter()
                    .map(|(_, c)| c.len())
                    .sum();
                self.menu_cursor = popup_menu::step(self.menu_cursor, by, len);
                cx.notify();
            }
            MenuKey::Pick => {
                let choice = self
                    .settings_groups(window, cx)
                    .into_iter()
                    .flat_map(|(_, choices)| choices)
                    .nth(self.menu_cursor);
                if let Some(choice) = choice {
                    (choice.on_pick)(self, window, cx);
                    cx.notify();
                }
            }
        }
    }

    /// The menu's choices under their headings, each with whether it is in
    /// effect, its keys, and what picking it does.
    fn settings_groups(&self, window: &Window, cx: &App) -> [(&'static str, Vec<Choice>); 3] {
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
        [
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
        ]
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
        let groups = self.settings_groups(window, cx);
        let focused = self.menu_focus.is_focused(window);
        let cursor = self.menu_cursor;
        // Each choice's place in the whole menu, for the cursor.
        let starts: Vec<usize> = groups
            .iter()
            .scan(0, |n, (_, c)| {
                let start = *n;
                *n += c.len();
                Some(start)
            })
            .collect();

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
                    .children(choices.into_iter().enumerate().map(|(ci, choice)| {
                        let pick = choice.on_pick;
                        let starts_ci = starts[gi] + ci;
                        let current = starts_ci == cursor;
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
                            .when(current, |row| row.aria_active_descendant())
                            .when(current && focused, |row| row.bg(hover))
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
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.menu_cursor = starts_ci;
                                pick(this, window, cx)
                            }))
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
                            move |_, window, cx| {
                                this.update(cx, |this, cx| this.close_settings(window, cx))
                                    .ok();
                            }
                        })
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
                        ),
                )
                .child(
                    v_flex()
                        .id("settings-menu")
                        .role(Role::Menu)
                        .aria_label("View settings")
                        .track_focus(&self.menu_focus)
                        .on_key_down(cx.listener(Self::settings_menu_key))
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
