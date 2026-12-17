//! The dialog shown when the account's local mail can't be opened
//! (`docs/local-store.md`, "Updating the store"): without it the app would
//! look signed out, or empty.

use std::fmt;

use gpui_kit::*;

use crate::confirm::Confirm;
use crate::shell::Shell;

const DOWNLOADS: &str = "https://narwhal.at/download/";

/// Why [`crate::account::Config::account`] could not open the local mail.
#[derive(Debug)]
pub struct OpenFailure {
    /// A newer Narwhal wrote it: only an update helps.
    newer: bool,
    /// Short and safe to show: no mail.
    reason: String,
}

impl From<mailcache::Error> for OpenFailure {
    fn from(error: mailcache::Error) -> Self {
        Self {
            newer: matches!(error, mailcache::Error::Newer { .. }),
            reason: error.to_string(),
        }
    }
}

impl fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the local store could not be opened: {}", self.reason)
    }
}

impl OpenFailure {
    fn title(&self) -> &'static str {
        if self.newer {
            "Your mail needs a newer Narwhal"
        } else {
            "Your mail couldn’t be opened"
        }
    }

    fn text(&self) -> Vec<SharedString> {
        if self.newer {
            return vec![
                "A newer version of Narwhal last opened the mail on this device, and this one can’t read it.".into(),
                "Nothing was changed. Install the newest version to open it.".into(),
            ];
        }
        vec![
            self.reason.clone().into(),
            "Narwhal hasn’t deleted anything. Quit and open it again; if this keeps happening, the log has the details.".into(),
        ]
    }

    fn buttons(&self) -> &'static [(&'static str, bool)] {
        if self.newer {
            &[("Close", false), ("Get the newest version", false)]
        } else {
            &[("Close", false)]
        }
    }
}

impl Shell {
    pub(crate) fn show_open_failure(&mut self, failure: &OpenFailure, cx: &mut Context<Self>) {
        // It takes the keys: no menu or palette over it.
        self.settings_open = false;
        self.palette_mode = None;
        self.notify_error(failure.title(), cx);
        // The sign-in screen is what is left: it must not read as signed out.
        self.welcome_error = Some(format!("{}. You’re still signed in.", failure.title()).into());
        let this = cx.entity().downgrade();
        self.open_failure = Some(Confirm::new(
            failure.title(),
            failure.text(),
            failure.buttons(),
            move |answer, window, cx| {
                this.update(cx, |this, cx| {
                    this.open_failure = None;
                    if answer == Some(1) {
                        if this.updates.is_some() {
                            this.check_for_update(true, cx);
                        } else {
                            cx.open_url(DOWNLOADS);
                        }
                    }
                    this.list_focus.focus(window, cx);
                    cx.notify();
                })
                .ok();
            },
            cx,
        ));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::OpenFailure;

    #[test]
    fn only_a_newer_store_asks_for_an_update() {
        let newer = OpenFailure::from(mailcache::Error::Newer { found: 9, known: 5 });
        assert_eq!(newer.buttons().len(), 2);
        assert!(newer.title().contains("newer"));
        let other = OpenFailure::from(mailcache::Error::Recovery("broken".into()));
        assert_eq!(other.buttons().len(), 1);
        assert!(other.text()[0].contains("broken"));
    }
}
