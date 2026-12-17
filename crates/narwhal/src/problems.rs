//! The problem dialog and the report it sends (`docs/reports.md`).
//!
//! A fault from the sync worker is a bug that will not fix itself
//! (`docs/local-store.md`, "Errors"). The app shows one modal dialog asking
//! the user to send a report, because a desktop app never hears about bugs
//! otherwise. Faults arriving while the dialog is open join the same report;
//! the same kind of fault is shown once per run.
//!
//! This module is gpui-free: the state machine, the sentences and the report
//! building are unit-tested here, and [`crate::shell`] only draws them.

use std::collections::HashSet;
use std::path::PathBuf;

use mailcache::Counts;
use mailsync::Fault;
use mailsync::fault::kind;
use mailsync::report::{FaultNote, PendingNote, Report};

/// What the dialog says, in one plain sentence, chosen by fault kind.
pub fn sentence(fault: Option<&FaultNote>) -> &'static str {
    match fault.map(|fault| fault.kind) {
        Some(kind::WRITE_REFUSED | kind::WRITE_UNBUILDABLE) => {
            "A change you made couldn't be saved, so it was undone."
        }
        Some(kind::SEND_REFUSED) => "A message you wrote couldn't be sent.",
        Some(
            kind::SNAPSHOT_UNVERIFIED
            | kind::DELEGATION_REFUSED
            | kind::AUTHORIZE_REFUSED
            | kind::CONFIG
            | kind::STORE
            | kind::RECORDS_REFUSED,
        ) => "Your mail couldn't be synced.",
        Some(kind::BODY_REFUSED) => "A message couldn't be opened.",
        _ => "Narwhal can send a report about this to its developers.",
    }
}

/// The dialog's second paragraph, the same for every kind.
pub const ASK: &str = "Please send a report so we can fix it. It includes Narwhal's \
     recent log, which has your account ID but no message contents, subjects, \
     addresses or passwords.";

/// The state of the problem dialog: which faults the next report carries,
/// which kinds were already shown, and whether the dialog is open.
#[derive(Debug, Default)]
pub struct Problems {
    /// Faults for the next report, in arrival order.
    faults: Vec<FaultNote>,
    /// Kinds already shown in this run.
    shown: HashSet<&'static str>,
    /// The open dialog's report id, once one is made.
    report_id: Option<String>,
    open: bool,
}

impl Problems {
    pub fn new() -> Problems {
        Problems::default()
    }

    /// Record a fault. Returns whether the dialog should open: only for a
    /// kind not shown yet, and only when no dialog is already open (the fault
    /// still joins the open report).
    pub fn on_fault(&mut self, fault: &Fault, at: impl Into<String>) -> bool {
        self.faults.push(FaultNote::new(fault, at));
        // A kind that has been in front of the user (its own dialog or an open
        // one, whose report it joined) stays quiet for the rest of the run.
        let first_of_kind = self.shown.insert(fault.kind);
        if self.open || !first_of_kind {
            return false;
        }
        self.open();
        true
    }

    /// The palette's "Send a report…": open the dialog with no new fault.
    /// Returns the report id.
    pub fn open_manual(&mut self) -> String {
        self.open().to_owned()
    }

    fn open(&mut self) -> &str {
        self.open = true;
        let id = self
            .report_id
            .get_or_insert_with(mailsync::report::new_report_id);
        id.as_str()
    }

    /// "Not now" (and Esc): close it. The next new kind opens it again.
    pub fn dismiss(&mut self) {
        self.open = false;
        self.report_id = None;
    }

    /// The report went (or is the one the user is looking at): close the
    /// dialog and forget the faults it carried. The kinds stay shown, so the
    /// same one doesn't pop up again in this run.
    pub fn sent(&mut self) {
        self.open = false;
        self.report_id = None;
        self.faults.clear();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The open dialog's report id.
    pub fn report_id(&self) -> Option<&str> {
        self.report_id.as_deref()
    }

    /// The faults the next report carries.
    #[cfg(test)]
    pub fn faults(&self) -> &[FaultNote] {
        &self.faults
    }

    pub fn sentence(&self) -> &'static str {
        sentence(self.faults.first())
    }

    /// The report for the open dialog: its id, the faults so far, the
    /// account's pending writes and counts (when there is an account), and
    /// the log's tail.
    pub fn report(&self, data: Option<&ReportData>, log: String) -> Option<Report> {
        let report_id = self.report_id()?.to_owned();
        Some(Report {
            report_id,
            version: crate::build_info::version().to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            created_at: mailsync::report::now(),
            faults: self.faults.clone(),
            pending: data.map(|data| data.pending.clone()).unwrap_or_default(),
            counts: data.map(|data| data.counts).unwrap_or_default(),
            log,
        })
    }
}

/// What the report says about the account: its pending writes and counts.
#[derive(Debug, Clone, Default)]
pub struct ReportData {
    pub pending: Vec<PendingNote>,
    pub counts: Counts,
}

/// `<data dir>/narwhal/reports`.
pub fn reports_dir() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("narwhal").join("reports"))
}

/// The app's log files, oldest first: `narwhal.log.1` then `narwhal.log`.
pub fn log_paths() -> Vec<PathBuf> {
    let Some(dir) = dirs::data_dir().map(|dir| dir.join("narwhal").join("logs")) else {
        return Vec::new();
    };
    let current = dir.join("narwhal.log");
    vec![current.with_extension("log.1"), current]
}

/// The report's log tail, the current log and the one before it when it is
/// short.
pub fn log_tail() -> String {
    mailsync::report::log_tail(&log_paths(), mailsync::report::LOG_CAP)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fault(kind: &'static str) -> Fault {
        Fault::new(kind, "HTTP 400 InvalidRequest")
    }

    #[test]
    fn each_kind_gets_a_plain_sentence() {
        let note = |kind| FaultNote {
            kind,
            detail: String::new(),
            op: None,
            at: "2026-12-13T10:00:00Z".into(),
        };
        assert_eq!(
            sentence(Some(&note(kind::WRITE_REFUSED))),
            "A change you made couldn't be saved, so it was undone."
        );
        assert_eq!(
            sentence(Some(&note(kind::WRITE_UNBUILDABLE))),
            "A change you made couldn't be saved, so it was undone."
        );
        assert_eq!(
            sentence(Some(&note(kind::SEND_REFUSED))),
            "A message you wrote couldn't be sent."
        );
        for sync in [
            kind::SNAPSHOT_UNVERIFIED,
            kind::DELEGATION_REFUSED,
            kind::AUTHORIZE_REFUSED,
            kind::CONFIG,
            kind::STORE,
            kind::RECORDS_REFUSED,
        ] {
            assert_eq!(sentence(Some(&note(sync))), "Your mail couldn't be synced.");
        }
        assert_eq!(
            sentence(Some(&note(kind::BODY_REFUSED))),
            "A message couldn't be opened."
        );
        assert!(sentence(None).starts_with("Narwhal can send a report"));
    }

    #[test]
    fn one_dialog_a_run_and_faults_join_it() {
        let mut problems = Problems::new();
        assert!(!problems.is_open());

        // The first write fault opens it.
        assert!(problems.on_fault(&fault(kind::WRITE_REFUSED), "t1"));
        assert!(problems.is_open());
        assert_eq!(problems.faults().len(), 1);
        let id = problems.report_id().unwrap().to_owned();

        // Another of the same kind joins the report, no second dialog.
        assert!(!problems.on_fault(&fault(kind::WRITE_REFUSED), "t2"));
        // A different kind while it is open joins too, and doesn't reopen it.
        assert!(!problems.on_fault(&fault(kind::BODY_REFUSED), "t3"));
        assert_eq!(problems.faults().len(), 3);
        assert_eq!(problems.report_id(), Some(id.as_str()));

        // "Not now", then the same kinds stay quiet, a new one opens it.
        problems.dismiss();
        assert!(!problems.is_open());
        assert!(!problems.on_fault(&fault(kind::WRITE_REFUSED), "t4"));
        assert!(!problems.on_fault(&fault(kind::BODY_REFUSED), "t5"));
        assert!(!problems.is_open());
        assert!(problems.on_fault(&fault(kind::STORE), "t6"));
        assert!(problems.is_open());
        // The old faults were kept and join the new report.
        assert_eq!(problems.faults().len(), 6);
        assert_ne!(problems.report_id(), Some(id.as_str()));

        // After it goes, the shown kinds stay quiet.
        problems.sent();
        assert!(problems.faults().is_empty());
        assert!(!problems.on_fault(&fault(kind::STORE), "t7"));
        assert!(!problems.is_open());
    }

    #[test]
    fn the_palette_opens_the_same_dialog_any_time() {
        let mut problems = Problems::new();
        let id = problems.open_manual();
        assert!(problems.is_open());
        assert_eq!(problems.report_id(), Some(id.as_str()));
        // Opening it again keeps the same report.
        assert_eq!(problems.open_manual(), id);
    }

    #[test]
    fn a_report_carries_the_dialog_and_the_account() {
        let mut problems = Problems::new();
        problems.on_fault(&fault(kind::WRITE_REFUSED), "2026-12-13T10:00:00Z");
        let data = ReportData {
            pending: vec![PendingNote {
                op: "op-1".into(),
                logical: "3mwcj3b6vak22".into(),
                change: "move",
                attempts: 2,
                state: "sent".into(),
                last_error: Some("HTTP 500".into()),
            }],
            counts: Counts {
                records: 10,
                messages: 3,
                pending: 1,
                ..Counts::default()
            },
        };
        let report = problems
            .report(Some(&data), "log line\n".to_owned())
            .expect("an open dialog has a report");
        assert_eq!(report.report_id, problems.report_id().unwrap());
        assert_eq!(report.faults.len(), 1);
        assert_eq!(report.faults[0].kind, kind::WRITE_REFUSED);
        assert_eq!(report.pending.len(), 1);
        assert_eq!(report.counts.records, 10);
        assert_eq!(report.log, "log line\n");
        assert!(!report.version.is_empty());
        assert!(!report.os.is_empty());
        assert!(!report.arch.is_empty());
        // With no account, a report is still buildable.
        let report = problems.report(None, String::new()).unwrap();
        assert!(report.pending.is_empty());
        assert_eq!(report.counts.records, 0);
    }
}
