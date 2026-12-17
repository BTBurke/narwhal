//! What the Linux desktop around the app offers, asked over the session bus.

use std::collections::HashMap;
use std::time::Duration;

use zbus::blocking::connection::Builder;
use zbus::blocking::fdo::DBusProxy;
use zbus::zvariant::Value;

/// The Secret Service: GNOME Keyring, KWallet, KeePassXC.
const SECRETS: &str = "org.freedesktop.secrets";
/// Launch waits for the answer, so a stuck bus may not hold it for long.
const TIMEOUT: Duration = Duration::from_secs(2);

fn session_bus() -> zbus::Result<zbus::blocking::Connection> {
    Builder::session()?.method_timeout(TIMEOUT).build()
}

/// Whether there is a keyring to keep the sign-in in: one that runs, or one
/// the bus can start. No session bus means none. A bus that doesn't answer
/// counts as having one, so a slow login doesn't move anybody's sign-in.
pub(crate) fn has_keyring() -> bool {
    let Ok(bus) = session_bus() else {
        return false;
    };
    let Ok(proxy) = DBusProxy::new(&bus) else {
        return true;
    };
    let lists = [proxy.list_names(), proxy.list_activatable_names()];
    lists.into_iter().any(|names| match names {
        Ok(names) => names.iter().any(|name| name.as_str() == SECRETS),
        Err(_) => true,
    })
}

/// Show a desktop notification, for when the app has no window to say it in.
/// Best effort: a desktop without notifications shows nothing.
pub(crate) fn notify(summary: &str, body: &str) {
    let Ok(bus) = session_bus() else {
        return;
    };
    let hints = HashMap::<&str, Value<'_>>::from([("desktop-entry", "at.narwhal.Narwhal".into())]);
    let _ = bus.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        "Notify",
        &(
            "Narwhal",
            0u32,
            "at.narwhal.Narwhal",
            summary,
            body,
            Vec::<&str>::new(),
            hints,
            -1i32,
        ),
    );
}
