//! The OS's "reduce motion" setting, read once at startup. gpui doesn't ask
//! for it, so we do; everything that moves checks [`App::reduce_motion`].

use std::process::Command;

use gpui_kit::App;

/// Ask the OS in the background and tell gpui.
pub fn follow_os(cx: &mut App) {
    cx.spawn(async move |cx| {
        let reduce = cx
            .background_executor()
            .spawn(async { os_reduces_motion() })
            .await;
        if reduce {
            tracing::info!("the OS asks for reduced motion");
            cx.update(|cx| cx.set_reduce_motion(true));
        }
    })
    .detach();
}

/// No answer (another desktop, a missing tool) means motion stays on.
fn os_reduces_motion() -> bool {
    let (program, args, reduced) = if cfg!(target_os = "macos") {
        (
            "defaults",
            ["read", "com.apple.universalaccess", "reduceMotion"],
            "1",
        )
    } else {
        (
            "gsettings",
            ["get", "org.gnome.desktop.interface", "enable-animations"],
            "false",
        )
    };
    Command::new(program)
        .args(args)
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == reduced)
}
