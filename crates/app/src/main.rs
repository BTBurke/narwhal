//! Design-spike shell. The three-pane layout, theming and synthetic data are
//! tracked in the `bug` tracker under the "Design spike" issue.

mod assets;
mod band;
mod empty;
mod layout_state;
mod message_list;
mod reader;
mod settings_menu;
mod shell;
mod sidebar;
mod theme;

use std::rc::Rc;
use std::time::Instant;

use fixtures::GenerateOptions;
use gpui_kit::component::TitleBar;
use gpui_kit::*;

use crate::layout_state::LayoutState;
use crate::shell::{
    CloseMenu, CycleAppearance, Shell, TextLarger, TextReset, TextSmaller, ToggleDensity,
    ToggleSidebar,
};

actions!(app, [Quit]);

/// `KeyBinding::new` can't resolve gpui's `secondary-` alias.
macro_rules! secondary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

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
            // Inter (SIL OFL 1.1, assets/fonts/OFL.txt), the themes' default
            // face, so Linux and macOS render the same letterforms.
            cx.text_system()
                .add_fonts(vec![
                    include_bytes!("../assets/fonts/Inter-400.ttf")
                        .as_slice()
                        .into(),
                    include_bytes!("../assets/fonts/Inter-500.ttf")
                        .as_slice()
                        .into(),
                    include_bytes!("../assets/fonts/Inter-600.ttf")
                        .as_slice()
                        .into(),
                    include_bytes!("../assets/fonts/Inter-700.ttf")
                        .as_slice()
                        .into(),
                ])
                .expect("bundled fonts load");
            theme::init(layout.appearance, layout.text_scale, cx);
            cx.bind_keys([
                KeyBinding::new("escape", CloseMenu, Some("Shell")),
                KeyBinding::new(secondary!("="), TextLarger, Some("Shell")),
                KeyBinding::new(secondary!("+"), TextLarger, Some("Shell")),
                KeyBinding::new(secondary!("-"), TextSmaller, Some("Shell")),
                KeyBinding::new(secondary!("0"), TextReset, Some("Shell")),
                KeyBinding::new(secondary!("shift-l"), CycleAppearance, Some("Shell")),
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
                    // Centred on the 60 px band.
                    traffic_light_position: Some(point(px(16.), px(23.))),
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
