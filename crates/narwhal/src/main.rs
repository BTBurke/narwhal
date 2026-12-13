//! Design-spike shell. The three-pane layout, theming and synthetic data are
//! tracked in the `bug` tracker under the "Design spike" issue.

mod account;
mod assets;
mod band;
mod comail_dev;
mod commands;
mod eml;
mod empty;
mod keymap;
mod layout_state;
mod mail_body;
mod message_list;
mod palette;
mod projection;
mod reader;
mod reader_timing;
mod remote_images;
mod settings_menu;
mod shell;
mod shell_commands;
mod sidebar;
mod theme;

use std::rc::Rc;
use std::time::Instant;

use fixtures::GenerateOptions;
use gpui_kit::component::TitleBar;
use gpui_kit::*;

use crate::keymap::Keymap;
use crate::layout_state::LayoutState;
use crate::shell::Shell;

fn main() {
    let started = Instant::now();
    // A signed-in account replaces the synthetic mailbox: its warm cache is
    // projected before the window opens and syncs in the background. With no
    // account this is exactly the synthetic app as before.
    let mut account = account::Account::open();
    let mut store = if account.is_some() {
        fixtures::empty()
    } else {
        let store = fixtures::generate(&GenerateOptions::default());
        eprintln!(
            "synthetic mail: {} messages in {:?}",
            store.messages().len(),
            started.elapsed()
        );
        store
    };
    if let Some(dir) = eml::dir_from_args() {
        let started = Instant::now();
        let messages = eml::load(&dir);
        eprintln!(
            "eml: {} messages from {} in {:?}",
            messages.len(),
            dir.display(),
            started.elapsed()
        );
        store.import("Test mail", messages);
    }
    if let Some(handle) = comail_dev::handle_from_args() {
        let started = Instant::now();
        match comail_dev::load(&handle) {
            Ok(folders) => {
                let account = store.import(&format!("comail {handle}"), Vec::new());
                for folder in folders {
                    store.import_into(Some(account), &folder.name, folder.messages);
                }
                eprintln!("comail: loaded {handle} in {:?}", started.elapsed());
            }
            Err(err) => eprintln!("comail: {handle}: {err:#}"),
        }
    }
    let account = account.take().map(|mut account| {
        let started = Instant::now();
        match account.project(&mut store) {
            Ok(()) => eprintln!("comail: local mail ready in {:?}", started.elapsed()),
            Err(err) => eprintln!("comail: the local store could not be read: {err}"),
        }
        account.start()
    });
    let store = Rc::new(store);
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
            let keymap = Rc::new(Keymap::load());
            for err in keymap.install(None, cx) {
                eprintln!("config: {err}");
            }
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
                app_id: Some("at.narwhal.Narwhal".into()),
                // Draw our own frame on Linux; compositors that insist on
                // server-side decorations get the same title bar inside theirs.
                window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
                // The bar is ours; the title is for task switchers and docks.
                titlebar: Some(TitlebarOptions {
                    title: Some("Narwhal".into()),
                    // Centred on the 60 px band.
                    traffic_light_position: Some(point(px(16.), px(23.))),
                    ..TitleBar::title_bar_options()
                }),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Shell::new(store, account, layout, keymap, window, cx))
            })
            .expect("failed to open window");
            cx.activate(true);
        });
}
