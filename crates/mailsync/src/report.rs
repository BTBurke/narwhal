//! The report a fault offers to send (`docs/reports.md`).
//!
//! A report is JSON: a client-made id, its type (an error report or
//! feedback), the app's version, OS and arch, when it was made, the account
//! it is from, what the user typed, the faults that led to it, and, when the
//! user leaves the log in, the pending writes, the store's counts and the
//! tail of `narwhal.log`. It is written to
//! `<data dir>/narwhal/reports/<id>.json` before it is sent, so a send that
//! cannot reach the server is kept and tried again later.
//!
//! Nothing secret goes in one: no token, refresh token, DPoP key or proof,
//! nonce, delegation token, credential, MAC key, record value, message body,
//! subject or address (`AGENTS.md`, "Secrets and logs"). What this module
//! adds is counts, ids, kinds and the log, which already follows that rule,
//! and the user's own text, which they see before it goes.
//!
//! No gpui here: the report's contents are built from plain values, and the
//! app's dialog calls this.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mailcache::Counts;

use crate::Fault;

/// The most of the log a report carries.
pub const LOG_CAP: usize = 512 * 1024;

/// One fault, with when it was seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultNote {
    pub kind: &'static str,
    pub detail: String,
    pub op: Option<String>,
    /// RFC 3339 UTC.
    pub at: String,
}

impl FaultNote {
    pub fn new(fault: &Fault, at: impl Into<String>) -> FaultNote {
        FaultNote {
            kind: fault.kind,
            detail: fault.detail.clone(),
            op: fault.op.clone(),
            at: at.into(),
        }
    }
}

/// One pending intent, as the report lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingNote {
    /// The operation id.
    pub op: String,
    pub logical: String,
    /// move, delete, keywords, version, delete_pending or change.
    pub change: &'static str,
    pub attempts: i64,
    /// queued or sent.
    pub state: String,
    pub last_error: Option<String>,
}

impl From<&mailcache::Pending> for PendingNote {
    fn from(pending: &mailcache::Pending) -> PendingNote {
        PendingNote {
            op: pending.operation_id.clone(),
            logical: pending.logical_id.clone(),
            change: change_kind(&pending.change),
            attempts: pending.attempts,
            state: if pending.sent { "sent" } else { "queued" }.to_owned(),
            last_error: pending.last_error.clone(),
        }
    }
}

/// What a report is: an error report (from a fault, or the palette's "Send
/// an error report…") or feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportType {
    Error,
    Feedback,
}

impl ReportType {
    /// The JSON's `type`.
    pub fn as_str(self) -> &'static str {
        match self {
            ReportType::Error => "error",
            ReportType::Feedback => "feedback",
        }
    }
}

/// The account a report is from, as the app knows it. The service stores it
/// as claimed: nothing proves it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sender {
    pub did: Option<String>,
    pub handle: Option<String>,
}

/// What a report carries when the user leaves "Include Narwhal's log" on:
/// the pending writes, the store's counts and the log's tail.
#[derive(Debug, Clone, Default)]
pub struct Details {
    pub pending: Vec<PendingNote>,
    pub counts: Counts,
    /// The tail of the app's log, already capped.
    pub log: String,
}

/// A report, before it is JSON.
#[derive(Debug, Clone)]
pub struct Report {
    pub report_id: String,
    pub report_type: ReportType,
    pub version: String,
    pub os: String,
    pub arch: String,
    /// RFC 3339 UTC.
    pub created_at: String,
    pub from: Sender,
    /// What the user typed (Markdown), as typed. Never logged.
    pub message: String,
    /// The faults that opened the dialog; empty for feedback.
    pub faults: Vec<FaultNote>,
    /// `None` when the user left the log out.
    pub details: Option<Details>,
}

impl Report {
    /// JSON, pretty-printed so a person can read it.
    pub fn json(&self) -> String {
        let mut value = serde_json::json!({
            "report_id": self.report_id,
            "type": self.report_type.as_str(),
            "version": self.version,
            "os": self.os,
            "arch": self.arch,
            "created_at": self.created_at,
            "did": self.from.did,
            "handle": self.from.handle,
            "message": self.message,
            "faults": self.faults.iter().map(|fault| serde_json::json!({
                "kind": fault.kind,
                "detail": fault.detail,
                "op": fault.op,
                "at": fault.at,
            })).collect::<Vec<_>>(),
        });
        if let (Some(details), Some(object)) = (&self.details, value.as_object_mut()) {
            object.insert(
                "pending".into(),
                details
                    .pending
                    .iter()
                    .map(|pending| {
                        serde_json::json!({
                            "op": pending.op,
                            "logical": pending.logical,
                            "change": pending.change,
                            "attempts": pending.attempts,
                            "state": pending.state,
                            "last_error": pending.last_error,
                        })
                    })
                    .collect(),
            );
            let counts = &details.counts;
            object.insert(
                "counts".into(),
                serde_json::json!({
                    "records": counts.records,
                    "folders": counts.folders,
                    "messages": counts.messages,
                    "live_messages": counts.live_messages,
                    "problems": counts.problems,
                    "blobs": counts.blobs,
                    "queued": counts.queued,
                    "pending": counts.pending,
                }),
            );
            object.insert("log".into(), details.log.clone().into());
        }
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned())
    }
}

/// A report id made on the device: a UUID v4. Random bytes come from
/// `/dev/urandom` where there is one; elsewhere the clock, the process and a
/// counter still make it unique.
pub fn new_report_id() -> String {
    let mut bytes = [0u8; 16];
    let mut filled = false;
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        filled = file.read_exact(&mut bytes).is_ok();
    }
    if !filled {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos() as u64);
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut x = now
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .wrapping_add(count)
            .wrapping_add(u64::from(std::process::id()));
        for chunk in bytes.chunks_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            chunk.copy_from_slice(&x.to_le_bytes()[..chunk.len()]);
        }
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Whether `text` is a UUID-shaped id: eight, four, four, four and twelve
/// lowercase hex digits.
pub fn is_report_id(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(&groups).all(|(len, group)| {
            group.len() == *len
                && group
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
}

/// The tail of the app's log, at most `cap` bytes, cut at a line boundary.
/// `paths` are in order, oldest first: everything but the last is only read
/// when the last one is shorter than `cap`.
pub fn log_tail(paths: &[PathBuf], cap: usize) -> String {
    let mut bytes: Vec<u8> = Vec::new();
    for path in paths.iter().rev() {
        if bytes.len() >= cap {
            break;
        }
        let Ok(text) = std::fs::read(path) else {
            continue;
        };
        if bytes.is_empty() {
            bytes = text;
        } else {
            let mut older = text;
            older.extend_from_slice(&bytes);
            bytes = older;
        }
    }
    if bytes.len() > cap {
        bytes.drain(..bytes.len() - cap);
        // Start after the first partial line.
        match bytes.iter().position(|byte| *byte == b'\n') {
            Some(at) => {
                bytes.drain(..=at);
            }
            None => bytes.clear(),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `<reports dir>/<report_id>.json`.
pub fn report_path(dir: &Path, report_id: &str) -> PathBuf {
    dir.join(format!("{report_id}.json"))
}

/// Write `json` as the report `report_id`, creating the directory. Writing the
/// same id again replaces the file (the dialog can add faults before it is
/// sent).
pub fn write_report(dir: &Path, report_id: &str, json: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = report_path(dir, report_id);
    std::fs::write(&path, json)?;
    Ok(path)
}

/// The reports waiting to be sent, oldest name first.
pub fn queued_reports(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "json")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(is_report_id)
        })
        .collect();
    paths.sort();
    paths
}

/// The current time, RFC 3339 UTC.
pub fn now() -> String {
    jiff::Timestamp::now().to_string()
}

/// What kind of change a pending intent carries, for a report line.
pub fn change_kind(change: &comail::intent::Change) -> &'static str {
    if change.tombstone {
        "delete"
    } else if change.mailbox_ids.is_some() {
        "move"
    } else if change.version.is_some() {
        "version"
    } else if change.delete_pending.is_some() {
        "delete_pending"
    } else if !change.keywords.is_empty() {
        "keywords"
    } else {
        "change"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir().expect("a temp dir")
    }

    fn report() -> Report {
        Report {
            report_id: "0f8fad5b-d9cb-469f-a165-70867728950e".into(),
            report_type: ReportType::Error,
            version: "0.1.0".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            created_at: "2026-12-13T10:00:00Z".into(),
            from: Sender {
                did: Some("did:plc:abcdefghijklmnopqrstuvwx".into()),
                handle: Some("alice.example.com".into()),
            },
            message: "I moved a message and it **came back**.".into(),
            faults: vec![FaultNote {
                kind: crate::fault::kind::WRITE_REFUSED,
                detail: "HTTP 400 InvalidRequest".into(),
                op: Some("11111111-2222-4333-8444-555555555555".into()),
                at: "2026-12-13T10:00:00Z".into(),
            }],
            details: Some(Details {
                pending: vec![PendingNote {
                    op: "11111111-2222-4333-8444-555555555555".into(),
                    logical: "3mwcj3b6vak22".into(),
                    change: "move",
                    attempts: 1,
                    state: "sent".into(),
                    last_error: Some("HTTP 500".into()),
                }],
                counts: Counts {
                    records: 10,
                    folders: 7,
                    messages: 3,
                    live_messages: 3,
                    problems: 0,
                    blobs: 2,
                    queued: 1,
                    pending: 1,
                },
                log: "ts=2026-12-13T10:00:00.000Z level=info target=mailsync::worker msg=\"sync done\"\n"
                    .into(),
            }),
        }
    }

    #[test]
    fn a_report_has_the_fields_a_reader_needs() {
        let value: serde_json::Value = serde_json::from_str(&report().json()).unwrap();
        assert_eq!(value["report_id"], "0f8fad5b-d9cb-469f-a165-70867728950e");
        assert_eq!(value["type"], "error");
        assert_eq!(value["did"], "did:plc:abcdefghijklmnopqrstuvwx");
        assert_eq!(value["handle"], "alice.example.com");
        assert_eq!(value["message"], "I moved a message and it **came back**.");
        assert_eq!(value["version"], "0.1.0");
        assert_eq!(value["os"], "linux");
        assert_eq!(value["arch"], "x86_64");
        assert_eq!(value["created_at"], "2026-12-13T10:00:00Z");
        assert_eq!(value["faults"][0]["kind"], "write-refused");
        assert_eq!(value["faults"][0]["detail"], "HTTP 400 InvalidRequest");
        assert_eq!(
            value["faults"][0]["op"],
            "11111111-2222-4333-8444-555555555555"
        );
        assert_eq!(value["faults"][0]["at"], "2026-12-13T10:00:00Z");
        assert_eq!(
            value["pending"][0]["op"],
            "11111111-2222-4333-8444-555555555555"
        );
        assert_eq!(value["pending"][0]["logical"], "3mwcj3b6vak22");
        assert_eq!(value["pending"][0]["change"], "move");
        assert_eq!(value["pending"][0]["attempts"], 1);
        assert_eq!(value["pending"][0]["state"], "sent");
        assert_eq!(value["pending"][0]["last_error"], "HTTP 500");
        assert_eq!(value["counts"]["records"], 10);
        assert_eq!(value["counts"]["live_messages"], 3);
        assert_eq!(value["counts"]["problems"], 0);
        assert_eq!(value["counts"]["queued"], 1);
        assert!(value["log"].as_str().unwrap().contains("msg=\"sync done\""));
    }

    #[test]
    fn a_report_carries_nothing_it_should_not() {
        // The keys are fixed: a report adds no field a token, key, nonce or
        // record value could hide in. The leak test in `tests/worker.rs`
        // covers the values a real run puts in.
        let value: serde_json::Value = serde_json::from_str(&report().json()).unwrap();
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "report_id",
                "type",
                "version",
                "os",
                "arch",
                "created_at",
                "did",
                "handle",
                "message",
                "faults",
                "pending",
                "counts",
                "log"
            ]
        );
        let fault_keys: Vec<&str> = value["faults"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(fault_keys, ["kind", "detail", "op", "at"]);
        let pending_keys: Vec<&str> = value["pending"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            pending_keys,
            ["op", "logical", "change", "attempts", "state", "last_error"]
        );
    }

    #[test]
    fn without_the_log_a_report_has_no_details() {
        let report = Report {
            report_type: ReportType::Feedback,
            faults: Vec::new(),
            from: Sender::default(),
            details: None,
            ..report()
        };
        let value: serde_json::Value = serde_json::from_str(&report.json()).unwrap();
        assert_eq!(value["type"], "feedback");
        assert!(value["did"].is_null() && value["handle"].is_null());
        for gone in ["pending", "counts", "log"] {
            assert!(value.get(gone).is_none(), "{gone} is there");
        }
    }

    #[test]
    fn ids_are_uuid_shaped_and_unique() {
        let first = new_report_id();
        let second = new_report_id();
        assert!(is_report_id(&first), "{first}");
        assert!(is_report_id(&second), "{second}");
        assert_ne!(first, second);
        assert_eq!(first.as_bytes()[14], b'4', "{first}");
        assert!(!is_report_id("not-a-uuid"));
        assert!(!is_report_id("0F8FAD5B-D9CB-469F-A165-70867728950E"));
    }

    #[test]
    fn the_log_tail_is_capped_at_a_line_boundary() {
        let dir = tempdir();
        let current = dir.path().join("narwhal.log");
        let older = dir.path().join("narwhal.log.1");
        let lines: String = (0..2000)
            .map(|n| format!("line {n} of the log, about thirty bytes\n"))
            .collect();
        std::fs::write(&current, &lines).unwrap();
        std::fs::write(&older, "older line\n").unwrap();

        let cap = 1024;
        let tail = log_tail(&[older.clone(), current.clone()], cap);
        assert!(tail.len() <= cap, "{} > {cap}", tail.len());
        assert!(!tail.is_empty());
        // Whole lines only: it starts at a line start and ends with a newline.
        assert!(
            tail.starts_with("line "),
            "{:?}",
            &tail[..24.min(tail.len())]
        );
        assert!(tail.ends_with('\n'));
        assert!(tail.lines().all(|line| line.starts_with("line ")));

        // A short log is read whole, with the rotated one in front.
        let tail = log_tail(&[older, current], LOG_CAP);
        assert!(tail.starts_with("older line\n"), "{}", &tail[..20]);
        assert!(tail.contains("line 1999"));
    }

    #[test]
    fn a_missing_log_is_no_log() {
        assert_eq!(
            log_tail(&[PathBuf::from("/nonexistent/narwhal.log")], 1024),
            ""
        );
    }

    #[test]
    fn a_report_is_written_and_listed_until_it_is_sent() {
        let dir = tempdir();
        let dir = dir.path().join("reports");
        let report = report();
        let path = write_report(&dir, &report.report_id, &report.json()).unwrap();
        assert!(path.exists());
        assert_eq!(queued_reports(&dir), vec![path.clone()]);
        // Writing it again replaces the file.
        write_report(&dir, &report.report_id, "{}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        std::fs::remove_file(&path).unwrap();
        assert!(queued_reports(&dir).is_empty());
    }
}
