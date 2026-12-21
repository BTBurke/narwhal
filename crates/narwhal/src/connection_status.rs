//! The connection and sync status shown in the status bar.
//!
//! This module is gpui-free: [`ConnectionStatus`] turns mailsync events and
//! the account's lifecycle into the compact label, tone and detail list, and
//! the view only renders them. Nothing here holds a token, a record value or
//! a message body; reasons are short, safe strings from mailsync.

use std::time::{Duration, Instant};

use mailsync::Event;

/// Whether the account is signed in (or getting there).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccountState {
    #[default]
    NotSignedIn,
    SigningIn,
    SignedIn,
    /// The session lapsed; the user has to sign in again.
    SignInNeeded,
    /// The mailbox can't be reached (its space is gone, the account is
    /// deactivated): the worker stopped and no retry helps.
    Unavailable,
    /// This version is too old to sync: the worker stopped.
    UpdateNeeded,
}

impl AccountState {
    pub fn label(self) -> &'static str {
        match self {
            AccountState::NotSignedIn => "Not signed in",
            AccountState::SigningIn => "Signing in…",
            AccountState::SignedIn => "Signed in",
            AccountState::SignInNeeded => "Sign in needed",
            AccountState::Unavailable => "Mailbox unavailable",
            AccountState::UpdateNeeded => "Update needed",
        }
    }
}

/// How the worker is reaching the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConnectionState {
    /// The live-update websocket is connected.
    Live,
    /// The websocket is down; the safety-net poll and reconnect are running.
    #[default]
    Polling,
    /// Transport is failing; the worker retries after a backoff.
    Offline,
}

impl ConnectionState {
    pub fn label(self) -> &'static str {
        match self {
            ConnectionState::Live => "Live",
            ConnectionState::Polling => "Polling",
            ConnectionState::Offline => "Offline",
        }
    }
}

/// The semantic colour a status uses. The view maps it to a `statusBar` token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Busy,
    Warning,
    Error,
}

/// A refused write or a bug that should stand out in the status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    /// The PDS refused a write and the intent was dropped.
    WriteRefused { reason: String },
    /// A fault that will not fix itself.
    Fault { kind: &'static str, detail: String },
}

/// One row of the details popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    pub label: &'static str,
    pub value: String,
}

#[derive(Clone, Debug)]
struct Offline {
    retry_at: Instant,
}

/// The account's connection, sync and write state, derived from events.
#[derive(Clone, Debug)]
pub struct ConnectionStatus {
    account: AccountState,
    /// The live-update websocket is connected.
    websocket: bool,
    /// The last transport failure, until it clears.
    offline: Option<Offline>,
    /// A sync is running.
    syncing: bool,
    /// When the last sync committed.
    last_synced: Option<Instant>,
    /// The revision the last sync committed.
    last_rev: Option<String>,
    /// Pending local writes.
    pending: u64,
    /// A refused write or a fault to show in the warning tone.
    warning: Option<Warning>,
    /// The last short, safe failure reason.
    last_error: Option<String>,
}

impl Default for ConnectionStatus {
    fn default() -> Self {
        ConnectionStatus {
            account: AccountState::NotSignedIn,
            websocket: false,
            offline: None,
            syncing: false,
            last_synced: None,
            last_rev: None,
            pending: 0,
            warning: None,
            last_error: None,
        }
    }
}

impl ConnectionStatus {
    pub fn new() -> Self {
        Self::default()
    }

    /// A signed-in account starts with fresh connection state.
    pub fn reset_signed_in(&mut self, pending: u64) {
        *self = ConnectionStatus {
            account: AccountState::SignedIn,
            pending,
            ..ConnectionStatus::default()
        };
    }

    /// Signed out (or no account at all): forget the old account's state.
    pub fn reset_signed_out(&mut self) {
        *self = ConnectionStatus::default();
    }

    pub fn signing_in(&mut self) {
        self.account = AccountState::SigningIn;
    }

    /// A sign-in failed or was cancelled while no account is active.
    pub fn sign_in_failed(&mut self) {
        self.account = AccountState::NotSignedIn;
    }

    /// A sign-in failed or was cancelled with the old account still active.
    pub fn sign_in_restored(&mut self) {
        self.account = AccountState::SignedIn;
    }

    /// This version must not sync any more.
    pub fn update_needed(&mut self) {
        self.account = AccountState::UpdateNeeded;
        self.websocket = false;
        self.offline = None;
        self.syncing = false;
    }

    pub fn set_pending(&mut self, pending: u64) {
        self.pending = pending;
    }

    #[cfg(test)]
    pub fn account(&self) -> AccountState {
        self.account
    }

    pub fn connection(&self) -> ConnectionState {
        if self.offline.is_some() {
            ConnectionState::Offline
        } else if self.websocket {
            ConnectionState::Live
        } else {
            ConnectionState::Polling
        }
    }

    #[cfg(test)]
    pub fn is_syncing(&self) -> bool {
        self.syncing
    }

    #[cfg(test)]
    pub fn last_synced(&self) -> Option<Instant> {
        self.last_synced
    }

    #[cfg(test)]
    pub fn last_rev(&self) -> Option<&str> {
        self.last_rev.as_deref()
    }

    #[cfg(test)]
    pub fn pending(&self) -> u64 {
        self.pending
    }

    #[cfg(test)]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    #[cfg(test)]
    pub fn warning(&self) -> Option<&Warning> {
        self.warning.as_ref()
    }

    /// When the worker will retry a transport failure, if it is offline.
    #[cfg(test)]
    pub fn retry_at(&self) -> Option<Instant> {
        self.offline.as_ref().map(|offline| offline.retry_at)
    }

    /// Apply one mailsync event at `now`.
    pub fn apply(&mut self, event: &Event, now: Instant) {
        match event {
            Event::Connected => {
                self.websocket = true;
                self.offline = None;
            }
            Event::Disconnected => {
                self.websocket = false;
            }
            Event::SyncStarted => {
                self.syncing = true;
            }
            Event::Synced { rev, counts, .. } => {
                self.syncing = false;
                self.offline = None;
                self.last_synced = Some(now);
                self.last_rev = Some(rev.clone());
                self.pending = counts.pending;
                self.warning = None;
            }
            Event::TransportFailed {
                reason, retry_in, ..
            } => {
                self.syncing = false;
                self.last_error = Some(reason.clone());
                self.offline = Some(Offline {
                    retry_at: now + *retry_in,
                });
            }
            Event::PendingChanged { pending } => {
                self.pending = *pending;
            }
            Event::WriteRejected {
                operation_id: _,
                reason,
            } => {
                self.warning = Some(Warning::WriteRefused {
                    reason: reason.clone(),
                });
                self.last_error = Some(reason.clone());
            }
            Event::WriteConfirmed { .. } | Event::WriteCorrected { .. } => {
                if matches!(self.warning, Some(Warning::WriteRefused { .. })) {
                    self.warning = None;
                }
            }
            Event::Fault(fault) => {
                self.warning = Some(Warning::Fault {
                    kind: fault.kind,
                    detail: fault.detail.clone(),
                });
                self.last_error = Some(fault.message());
            }
            Event::SignInNeeded => {
                self.account = AccountState::SignInNeeded;
                self.syncing = false;
                self.last_error = Some("sign in again".to_owned());
            }
            Event::MailboxUnavailable { kind } => {
                self.account = AccountState::Unavailable;
                self.syncing = false;
                self.offline = None;
                self.last_error = Some(mailsync::fault::unavailable::sentence(kind).to_owned());
            }
            Event::Error(reason) => {
                self.last_error = Some(reason.clone());
            }
            // Body progress and the view-changed poke don't change the status.
            Event::BodiesProgress { .. } | Event::BodyArrived { .. } | Event::Changed => {}
            _ => {}
        }
    }

    /// The semantic tone of the compact widget.
    pub fn tone(&self, _now: Instant) -> Tone {
        match self.account {
            AccountState::SignInNeeded | AccountState::Unavailable | AccountState::UpdateNeeded => {
                return Tone::Error;
            }
            AccountState::SigningIn => return Tone::Busy,
            AccountState::NotSignedIn => return Tone::Warning,
            AccountState::SignedIn => {}
        }
        if self.offline.is_some() {
            return Tone::Error;
        }
        if self.warning.is_some() {
            return Tone::Warning;
        }
        if self.syncing || self.pending > 0 {
            return Tone::Busy;
        }
        match self.connection() {
            ConnectionState::Live => Tone::Ok,
            ConnectionState::Polling | ConnectionState::Offline => Tone::Warning,
        }
    }

    /// The compact label for the status bar.
    pub fn label(&self, now: Instant) -> String {
        match self.account {
            AccountState::SignInNeeded => return "Sign in needed".to_owned(),
            AccountState::Unavailable => return "Mailbox unavailable".to_owned(),
            AccountState::UpdateNeeded => return "Update needed".to_owned(),
            AccountState::SigningIn => return "Signing in…".to_owned(),
            AccountState::NotSignedIn => return "Not signed in".to_owned(),
            AccountState::SignedIn => {}
        }
        if let Some(offline) = &self.offline {
            return offline_label(now, offline.retry_at);
        }
        if let Some(warning) = &self.warning {
            return match warning {
                Warning::WriteRefused { .. } => "Write refused".to_owned(),
                Warning::Fault { .. } => "Sync problem".to_owned(),
            };
        }
        if self.syncing {
            return "Syncing…".to_owned();
        }
        if self.pending > 0 {
            return format!("{} pending", self.pending);
        }
        match self.connection() {
            ConnectionState::Live => match self.last_synced {
                Some(at) => format!("Live · {}", ago(now, at)),
                None => "Live".to_owned(),
            },
            ConnectionState::Polling => match self.last_synced {
                Some(at) => format!("Polling · {}", ago(now, at)),
                None => "Polling".to_owned(),
            },
            ConnectionState::Offline => "Offline".to_owned(),
        }
    }

    /// The rows of the connection details popover.
    pub fn details(&self, now: Instant, install: Option<&str>) -> Vec<Detail> {
        let connection = match self.connection() {
            ConnectionState::Live => ConnectionState::Live.label().to_owned(),
            ConnectionState::Polling => {
                format!("{} (websocket down)", ConnectionState::Polling.label())
            }
            ConnectionState::Offline => match &self.offline {
                Some(offline) => offline_label(now, offline.retry_at),
                None => ConnectionState::Offline.label().to_owned(),
            },
        };
        let sync = if self.syncing {
            "Syncing now".to_owned()
        } else {
            match self.last_synced {
                Some(at) => format!("Last synced {}", ago(now, at)),
                None => "Not synced yet".to_owned(),
            }
        };
        let next_retry = match &self.offline {
            Some(offline) => match retry_seconds(now, offline.retry_at) {
                0 => "now".to_owned(),
                s => format!("in {s} s"),
            },
            None => "—".to_owned(),
        };
        vec![
            Detail {
                label: "Account",
                value: self.account.label().to_owned(),
            },
            Detail {
                label: "Connection",
                value: connection,
            },
            Detail {
                label: "Sync",
                value: sync,
            },
            Detail {
                label: "This computer",
                value: install.unwrap_or("—").to_owned(),
            },
            Detail {
                label: "Revision",
                value: self.last_rev.clone().unwrap_or_else(|| "—".to_owned()),
            },
            Detail {
                label: "Pending writes",
                value: self.pending.to_string(),
            },
            Detail {
                label: "Last error",
                value: self.last_error.clone().unwrap_or_else(|| "none".to_owned()),
            },
            Detail {
                label: "Next retry",
                value: next_retry,
            },
        ]
    }

    /// How long until the view should refresh its relative labels: every
    /// second while a retry countdown runs, otherwise every 30 seconds.
    pub fn refresh_delay(&self) -> Duration {
        if self.offline.is_some() {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(30)
        }
    }
}

fn retry_seconds(now: Instant, retry_at: Instant) -> u64 {
    let remaining = retry_at.saturating_duration_since(now);
    remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
}

fn offline_label(now: Instant, retry_at: Instant) -> String {
    match retry_seconds(now, retry_at) {
        0 => "Offline · retrying…".to_owned(),
        s => format!("Offline · retry in {s} s"),
    }
}

fn ago(now: Instant, at: Instant) -> String {
    let elapsed = now.saturating_duration_since(at);
    if elapsed < Duration::from_secs(10) {
        "just now".to_owned()
    } else if elapsed < Duration::from_secs(60) {
        format!("{} s ago", elapsed.as_secs())
    } else if elapsed < Duration::from_secs(3600) {
        format!("{} min ago", elapsed.as_secs() / 60)
    } else if elapsed < Duration::from_secs(86_400) {
        format!("{} h ago", elapsed.as_secs() / 3600)
    } else {
        format!("{} d ago", elapsed.as_secs() / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcache::Counts;

    fn now() -> Instant {
        Instant::now()
    }

    fn signed_in() -> ConnectionStatus {
        let mut status = ConnectionStatus::new();
        status.reset_signed_in(0);
        status
    }

    fn synced(rev: &str, pending: u64) -> Event {
        Event::Synced {
            rev: rev.to_owned(),
            counts: Counts {
                pending,
                ..Counts::default()
            },
            full: false,
        }
    }

    #[test]
    fn connect_is_live_and_disconnect_is_polling() {
        let t = now();
        let mut status = signed_in();
        assert_eq!(status.connection(), ConnectionState::Polling);
        status.apply(&Event::Connected, t);
        assert_eq!(status.connection(), ConnectionState::Live);
        assert_eq!(status.label(t), "Live");
        assert_eq!(status.tone(t), Tone::Ok);

        status.apply(&Event::Disconnected, t);
        assert_eq!(status.connection(), ConnectionState::Polling);
        assert_eq!(status.label(t), "Polling");
        assert_eq!(status.tone(t), Tone::Warning);
    }

    #[test]
    fn transport_failure_is_offline_with_a_countdown() {
        let t = now();
        let mut status = signed_in();
        status.apply(&Event::Connected, t);
        status.apply(
            &Event::TransportFailed {
                reason: "HTTP 503".to_owned(),
                retry_in: Duration::from_secs(12),
            },
            t,
        );
        assert_eq!(status.connection(), ConnectionState::Offline);
        assert_eq!(status.tone(t), Tone::Error);
        assert_eq!(status.label(t), "Offline · retry in 12 s");
        assert_eq!(
            status.label(t + Duration::from_secs(2)),
            "Offline · retry in 10 s"
        );
        assert_eq!(
            status.label(t + Duration::from_secs(12)),
            "Offline · retrying…"
        );
        assert_eq!(status.last_error(), Some("HTTP 503"));
        assert_eq!(status.retry_at(), Some(t + Duration::from_secs(12)));

        // A successful sync clears the failure.
        status.apply(&synced("rev-1", 0), t + Duration::from_secs(20));
        assert_eq!(status.connection(), ConnectionState::Live);
        assert_eq!(status.tone(t + Duration::from_secs(20)), Tone::Ok);
    }

    #[test]
    fn sync_start_and_finish_show_activity_and_the_relative_time() {
        let t = now();
        let mut status = signed_in();
        status.apply(&Event::Connected, t);
        status.apply(&Event::SyncStarted, t);
        assert!(status.is_syncing());
        assert_eq!(status.label(t), "Syncing…");
        assert_eq!(status.tone(t), Tone::Busy);

        status.apply(&synced("rev-42", 0), t + Duration::from_secs(5));
        assert!(!status.is_syncing());
        assert_eq!(status.last_synced(), Some(t + Duration::from_secs(5)));
        assert_eq!(status.last_rev(), Some("rev-42"));
        assert_eq!(status.label(t + Duration::from_secs(5)), "Live · just now");
        assert_eq!(
            status.label(t + Duration::from_secs(65)),
            "Live · 1 min ago"
        );
        let details = status.details(t + Duration::from_secs(65), Some("https://mail.example"));
        let sync = details.iter().find(|d| d.label == "Sync").unwrap();
        assert_eq!(sync.value, "Last synced 1 min ago");
        assert!(
            details
                .iter()
                .any(|d| d.label == "Revision" && d.value == "rev-42")
        );
    }

    #[test]
    fn pending_writes_go_up_and_down() {
        let t = now();
        let mut status = signed_in();
        status.apply(&Event::Connected, t);
        status.apply(&Event::PendingChanged { pending: 3 }, t);
        assert_eq!(status.pending(), 3);
        assert_eq!(status.label(t), "3 pending");
        assert_eq!(status.tone(t), Tone::Busy);

        status.apply(&Event::PendingChanged { pending: 0 }, t);
        assert_eq!(status.pending(), 0);
        assert_eq!(status.label(t), "Live");

        // A sync's counts also carry the pending count.
        status.apply(&synced("rev-2", 2), t);
        assert_eq!(status.pending(), 2);
    }

    #[test]
    fn sign_in_needed_overrides_everything() {
        let t = now();
        let mut status = signed_in();
        status.apply(&Event::Connected, t);
        status.apply(
            &Event::TransportFailed {
                reason: "timeout".to_owned(),
                retry_in: Duration::from_secs(5),
            },
            t,
        );
        status.apply(&Event::PendingChanged { pending: 4 }, t);
        status.apply(&Event::SignInNeeded, t);
        assert_eq!(status.account(), AccountState::SignInNeeded);
        assert_eq!(status.label(t), "Sign in needed");
        assert_eq!(status.tone(t), Tone::Error);
    }

    #[test]
    fn a_refused_write_and_a_fault_are_warnings() {
        let t = now();
        let mut status = signed_in();
        status.apply(&Event::Connected, t);
        status.apply(
            &Event::WriteRejected {
                operation_id: "op-1".to_owned(),
                reason: "HTTP 400 InvalidRequest".to_owned(),
            },
            t,
        );
        assert!(matches!(
            status.warning(),
            Some(Warning::WriteRefused { .. })
        ));
        assert_eq!(status.tone(t), Tone::Warning);
        assert_eq!(status.label(t), "Write refused");

        status.apply(
            &Event::Fault(mailsync::Fault::new(
                "write-refused",
                "HTTP 400 InvalidRequest",
            )),
            t,
        );
        assert!(matches!(status.warning(), Some(Warning::Fault { .. })));
        assert_eq!(status.label(t), "Sync problem");
        assert_eq!(status.tone(t), Tone::Warning);
        assert!(
            status
                .details(t, None)
                .iter()
                .any(|d| d.label == "Last error" && d.value.contains("write-refused"))
        );

        // A later confirmed sync clears the warning.
        status.apply(&synced("rev-3", 0), t);
        assert!(status.warning().is_none());
    }

    #[test]
    fn account_lifecycle_labels() {
        let t = now();
        let mut status = ConnectionStatus::new();
        assert_eq!(status.account(), AccountState::NotSignedIn);
        assert_eq!(status.label(t), "Not signed in");

        status.signing_in();
        assert_eq!(status.label(t), "Signing in…");
        assert_eq!(status.tone(t), Tone::Busy);

        status.reset_signed_in(0);
        status.apply(&Event::Connected, t);
        assert_eq!(status.account(), AccountState::SignedIn);
        assert_eq!(status.label(t), "Live");

        status.reset_signed_out();
        assert_eq!(status.account(), AccountState::NotSignedIn);
        assert_eq!(status.label(t), "Not signed in");
    }

    #[test]
    fn details_show_install_rev_pending_last_error_and_retry() {
        let t = now();
        let mut status = signed_in();
        status.apply(&Event::Connected, t);
        status.apply(
            &Event::TransportFailed {
                reason: "HTTP 503".to_owned(),
                retry_in: Duration::from_secs(12),
            },
            t,
        );
        status.apply(&Event::PendingChanged { pending: 2 }, t);
        let details = status.details(t, Some("client-abcdabcdabcd.narwhal.at"));
        let value = |label: &str| {
            details
                .iter()
                .find(|detail| detail.label == label)
                .map(|detail| detail.value.as_str())
                .unwrap()
        };
        assert_eq!(value("Account"), "Signed in");
        assert_eq!(value("Connection"), "Offline · retry in 12 s");
        assert_eq!(value("This computer"), "client-abcdabcdabcd.narwhal.at");
        assert_eq!(value("Revision"), "—");
        assert_eq!(value("Pending writes"), "2");
        assert_eq!(value("Last error"), "HTTP 503");
        assert_eq!(value("Next retry"), "in 12 s");
    }

    #[test]
    fn refresh_delay_is_modest_unless_a_retry_counts_down() {
        let t = now();
        let mut status = signed_in();
        assert_eq!(status.refresh_delay(), Duration::from_secs(30));
        status.apply(
            &Event::TransportFailed {
                reason: "offline".to_owned(),
                retry_in: Duration::from_secs(5),
            },
            t,
        );
        assert_eq!(status.refresh_delay(), Duration::from_secs(1));
    }
}
