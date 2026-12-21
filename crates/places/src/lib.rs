//! Where Narwhal keeps its state.
//!
//! Everything the app and `mailsync` write to disk is found through [`home`]:
//! settings under [`Home::config`], accounts, logs, reports and downloaded
//! updates under [`Home::data`]. Nothing else asks the platform for a
//! directory.
//!
//! Which home a run gets:
//!
//! - `NARWHAL_HOME=DIR` puts everything under `DIR` (`DIR/config`,
//!   `DIR/data`), whatever the build. Tests, a second account, a release build
//!   run from a checkout.
//! - A debug build (`just dev`, `cargo run`) without it uses `.dev-home/` in
//!   the checkout it was built from, so each jj workspace has its own and none
//!   touches the installed app's database or config. `just dev-reset` wipes it.
//! - A release build without it uses the platform's directories: on Linux
//!   `~/.config/narwhal` and `~/.local/share/narwhal`.
//!
//! A home of its own (the first two) also keeps its secrets (the install key,
//! sign-ins) in files under it rather than the OS keyring, which is shared by
//! every build: see [`Home::secrets_in_files`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The variable that moves every directory under one.
pub const HOME_VAR: &str = "NARWHAL_HOME";

/// A debug build's home when [`HOME_VAR`] isn't set: `.dev-home/` at the top
/// of the checkout this crate was built in.
const DEV_HOME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.dev-home");

/// Where this run keeps its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    config: PathBuf,
    data: PathBuf,
    kind: Kind,
}

/// Which rule chose a [`Home`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The platform's directories: an installed build.
    Platform,
    /// A debug build's `.dev-home/` in its checkout.
    Dev,
    /// [`HOME_VAR`] named it.
    Override,
}

impl Home {
    /// Everything under `root`: `root/config` and `root/data`.
    pub fn under(root: impl AsRef<Path>, kind: Kind) -> Home {
        let root = root.as_ref();
        Home {
            config: root.join("config"),
            data: root.join("data"),
            kind,
        }
    }

    /// Settings the user edits or the app remembers: `config.toml`,
    /// `layout.json`.
    pub fn config(&self) -> &Path {
        &self.config
    }

    /// Everything else: accounts, logs, reports, updates.
    pub fn data(&self) -> &Path {
        &self.data
    }

    /// Which rule chose this home.
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// One directory per signed-in account, and the file-kept secrets.
    pub fn accounts(&self) -> PathBuf {
        self.data.join("accounts")
    }

    /// The app's log files.
    pub fn logs(&self) -> PathBuf {
        self.data.join("logs")
    }

    /// Problem reports not sent yet.
    pub fn reports(&self) -> PathBuf {
        self.data.join("reports")
    }

    /// Downloaded updates.
    pub fn updates(&self) -> PathBuf {
        self.data.join("update")
    }

    /// Whether secrets stay in files under this home instead of the OS
    /// keyring. The keyring is one per user, shared by every build, so only
    /// the installed app's home uses it.
    pub fn secrets_in_files(&self) -> bool {
        self.kind != Kind::Platform
    }
}

/// This run's home, worked out once. `None` only when it is a release build
/// with no [`HOME_VAR`] on a platform with no home directory.
pub fn home() -> Option<&'static Home> {
    static HOME: OnceLock<Option<Home>> = OnceLock::new();
    HOME.get_or_init(|| resolve(std::env::var_os(HOME_VAR), cfg!(debug_assertions), platform))
        .as_ref()
}

fn platform() -> Option<Home> {
    Some(Home {
        config: dirs::config_dir()?.join("narwhal"),
        data: dirs::data_dir()?.join("narwhal"),
        kind: Kind::Platform,
    })
}

fn resolve(
    var: Option<OsString>,
    debug: bool,
    platform: impl FnOnce() -> Option<Home>,
) -> Option<Home> {
    match var.filter(|value| !value.is_empty()) {
        Some(root) => Some(Home::under(absolute(PathBuf::from(root)), Kind::Override)),
        None if debug => Some(Home::under(normal(Path::new(DEV_HOME)), Kind::Dev)),
        None => platform(),
    }
}

/// A relative `NARWHAL_HOME` is taken from the working directory at start, so
/// a later `chdir` can't move it.
fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return path;
    }
    match std::env::current_dir() {
        Ok(dir) => dir.join(path),
        Err(_) => path,
    }
}

/// `DEV_HOME` without its `..`, for the paths the app logs and shows.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> Option<Home> {
        Some(Home {
            config: "/home/u/.config/narwhal".into(),
            data: "/home/u/.local/share/narwhal".into(),
            kind: Kind::Platform,
        })
    }

    #[test]
    fn the_variable_wins_in_any_build() {
        for debug in [false, true] {
            let home = resolve(Some("/tmp/nh".into()), debug, installed).unwrap();
            assert_eq!(home.config(), Path::new("/tmp/nh/config"));
            assert_eq!(home.accounts(), Path::new("/tmp/nh/data/accounts"));
            assert_eq!(home.kind(), Kind::Override);
            assert!(home.secrets_in_files());
        }
    }

    #[test]
    fn an_empty_variable_is_unset() {
        let home = resolve(Some("".into()), false, installed).unwrap();
        assert_eq!(home.kind(), Kind::Platform);
    }

    #[test]
    fn a_release_build_uses_the_platform() {
        let home = resolve(None, false, installed).unwrap();
        assert_eq!(home.data(), Path::new("/home/u/.local/share/narwhal"));
        assert_eq!(home.logs(), Path::new("/home/u/.local/share/narwhal/logs"));
        assert!(!home.secrets_in_files());
    }

    #[test]
    fn a_debug_build_stays_in_its_checkout() {
        let home = resolve(None, true, || panic!("never the platform")).unwrap();
        assert_eq!(home.kind(), Kind::Dev);
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        assert_eq!(home.data(), checkout.join(".dev-home").join("data"));
        assert!(home.secrets_in_files());
    }

    #[test]
    fn a_relative_variable_is_made_absolute() {
        let home = resolve(Some("rel".into()), false, installed).unwrap();
        assert!(home.data().is_absolute());
        assert!(home.data().ends_with("rel/data"));
    }
}
