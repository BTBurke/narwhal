//! Design-spike shell. The three-pane layout, theming and synthetic data are
//! tracked in the `bug` tracker under the "Design spike" issue.

mod assets;
mod empty;
mod layout_state;
mod message_list;
mod reader;
mod shell;
mod sidebar;
mod theme;

use std::rc::Rc;
use std::time::Instant;

use fixtures::GenerateOptions;
use gpui_kit::component::TitleBar;
use gpui_kit::*;

use crate::layout_state::LayoutState;
use crate::shell::{Shell, ToggleDensity, ToggleSidebar};

actions!(app, [Quit]);

fn main() {
    let started = Instant::now();
    let store = Rc::new(fixtures::generate(&GenerateOptions::default()));
    eprintln!(
        "synthetic mail: {} messages in {:?}",
        store.messages().len(),
        started.elapsed()
    );
    let layout = LayoutState::load();

    gpui_kit::application()
        .with_assets(assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::init(cx);
            cx.bind_keys([
                // `KeyBinding::new` can't resolve gpui's `secondary-` alias.
                KeyBinding::new(
                    if cfg!(target_os = "macos") {
                        "cmd-\\"
                    } else {
                        "ctrl-\\"
                    },
                    ToggleSidebar,
                    Some("Shell"),
                ),
                KeyBinding::new(
                    if cfg!(target_os = "macos") {
                        "cmd-shift-d"
                    } else {
                        "ctrl-shift-d"
                    },
                    ToggleDensity,
                    Some("Shell"),
                ),
                KeyBinding::new(
                    if cfg!(target_os = "macos") {
                        "cmd-q"
                    } else {
                        "ctrl-q"
                    },
                    Quit,
                    None,
                ),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let window_bounds = layout.window_bounds().unwrap_or_else(|| {
                WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(800.)), cx))
            });
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                window_min_size: Some(size(px(640.), px(420.))),
                app_id: Some("email-client".into()),
                // Draw our own frame on Linux; compositors that insist on
                // server-side decorations get the same title bar inside theirs.
                window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
                // The bar is ours; the title is for task switchers and docks.
                titlebar: Some(TitlebarOptions {
                    title: Some("Mail".into()),
                    ..TitleBar::title_bar_options()
                }),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Shell::new(store, layout, window, cx))
            })
            .expect("failed to open window");
            cx.activate(true);
        });
}
