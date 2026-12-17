//! Offering and installing a new version (`docs/deploying.md`, "Updates").
//!
//! The `update` crate does the work, on threads; this is when to ask, what
//! the dialog says, and when the app restarts. Only release builds have it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::*;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};
use update::{DOWNLOADS, Place, PublicKey, Release, Source, Staged, Version};

use crate::confirm::Confirm;
use crate::shell::{Pane, Shell};

/// Between checks while the app runs.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

type Buttons = &'static [(&'static str, bool)];

pub struct Updates {
    current: Version,
    source: Source,
    /// Where the downloads are, for people.
    downloads: String,
    /// What to replace, or why that can't be done.
    place: Result<Place, update::Error>,
    /// Keeps the last release file, for its minimum version.
    kept_in: Option<PathBuf>,
    latest: Option<Release>,
    step: Step,
    /// The version to ask about as soon as nothing else has the user.
    ask: bool,
    /// Already asked about in this run.
    asked: Option<Version>,
    pub(crate) dialog: Option<Confirm>,
}

enum Step {
    Offer,
    Downloading {
        got: u64,
        size: u64,
        cancelled: Arc<AtomicBool>,
    },
    /// Checked and unpacked: goes in at the restart, or when Narwhal quits.
    Ready(Staged),
    Failed(String),
}

enum Progress {
    Got(u64),
    Done(Result<Staged, String>),
}

impl Updates {
    /// `None` in a build that isn't a release. Ask at launch, while the
    /// running binary still has its path.
    pub fn at_launch(data_dir: Option<&Path>) -> Option<Self> {
        let current = crate::build_info::release()?;
        let downloads = std::env::var("NARWHAL_DOWNLOADS").unwrap_or_else(|_| DOWNLOADS.into());
        let source = Source::new(
            &downloads,
            PublicKey::built_in(),
            &crate::build_info::user_agent(),
        )
        .map_err(|error| warn!(error = %error, "updates are off"))
        .ok()?;
        let place = match std::env::current_exe() {
            Ok(exe) => Place::of(&exe),
            Err(_) => Place::of(Path::new("")),
        };
        match &place {
            Ok(place) => place.tidy(),
            Err(error) => info!(reason = %error, "this copy can't update itself"),
        }
        let kept_in = data_dir.map(|dir| dir.join("update"));
        let latest = kept_in
            .as_deref()
            .and_then(|dir| Release::load(dir, &PublicKey::built_in()));
        let mut updates = Self {
            current,
            source,
            downloads,
            place,
            kept_in,
            latest,
            step: Step::Offer,
            ask: false,
            asked: None,
            dialog: None,
        };
        // It isn't syncing, so say why now, even offline. Anything else
        // waits for the first check: the kept release may be withdrawn.
        updates.ask = updates.too_old();
        Some(updates)
    }

    /// Whether this version is too old to sync.
    pub fn too_old(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|release| release.refuses(&self.current))
    }

    fn newer(&self) -> Option<&Release> {
        self.latest
            .as_ref()
            .filter(|release| release.is_newer_than(&self.current))
    }

    /// The status bar's button, while there is something to do.
    pub fn label(&self) -> Option<String> {
        match &self.step {
            Step::Downloading { got, size, .. } => {
                Some(format!("Downloading update… {}%", percent(*got, *size)))
            }
            Step::Ready(_) => Some("Restart to update".into()),
            Step::Failed(_) | Step::Offer => self.newer().map(|_| "Update available".into()),
        }
    }

    /// What to do by hand when the app can't update itself.
    fn by_hand(&self) -> String {
        if cfg!(windows) {
            format!("Download it from {}/latest/", self.downloads)
        } else {
            format!("Run this in a terminal: {}", INSTALL)
        }
    }

    fn words(&self) -> Option<(String, Vec<SharedString>, Buttons)> {
        let release = self.newer()?;
        let version = &release.version;
        let have = format!("You have {}.", plain(&self.current));
        Some(match &self.step {
            Step::Offer => {
                let mut text: Vec<SharedString> = Vec::new();
                let title = if self.too_old() {
                    text.push("This version can no longer sync. The mail on this device still opens, and changes you make wait here until you update.".into());
                    "Narwhal needs an update".into()
                } else {
                    format!("Narwhal {version} is available")
                };
                match &self.place {
                    Ok(_) => {
                        text.push(have.into());
                        (
                            title,
                            text,
                            &[("Later", false), ("Update and restart", false)],
                        )
                    }
                    Err(why) => {
                        text.push(format!("{have} {why}.").into());
                        text.push(self.by_hand().into());
                        (title, text, &[("Later", false), (BY_HAND, false)])
                    }
                }
            }
            Step::Downloading { got, size, .. } => (
                format!("Updating to Narwhal {version}"),
                vec![
                    if got < size {
                        format!(
                            "Downloading… {} of {} MB",
                            megabytes(*got),
                            megabytes(*size)
                        )
                    } else {
                        "Checking the download…".to_owned()
                    }
                    .into(),
                ],
                &[("Cancel", false)],
            ),
            Step::Ready(_) => (
                format!("Narwhal {version} is ready"),
                vec!["It’s installed when Narwhal restarts, or the next time you quit.".into()],
                &[("Later", false), ("Restart now", false)],
            ),
            Step::Failed(why) => (
                "The update didn’t work".into(),
                vec![
                    format!("{why}.").into(),
                    format!(
                        "Nothing was changed: you still have {}.",
                        plain(&self.current)
                    )
                    .into(),
                    self.by_hand().into(),
                ],
                &[("Close", false), ("Try again", false), (BY_HAND, false)],
            ),
        })
    }
}

const INSTALL: &str = "curl -fsSL https://narwhal.at/install.sh | bash";
const BY_HAND: &str = if cfg!(windows) {
    "Open the download page"
} else {
    "Copy the command"
};

/// A version without its commit.
fn plain(version: &Version) -> String {
    let text = version.to_string();
    text.split('+').next().unwrap_or_default().to_owned()
}

fn percent(got: u64, size: u64) -> u64 {
    (got * 100).checked_div(size).unwrap_or(0).min(100)
}

fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1_000_000)
}

/// Run `work` on a thread of its own.
fn on_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> oneshot::Receiver<T> {
    let (done, result) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("update".into())
        .spawn(move || {
            let _ = done.send(work());
        });
    if spawned.is_err() {
        warn!("the update thread could not start");
    }
    result
}

impl Shell {
    /// Check now and every few hours.
    pub(crate) fn start_update_checks(&mut self, cx: &mut Context<Self>) {
        if self.updates.is_none() {
            return;
        }
        cx.spawn(async move |this, cx| {
            while this
                .update(cx, |this, cx| this.check_for_update(false, cx))
                .is_ok()
            {
                cx.background_executor().timer(EVERY).await;
            }
        })
        .detach();
    }

    /// Look for a newer version. With `asked` (the command), say so when
    /// there is none or it can't be told.
    pub(crate) fn check_for_update(&mut self, asked: bool, cx: &mut Context<Self>) {
        let Some(updates) = &self.updates else {
            if asked {
                self.notify_user("This build of Narwhal doesn’t update itself", cx);
            }
            return;
        };
        if matches!(updates.step, Step::Downloading { .. } | Step::Ready(_)) {
            if asked {
                self.show_update_dialog(cx);
            }
            return;
        }
        let source = updates.source.clone();
        let found = on_thread(move || source.newest());
        cx.spawn(async move |this, cx| {
            let Ok(found) = found.await else {
                return;
            };
            this.update(cx, |this, cx| this.update_found(found, asked, cx))
                .ok();
        })
        .detach();
    }

    fn update_found(
        &mut self,
        found: update::Result<Release>,
        asked: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(updates) = &mut self.updates else {
            return;
        };
        let release = match found {
            Ok(release) => release,
            Err(error) => {
                // Offline, most likely: the next check tries again.
                warn!(error = %error, "could not check for updates");
                if asked {
                    self.notify_error(format!("Could not check for updates: {error}"), cx);
                }
                return;
            }
        };
        if matches!(updates.step, Step::Downloading { .. } | Step::Ready(_)) {
            return;
        }
        if let Some(dir) = &updates.kept_in
            && let Err(error) = release.save(dir)
        {
            warn!(error = %error, "the release file could not be kept");
        }
        info!(newest = %release.version, minimum = %release.minimum, "checked for updates");
        updates.latest = Some(release);
        let version = updates.newer().map(|release| release.version.clone());
        match version {
            None if asked => {
                let current = plain(&updates.current);
                self.notify_user(format!("You have the newest version, {current}"), cx);
            }
            None => {}
            Some(_) if asked => self.show_update_dialog(cx),
            Some(version) => updates.ask |= updates.asked.as_ref() != Some(&version),
        }
        self.halt_if_too_old(cx);
        cx.notify();
    }

    /// Whether this version must not sync.
    pub(crate) fn too_old(&self) -> bool {
        self.updates.as_ref().is_some_and(Updates::too_old)
    }

    pub(crate) fn halt_if_too_old(&mut self, cx: &mut Context<Self>) {
        if !self.too_old() {
            return;
        }
        if let Some(account) = &mut self.account {
            warn!("this version is too old to sync");
            account.halt();
            self.body_requests = None;
            self.status.update_needed();
            cx.notify();
        }
    }

    /// Ask about a new version once nothing else has the user's attention or
    /// their typing. Called while rendering.
    pub(crate) fn offer_update(&mut self, window: &Window, cx: &mut Context<Self>) {
        let free = self.modal().is_none()
            && self.palette_mode.is_none()
            && !self.problems.is_open()
            && self.empty_trash.is_none()
            && self.onboarding.is_none()
            && !self.settings_open
            && !self.connection_open
            && !self.account_menu_open
            && !self.search.focused(window, cx)
            && !self.signing_in(cx);
        if free && self.updates.as_ref().is_some_and(|updates| updates.ask) {
            self.show_update_dialog(cx);
        }
    }

    /// The dialog for the step the update is at.
    pub(crate) fn show_update_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(updates) = &mut self.updates else {
            return;
        };
        let Some((title, text, buttons)) = updates.words() else {
            return;
        };
        updates.ask = false;
        updates.asked = updates.latest.as_ref().map(|r| r.version.clone());
        let changelog = match updates.step {
            Step::Offer | Step::Ready(_) => updates.newer().and_then(|r| r.changelog.clone()),
            Step::Downloading { .. } | Step::Failed(_) => None,
        };
        let this = cx.entity().downgrade();
        let dialog = Confirm::new(
            title,
            text,
            buttons,
            move |answer, window, cx| {
                this.update(cx, |this, cx| {
                    this.update_answer(answer.map(|ix| buttons[ix].0), window, cx)
                })
                .ok();
            },
            cx,
        );
        updates.dialog = Some(match changelog {
            Some(url) => dialog.with_link("See what’s new", url, cx),
            None => dialog,
        });
        self.settings_open = false;
        self.palette_mode = None;
        cx.notify();
    }

    fn update_answer(
        &mut self,
        answer: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(updates) = &mut self.updates else {
            return;
        };
        updates.dialog = None;
        self.pane_focus(Pane::List).focus(window, cx);
        match answer {
            Some("Update and restart" | "Try again") => self.download_update(cx),
            Some("Restart now") => self.restart_updated(cx),
            Some("Cancel") => self.cancel_update(),
            Some(BY_HAND) if cfg!(windows) => cx.open_url(&format!("{DOWNLOADS}/latest/")),
            Some(BY_HAND) => {
                cx.write_to_clipboard(ClipboardItem::new_string(INSTALL.into()));
                self.notify_user("Copied: paste it in a terminal", cx);
            }
            // Put off: the status bar still says it. A download carries on.
            _ => {}
        }
        cx.notify();
    }

    fn cancel_update(&mut self) {
        if let Some(updates) = &mut self.updates
            && let Step::Downloading { cancelled, .. } = &updates.step
        {
            cancelled.store(true, Ordering::Relaxed);
            updates.step = Step::Offer;
        }
    }

    fn download_update(&mut self, cx: &mut Context<Self>) {
        let Some(updates) = &mut self.updates else {
            return;
        };
        let (Ok(place), Some(release)) = (updates.place.clone(), updates.newer().cloned()) else {
            return;
        };
        let size = match release.file() {
            Ok(file) => file.size,
            Err(error) => {
                updates.step = Step::Failed(error.to_string());
                self.show_update_dialog(cx);
                return;
            }
        };
        info!(version = %release.version, "downloading the update");
        let cancelled = Arc::new(AtomicBool::new(false));
        updates.step = Step::Downloading {
            got: 0,
            size,
            cancelled: cancelled.clone(),
        };
        let source = updates.source.clone();
        let (send, mut progress) = mpsc::unbounded_channel();
        let stop = cancelled.clone();
        on_thread(move || {
            let mut shown = 0;
            let staged = place.stage(&source, &release, |got| {
                if percent(got, size) != shown {
                    shown = percent(got, size);
                    let _ = send.send(Progress::Got(got));
                }
                !stop.load(Ordering::Relaxed)
            });
            // Nobody listens after a cancel: the download is then dropped,
            // which deletes it.
            let _ = send.send(Progress::Done(staged.map_err(|error| error.to_string())));
        });
        cx.spawn(async move |this, cx| {
            while let Some(event) = progress.recv().await {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                if this
                    .update(cx, |this, cx| this.update_progress(event, cx))
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
        self.show_update_dialog(cx);
    }

    fn update_progress(&mut self, event: Progress, cx: &mut Context<Self>) {
        let Some(updates) = &mut self.updates else {
            return;
        };
        match event {
            Progress::Got(now) => {
                if let Step::Downloading { got, .. } = &mut updates.step {
                    *got = now;
                }
                let text = updates.words().map(|(_, text, _)| text);
                if let (Some(dialog), Some(text)) = (&mut updates.dialog, text) {
                    dialog.set_text(text);
                }
            }
            Progress::Done(Ok(staged)) => {
                let watching = updates.dialog.take().is_some();
                updates.step = Step::Ready(staged);
                // Put off while it downloaded: don't restart under them.
                if watching {
                    self.restart_updated(cx);
                }
            }
            Progress::Done(Err(error)) => {
                warn!(error = %error, "the update failed");
                updates.step = Step::Failed(error);
                self.show_update_dialog(cx);
            }
        }
        cx.notify();
    }

    /// Install what is ready and start it, unless a message would be lost:
    /// then say it is ready and wait.
    fn restart_updated(&mut self, cx: &mut Context<Self>) {
        if !self.may_quit(cx) {
            self.show_update_dialog(cx);
            return;
        }
        match self.install_update() {
            Some(Ok(path)) => {
                info!("restarting into the update");
                cx.set_restart_path(path);
                cx.restart();
            }
            Some(Err(_)) => self.show_update_dialog(cx),
            None => {}
        }
    }

    /// Put a ready update in place. Also runs when the app quits.
    pub(crate) fn install_update(&mut self) -> Option<update::Result<PathBuf>> {
        let updates = self.updates.as_mut()?;
        if !matches!(updates.step, Step::Ready(_)) {
            return None;
        }
        let Step::Ready(staged) = std::mem::replace(&mut updates.step, Step::Offer) else {
            return None;
        };
        let result = staged.install();
        if let Err(error) = &result {
            warn!(error = %error, "the update could not be installed");
            updates.step = Step::Failed(error.to_string());
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use update::{DOWNLOADS, Place, PublicKey, Release, Source, Version};

    use super::{BY_HAND, Step, Updates, megabytes, percent};

    fn updates(current: &str, place: Result<Place, update::Error>) -> Updates {
        let dir = tempfile::tempdir().unwrap();
        let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../update/tests");
        for file in ["release.json", "release.json.sig"] {
            std::fs::copy(tests.join(file), dir.path().join(file)).unwrap();
        }
        Updates {
            current: Version::parse(current).unwrap(),
            source: Source::new(DOWNLOADS, PublicKey::built_in(), "test").unwrap(),
            downloads: DOWNLOADS.into(),
            place,
            kept_in: None,
            latest: Release::load(dir.path(), &PublicKey::built_in()),
            step: Step::Offer,
            ask: false,
            asked: None,
            dialog: None,
        }
    }

    fn place() -> Result<Place, update::Error> {
        let dir = tempfile::tempdir().unwrap();
        Place::of(&dir.path().join("Narwhal.app/Contents/MacOS/narwhal"))
            .or_else(|_| Place::of(&dir.path().join("narwhal")))
    }

    // The release in crates/update/tests is 0.1.0-alpha.1, and its minimum too.

    #[test]
    fn the_same_version_offers_nothing() {
        let same = updates("0.1.0-alpha.1+1a2b3c4", place());
        assert!(same.words().is_none() && same.label().is_none() && !same.too_old());
    }

    #[test]
    fn below_the_minimum_the_dialog_says_so() {
        let old = updates("0.1.0-alpha.0+1a2b3c4", place());
        assert!(old.too_old());
        let (title, text, buttons) = old.words().unwrap();
        assert_eq!(title, "Narwhal needs an update");
        assert!(text[0].contains("no longer sync"));
        assert_eq!(text.last().unwrap().as_ref(), "You have 0.1.0-alpha.0.");
        assert_eq!(buttons[1].0, "Update and restart");
    }

    #[test]
    fn a_copy_that_can_not_update_itself_says_how() {
        let fixed = updates(
            "0.1.0-alpha.0",
            Place::of(Path::new("/nonexistent/narwhal")),
        );
        let (_, text, buttons) = fixed.words().unwrap();
        assert!(text.last().unwrap().contains("narwhal.at"));
        assert_eq!(buttons[1].0, BY_HAND);
    }

    #[test]
    fn progress_survives_an_empty_size() {
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(27, 54), 50);
        assert_eq!(megabytes(27_949_716), 28);
    }
}
