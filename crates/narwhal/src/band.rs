//! The band across the top of the window: our replacement for
//! gpui-component's `TitleBar`.
//!
//! The stock bar paints its window controls in the theme's main text
//! colour, which disappears on a coloured band, and its height is fixed.
//! This one takes every colour and the height from the `titleBar` tokens and
//! keeps the stock behaviour: drag to move, double-click to maximise, the
//! window menu on right-click (Linux), and themed window controls where the
//! window draws its own decorations. On macOS it leaves room for the
//! traffic lights.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::ActiveTokens as _;
use crate::theme::color::alpha;

#[cfg(target_os = "macos")]
const LEADING: Pixels = px(80.);
#[cfg(not(target_os = "macos"))]
const LEADING: Pixels = px(0.);

#[derive(IntoElement)]
pub struct Band {
    children: Vec<AnyElement>,
    /// Asked by the close button: whether the window may close.
    may_close: MayClose,
    /// Draw over what is below: no ground or border, controls in this
    /// colour.
    overlay: Option<Hsla>,
}

type MayClose = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

impl Band {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
            may_close: Rc::new(|_, _| true),
            overlay: None,
        }
    }

    /// A clear band over a screen that paints its own ground.
    pub fn overlay(mut self, ink: Hsla) -> Self {
        self.overlay = Some(ink);
        self
    }

    /// Ask `may_close` before the close button closes the window. The
    /// platform's own close asks `Window::on_window_should_close` instead.
    pub fn on_close(mut self, may_close: impl Fn(&mut Window, &mut App) -> bool + 'static) -> Self {
        self.may_close = Rc::new(may_close);
        self
    }
}

impl ParentElement for Band {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

struct DragState {
    should_move: bool,
}

impl Render for DragState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RenderOnce for Band {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.tokens();
        let mut tb = t.components.title_bar.clone();
        let name = if self.overlay.is_some() {
            "Window"
        } else {
            "Mail"
        };
        if let Some(ink) = self.overlay {
            tb.background = transparent_black();
            tb.border = transparent_black();
            tb.text = ink;
            tb.icon = ink;
        }
        let height = t.density.title_bar_height;
        let state = window.use_state(cx, |_, _| DragState { should_move: false });
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let is_linux = cfg!(target_os = "linux");

        h_flex()
            .id("band")
            // The band's controls group under one name; the drag area itself
            // has no role.
            .role(Role::Toolbar)
            .aria_label(name)
            .flex_none()
            .w_full()
            .h(height)
            .pl(LEADING)
            .bg(tb.background)
            .text_color(tb.text)
            .border_b_1()
            .border_color(tb.border)
            .when(is_linux, |this| {
                this.on_double_click(|_, window, _| window.zoom_window())
            })
            .when(cfg!(target_os = "macos"), |this| {
                this.on_double_click(|_, window, _| window.titlebar_double_click())
            })
            .on_mouse_down(
                MouseButton::Left,
                window.listener_for(&state, |state, _, window, _| {
                    state.should_move = !window.default_prevented();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                window.listener_for(&state, |state, _, _, _| state.should_move = false),
            )
            .on_mouse_down_out(window.listener_for(&state, |state, _, _, _| {
                state.should_move = false;
            }))
            .on_mouse_move(window.listener_for(
                &state,
                |state, event: &MouseMoveEvent, window, _| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        state.should_move = false;
                    } else if state.should_move {
                        state.should_move = false;
                        window.start_window_move();
                    }
                },
            ))
            .when(is_linux && client_decorated, |this| {
                this.on_mouse_down(MouseButton::Right, |ev, window, _| {
                    window.show_window_menu(ev.position)
                })
            })
            .child(
                h_flex()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .window_control_area(WindowControlArea::Drag)
                    .children(self.children),
            )
            .when(is_linux && client_decorated, |this| {
                this.child(controls(window, tb.icon, tb.close_hover, self.may_close))
            })
    }
}

/// Minimise, maximise and close, in the band's colours. Only drawn when the
/// window decorates itself; a window manager's own frame already has them.
fn controls(
    window: &Window,
    icon: Hsla,
    close_hover: Hsla,
    may_close: MayClose,
) -> impl IntoElement {
    let supported = window.window_controls();
    let hover = alpha(icon, 0.14);
    // One hover per element: gpui asserts (in debug builds) if it is set
    // twice, so the glyph colour on hover is passed in, not added later.
    // The press is held back from the band (so it doesn't start a window
    // move); assistive technology's click action calls `on_click` directly.
    let button =
        |id: &'static str, label: &'static str, name: IconName, hover: Hsla, hover_text: Hsla| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .h_full()
                .w(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(icon)
                .hover(move |s| s.bg(hover).text_color(hover_text))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .child(Icon::new(name).small())
        };
    h_flex()
        .h_full()
        .flex_none()
        .when(supported.minimize, |this| {
            this.child(
                button(
                    "minimize",
                    "Minimize",
                    IconName::WindowMinimize,
                    hover,
                    icon,
                )
                .on_click(|_, window, _| window.minimize_window()),
            )
        })
        .when(supported.maximize, |this| {
            let (label, name) = if window.is_maximized() {
                ("Restore", IconName::WindowRestore)
            } else {
                ("Maximize", IconName::WindowMaximize)
            };
            this.child(
                button("maximize", label, name, hover, icon)
                    .on_click(|_, window, _| window.zoom_window()),
            )
        })
        .child(
            button(
                "close",
                "Close",
                IconName::WindowClose,
                close_hover,
                gpui_kit::white(),
            )
            .on_click(move |_, window, cx| {
                if may_close(window, cx) {
                    window.remove_window();
                }
            }),
        )
}
