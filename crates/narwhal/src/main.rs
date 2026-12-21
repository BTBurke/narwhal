//! Design-spike shell. The three-pane layout, theming and synthetic data are
//! tracked in the `bug` tracker under the "Design spike" issue.

mod account;
mod account_commands;
mod account_dialog;
mod account_picker;
mod announcer;
mod assets;
mod band;
mod build_info;
mod commands;
mod compose_window;
mod confirm;
mod connection_details;
mod connection_status;
mod drag;
mod eml;
mod empty;
mod empty_trash_dialog;
mod identity;
mod keymap;
mod layout_state;
#[cfg(target_os = "linux")]
mod linux_desktop;
mod mail_body;
mod message_list;
mod message_window;
mod motion;
mod palette;
mod popup_menu;
mod problem_dialog;
mod problems;
mod projection;
mod reader;
mod reader_timing;
mod remote_images;
mod search;
mod settings_menu;
mod shell;
mod shell_commands;
mod sidebar;
mod sign_in_scene;
mod sign_in_screen;
mod spoken;
mod store_dialog;
mod theme;
mod updates;

use std::rc::Rc;
use std::time::Instant;

use fixtures::GenerateOptions;
use gpui_kit::component::TitleBar;
use gpui_kit::*;

use crate::keymap::Keymap;
use crate::layout_state::LayoutState;
use crate::shell::Shell;

fn main() {
    // What the updater runs to see that a new version starts here.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("narwhal {}", build_info::version());
        return;
    }
    let started = Instant::now();
    let is_debug = debug_enabled();
    let home = places::home();
    let data_dir = home.map(|home| home.data().to_path_buf());
    let log_file = home.map(|home| home.logs().join("narwhal.log"));
    if let Some(path) = &log_file {
        eprintln!("narwhal: logging to {}", path.display());
    }
    if let Err(error) = applog::init(applog::Options {
        debug: is_debug,
        file: log_file.clone(),
        stderr: true,
    }) {
        eprintln!("narwhal: could not start logging: {error}");
    }
    let installs = build_info::installs().unwrap_or_default();
    let data_dir_text = data_dir
        .as_ref()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    let log_text = log_file
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    tracing::info!(
        version = build_info::version(),
        home = ?home.map(places::Home::kind),
        installs = %installs,
        data_dir = %data_dir_text,
        log = %log_text,
        debug_on = is_debug,
        "narwhal starting"
    );
    let updates = updates::Updates::at_launch();
    let too_old = updates.as_ref().is_some_and(updates::Updates::too_old);
    // With an install service (NARWHAL_INSTALLS, or a release build's
    // default) the app shows comail mail: the stored account's warm cache is
    // projected before the window opens and syncs in the background, or the
    // sign-in screen shows. The keyring is not read here.
    // Without one this is exactly the synthetic app as before.
    let comail = account::Config::from_env();
    // A stored sign-in whose comail mailbox the user added opens at once; one
    // they haven't added yet goes through discovery after the window opens
    // (`docs/signing-in.md`, "Adding an account").
    let mut discover = None;
    let mut added_address = None;
    let mut open_failure = None;
    let mut account = match (
        comail.as_ref(),
        comail.as_ref().and_then(account::Config::restore_signed),
    ) {
        (Some(config), Some(signed)) => match config.added(&signed.did) {
            Some(added) => {
                added_address = added.address;
                config
                    .account(signed)
                    .map_err(|failure| {
                        tracing::error!(reason = %failure, "the account could not be opened");
                        open_failure = Some(failure);
                    })
                    .ok()
            }
            None => {
                discover = Some(signed);
                None
            }
        },
        _ => None,
    };
    let mut store = if comail.is_some() {
        fixtures::empty()
    } else {
        let mut store = fixtures::generate(&GenerateOptions::default());
        // A big folder tree, to try the folder lists at scale.
        if let Some(count) = std::env::var("MAIL_SYNTHETIC_FOLDERS")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
        {
            fixtures::add_folder_tree(&mut store, count);
        }
        tracing::info!(
            messages = store.messages().len(),
            ms = started.elapsed().as_millis() as u64,
            "synthetic mail"
        );
        store
    };
    if let Some(dir) = eml::dir_from_args() {
        let started = Instant::now();
        let messages = eml::load(&dir);
        tracing::info!(
            messages = messages.len(),
            dir = %dir.display(),
            ms = started.elapsed().as_millis() as u64,
            "eml loaded"
        );
        store.import("Test mail", messages);
    }
    let keymap = Rc::new(Keymap::load());
    let account = account.take().map(|mut account| {
        let started = Instant::now();
        let address = keymap.address.clone().or(added_address.clone());
        match account.project(&mut store, address.as_deref()) {
            Ok(()) => tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                "local mail projected"
            ),
            Err(err) => tracing::error!(error = %err, "the local store could not be read"),
        }
        account.start(!too_old)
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
                    // Fredoka (SIL OFL 1.1, assets/fonts/Fredoka-OFL.txt):
                    // the wordmark's face, for the sign-in headlines.
                    include_bytes!("../assets/fonts/Fredoka-700.ttf")
                        .as_slice()
                        .into(),
                ])
                .expect("bundled fonts load");
            theme::init(layout.appearance, layout.text_scale, cx);
            motion::follow_os(cx);
            for err in keymap.install(None, cx) {
                tracing::warn!(error = %err, "keymap");
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let restored = layout.window_bounds();
            let window_bounds = restored.unwrap_or_else(|| {
                WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(800.)), cx))
            });
            let (state, rect) = match window_bounds {
                WindowBounds::Windowed(rect) => ("windowed", rect),
                WindowBounds::Maximized(rect) => ("maximized", rect),
                WindowBounds::Fullscreen(rect) => ("fullscreen", rect),
            };
            tracing::info!(
                source = if restored.is_some() {
                    "saved"
                } else {
                    "default"
                },
                state,
                width = f32::from(rect.size.width),
                height = f32::from(rect.size.height),
                "opening the window"
            );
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
            // gpui's Linux backends take a maximized `WindowBounds` only as
            // the size to open at, so ask the compositor once it's open.
            let maximize =
                cfg!(target_os = "linux") && matches!(window_bounds, WindowBounds::Maximized(_));
            gpui_kit::open_window(options, cx, move |window, cx| {
                if maximize && !window.is_maximized() {
                    window.zoom_window();
                }
                cx.new(|cx| {
                    Shell::new(
                        store,
                        comail,
                        shell::Startup {
                            account,
                            discover,
                            added_address,
                            open_failure,
                            updates,
                        },
                        layout,
                        keymap,
                        window,
                        cx,
                    )
                })
            })
            .unwrap_or_else(|error| no_window(&error));
            cx.activate(true);
        });
}

/// The main window couldn't be opened, so say why where the user may see it
/// and quit. On Linux that is nearly always a missing or broken graphics
/// driver, and a launch from the app menu shows no terminal.
fn no_window(error: &anyhow::Error) -> ! {
    tracing::error!(error = %format!("{error:#}"), "the window could not be opened");
    let help = if cfg!(target_os = "linux") {
        "It needs a working Vulkan graphics driver. \
         What to install: https://narwhal.at/docs/install/#if-narwhal-doesnt-start-on-linux"
    } else {
        "Please report it: https://tangled.org/rtw.run/narwhal/issues"
    };
    eprintln!("narwhal: could not open a window: {error:#}\n{help}");
    #[cfg(target_os = "linux")]
    linux_desktop::notify("Narwhal couldn’t open its window", help);
    std::process::exit(1)
}

fn debug_enabled() -> bool {
    std::env::args().any(|arg| arg == "--debug")
        || std::env::var("MAIL_DEBUG").is_ok_and(|value| {
            !value.is_empty() && value != "0" && !value.eq_ignore_ascii_case("false")
        })
}
