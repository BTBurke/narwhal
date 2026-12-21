//! The report dialog and the report it sends (`docs/reports.md`).
//!
//! A fault from the sync worker is a bug that will not fix itself
//! (`docs/local-store.md`, "Errors"). The app shows one modal dialog asking
//! the user to send an error report, because a desktop app never hears about
//! bugs otherwise. Faults arriving while the dialog is open join the same
//! report; the same kind of fault is shown once per run. The palette opens the
//! same dialog for an error report or for feedback: each has a text box, and
//! an error report includes the log unless the user unchecks it.
//!
//! This module is gpui-free: the state machine, the sentences and the report
//! building are unit-tested here, and [`crate::shell`] only draws them.

use std::collections::HashSet;
use std::path::PathBuf;

use mailcache::Counts;
use mailsync::Fault;
use mailsync::fault::kind;
use mailsync::report::{Details, FaultNote, PendingNote, Report, ReportType, Sender};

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

/// What the dialog says about what goes with the report.
pub fn what_goes(include_log: bool) -> &'static str {
    if include_log {
        "Your report will include your handle so we can reply. The log has \
         your account ID but no message contents, subjects, addresses or passwords."
    } else {
        "Your report will include your handle so we can reply."
    }
}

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
    /// What the open dialog sends.
    report_type: Option<ReportType>,
    /// Whether a fault opened it (its title and sentence say so).
    from_fault: bool,
    /// "Include Narwhal's log": on for an error report, off for feedback.
    include_log: bool,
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
        self.open(ReportType::Error);
        self.from_fault = true;
        true
    }

    /// The palette's "Send an error report…" or "Send feedback…": open the
    /// dialog with no new fault. Returns the report id. Opening it as the
    /// other type switches it over, keeping the id.
    pub fn open_manual(&mut self, report_type: ReportType) -> String {
        if self.open && self.report_type == Some(report_type) {
            return self.report_id.clone().unwrap_or_default();
        }
        self.from_fault = false;
        self.open(report_type).to_owned()
    }

    fn open(&mut self, report_type: ReportType) -> &str {
        self.open = true;
        self.report_type = Some(report_type);
        self.include_log = report_type == ReportType::Error;
        let id = self
            .report_id
            .get_or_insert_with(mailsync::report::new_report_id);
        id.as_str()
    }

    /// The × (and Esc): close it. The next new kind opens it again.
    pub fn dismiss(&mut self) {
        self.close();
    }

    fn close(&mut self) {
        self.open = false;
        self.report_id = None;
        self.report_type = None;
        self.from_fault = false;
    }

    /// What the open dialog sends.
    pub fn report_type(&self) -> ReportType {
        self.report_type.unwrap_or(ReportType::Error)
    }

    pub fn include_log(&self) -> bool {
        self.include_log
    }

    /// The "Include Narwhal's log" box.
    pub fn set_include_log(&mut self, include: bool) {
        self.include_log = include;
    }

    /// Whether `message` may be sent: feedback needs some text, an error
    /// report doesn't.
    pub fn can_send(&self, message: &str) -> bool {
        self.report_type() == ReportType::Error || !message.trim().is_empty()
    }

    /// The dialog's title.
    pub fn title(&self) -> &'static str {
        match (self.report_type(), self.from_fault) {
            (ReportType::Feedback, _) => "Send feedback",
            (ReportType::Error, true) => "Narwhal hit a problem",
            (ReportType::Error, false) => "Send an error report",
        }
    }

    /// The text box's placeholder.
    pub fn placeholder(&self) -> &'static str {
        match (self.report_type(), self.from_fault) {
            (ReportType::Feedback, _) => {
                "What would you like Narwhal to do? What gets in your way?"
            }
            (ReportType::Error, true) => "What were you doing when it happened? (optional)",
            (ReportType::Error, false) => "What went wrong, and what were you doing?",
        }
    }

    /// The report went (or is the one the user is looking at): close the
    /// dialog and forget the faults it carried. The kinds stay shown, so the
    /// same one doesn't pop up again in this run.
    pub fn sent(&mut self) {
        // Feedback carries no faults: they wait for the next error report.
        if self.report_type() == ReportType::Error {
            self.faults.clear();
        }
        self.close();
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

    /// The sentence under the title: what was hit, for a fault; a prompt
    /// otherwise.
    pub fn sentence(&self) -> &'static str {
        match (self.report_type(), self.from_fault) {
            (ReportType::Feedback, _) => {
                "Tell us what you'd like, or what isn't working for you. Markdown is fine."
            }
            (ReportType::Error, true) => sentence(self.faults.first()),
            (ReportType::Error, false) => {
                "Tell us what happened. The report goes to Narwhal's developers."
            }
        }
    }

    /// The report for the open dialog: its id and type, who it is from, the
    /// user's text, the faults so far (an error report), and with the log
    /// box checked the account's pending writes and counts (when there is an
    /// account) and the log's tail. `log` is only called then.
    pub fn report(
        &self,
        data: Option<&ReportData>,
        log: impl FnOnce() -> String,
        from: Sender,
        message: &str,
    ) -> Option<Report> {
        let report_id = self.report_id()?.to_owned();
        let report_type = self.report_type();
        let faults = match report_type {
            ReportType::Error => self.faults.clone(),
            ReportType::Feedback => Vec::new(),
        };
        let details = self.include_log.then(|| Details {
            pending: data.map(|data| data.pending.clone()).unwrap_or_default(),
            counts: data.map(|data| data.counts).unwrap_or_default(),
            log: log(),
        });
        Some(Report {
            report_id,
            report_type,
            version: crate::build_info::version().to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            created_at: mailsync::report::now(),
            from,
            message: message.trim_end().to_owned(),
            faults,
            details,
        })
    }
}

/// What the report says about the account: its pending writes and counts.
#[derive(Debug, Clone, Default)]
pub struct ReportData {
    pub pending: Vec<PendingNote>,
    pub counts: Counts,
}

/// Reports not sent yet ([`places::Home::reports`]).
pub fn reports_dir() -> Option<PathBuf> {
    Some(places::home()?.reports())
}

/// The app's log files, oldest first: `narwhal.log.1` then `narwhal.log`.
pub fn log_paths() -> Vec<PathBuf> {
    let Some(dir) = places::home().map(places::Home::logs) else {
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

        // Closed, then the same kinds stay quiet, a new one opens it.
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
        let id = problems.open_manual(ReportType::Error);
        assert!(problems.is_open());
        assert_eq!(problems.report_id(), Some(id.as_str()));
        assert_eq!(problems.title(), "Send an error report");
        assert!(problems.include_log());
        // Opening it again keeps the same report.
        assert_eq!(problems.open_manual(ReportType::Error), id);
        // As feedback: the log is off, and it needs text.
        problems.open_manual(ReportType::Feedback);
        assert_eq!(problems.title(), "Send feedback");
        assert!(!problems.include_log());
        assert!(!problems.can_send("  \n"));
        assert!(problems.can_send("A star button"));
    }

    #[test]
    fn a_fault_opens_an_error_report_whose_text_is_optional() {
        let mut problems = Problems::new();
        problems.on_fault(&fault(kind::WRITE_REFUSED), "t1");
        assert_eq!(problems.title(), "Narwhal hit a problem");
        assert_eq!(
            problems.sentence(),
            "A change you made couldn't be saved, so it was undone."
        );
        assert!(problems.include_log());
        assert!(problems.can_send(""));
    }

    #[test]
    fn feedback_leaves_the_faults_and_the_log_out() {
        let mut problems = Problems::new();
        problems.on_fault(&fault(kind::WRITE_REFUSED), "t1");
        problems.dismiss();
        problems.open_manual(ReportType::Feedback);
        let mut logged = false;
        let report = problems
            .report(
                None,
                || {
                    logged = true;
                    String::new()
                },
                Sender::default(),
                "More themes, please.\n\n",
            )
            .unwrap();
        assert!(!logged, "the log isn't read for a report without it");
        assert_eq!(report.report_type, ReportType::Feedback);
        assert!(report.faults.is_empty());
        assert!(report.details.is_none());
        assert_eq!(report.message, "More themes, please.");
        // The fault waits for the next error report.
        problems.sent();
        problems.open_manual(ReportType::Error);
        let report = problems
            .report(None, String::new, Sender::default(), "")
            .unwrap();
        assert_eq!(report.faults.len(), 1);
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
        let from = Sender {
            did: Some("did:plc:test".into()),
            handle: Some("alice.example.com".into()),
        };
        let report = problems
            .report(
                Some(&data),
                || "log line\n".to_owned(),
                from.clone(),
                "I moved it",
            )
            .expect("an open dialog has a report");
        assert_eq!(report.report_id, problems.report_id().unwrap());
        assert_eq!(report.report_type, ReportType::Error);
        assert_eq!(report.from, from);
        assert_eq!(report.message, "I moved it");
        assert_eq!(report.faults.len(), 1);
        assert_eq!(report.faults[0].kind, kind::WRITE_REFUSED);
        let details = report.details.as_ref().expect("the log is in by default");
        assert_eq!(details.pending.len(), 1);
        assert_eq!(details.counts.records, 10);
        assert_eq!(details.log, "log line\n");
        assert!(!report.version.is_empty());
        assert!(!report.os.is_empty());
        assert!(!report.arch.is_empty());
        // With no account, a report is still buildable.
        let report = problems
            .report(None, String::new, Sender::default(), "")
            .unwrap();
        let details = report.details.unwrap();
        assert!(details.pending.is_empty());
        assert_eq!(details.counts.records, 0);
        // Unchecked, the log and the account's state stay out.
        problems.set_include_log(false);
        let report = problems
            .report(Some(&data), String::new, Sender::default(), "")
            .unwrap();
        assert!(report.details.is_none());
        assert_eq!(report.faults.len(), 1);
    }
}
