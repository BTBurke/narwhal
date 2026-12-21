//! logfmt logging for the client crates: one line per event, UTC timestamps.
//!
//! The app and the `mailsync` CLI call [`init`]; tests can install
//! [`debug_subscriber`] with a capturing writer. Every line looks like:
//!
//! ```text
//! ts=2026-12-13T07:39:38.845Z level=info target=mailsync::worker msg="sync done" mode=incremental rev=3n4jw6qib7j2e ops=2 ms=231
//! ```
//!
//! Span fields are included on every line inside them (a `sync` span's
//! `trigger=poll`). Values are quoted when they contain spaces, `=`, `"` or a
//! control character; quotes and backslashes are escaped and a newline becomes
//! `\n` (`AGENTS.md`, "Secrets and logs": callers must never put a token, key,
//! proof, nonce, record value or body in a field).
//!
//! Nothing here decides what is secret: it formats what it is given.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use jiff::fmt::temporal::DateTimePrinter;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::field::RecordFields;
use tracing_subscriber::fmt::FormattedFields;
use tracing_subscriber::fmt::format::{FormatEvent, FormatFields, Writer};
use tracing_subscriber::fmt::{FmtContext, MakeWriter};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Registry};

/// The crates whose debug logs the `debug` option turns on. Dependencies stay
/// at `info`.
const CLIENT_TARGETS: &[&str] = &[
    "applog",
    "signin",
    "spaces",
    "mailcache",
    "mailsync",
    "narwhal",
];

/// How [`init`] installs the subscriber.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Log our crates at debug (dependencies stay at info). `MAIL_LOG` wins.
    pub debug: bool,
    /// Append to this file, rotating the previous run to `<name>.1` at start.
    pub file: Option<PathBuf>,
    /// Also write to stderr.
    pub stderr: bool,
}

/// Install the process-wide subscriber.
///
/// `MAIL_LOG` (an [`EnvFilter`] string) overrides both the default level and
/// `debug`. The file is appended to; at startup the previous run is kept as
/// `<name>.1` and any older rotation is dropped.
pub fn init(options: Options) -> io::Result<()> {
    let filter = filter(&options);
    let stderr_layer = options.stderr.then(|| {
        tracing_subscriber::fmt::layer()
            .event_format(Logfmt)
            .fmt_fields(LogfmtFields)
            .with_writer(io::stderr)
    });
    let file_layer = match &options.file {
        Some(path) => {
            let handle = open_rotated(path)?;
            Some(
                tracing_subscriber::fmt::layer()
                    .event_format(Logfmt)
                    .fmt_fields(LogfmtFields)
                    .with_writer(Mutex::new(handle)),
            )
        }
        None => None,
    };
    Registry::default()
        .with(filter)
        .with(stderr_layer)
        .with(file_layer)
        .try_init()
        .map_err(|error| io::Error::other(error.to_string()))
}

/// A subscriber that writes every event at debug to `writer`, for tests. No
/// filter beyond the level, so a leak test sees everything the client emits.
pub fn debug_subscriber<W>(writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    tracing_subscriber::fmt()
        .event_format(Logfmt)
        .fmt_fields(LogfmtFields)
        .with_max_level(Level::DEBUG)
        .with_writer(writer)
        .finish()
}

/// An in-memory writer a test can keep reading while the subscriber writes.
#[derive(Clone, Default)]
pub struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    pub fn new() -> SharedBuffer {
        SharedBuffer(Arc::new(Mutex::new(Vec::new())))
    }

    /// Everything written so far.
    pub fn contents(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
}

impl io::Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'writer> MakeWriter<'writer> for SharedBuffer {
    type Writer = SharedBuffer;

    fn make_writer(&'writer self) -> Self::Writer {
        self.clone()
    }
}

fn filter(options: &Options) -> EnvFilter {
    if let Ok(value) = std::env::var("MAIL_LOG")
        && !value.trim().is_empty()
        && let Ok(filter) = EnvFilter::try_new(&value)
    {
        return filter;
    }
    // atproto-identity logs a failed half of handle resolution (no `_atproto`
    // TXT record, say) at error even when the other half answered. The
    // signin crate logs a resolution that really failed, with its error.
    let quiet = ",atproto_identity::resolve=off";
    if options.debug {
        let mut directives = String::from("info");
        directives.push_str(quiet);
        for target in CLIENT_TARGETS {
            directives.push(',');
            directives.push_str(target);
            directives.push_str("=debug");
        }
        EnvFilter::new(directives)
    } else {
        EnvFilter::new(format!("info{quiet}"))
    }
}

fn open_rotated(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let rotated = rotated_name(path, 1);
    let _ = std::fs::remove_file(&rotated);
    let _ = std::fs::remove_file(rotated_name(path, 2));
    match std::fs::rename(path, &rotated) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    OpenOptions::new().create(true).append(true).open(path)
}

fn rotated_name(path: &Path, generation: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{generation}"));
    PathBuf::from(name)
}

/// The error and its whole cause chain, one line, for an `error=` field.
pub fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut out = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let text = cause.to_string();
        if !text.is_empty() {
            if !out.is_empty() {
                out.push_str(": ");
            }
            out.push_str(&text);
        }
        source = cause.source();
    }
    out
}

/// The logfmt event formatter.
#[derive(Clone, Copy, Debug, Default)]
pub struct Logfmt;

impl<S, N> FormatEvent<S, N> for Logfmt
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        write!(
            writer,
            "ts={} level={} target={}",
            utc_millis(Timestamp::now()),
            meta.level().as_str().to_ascii_lowercase(),
            meta.target()
        )?;

        let mut visitor = EventFields::default();
        event.record(&mut visitor);
        write!(writer, " msg={}", quote(&visitor.message))?;

        // Root to leaf, so a parent span's fields come first.
        if let Some(scope) = ctx.event_scope() {
            for span in scope.from_root() {
                let extensions = span.extensions();
                if let Some(fields) = extensions.get::<FormattedFields<N>>() {
                    let fields = fields.fields.trim_end();
                    if !fields.is_empty() {
                        write!(writer, " {fields}")?;
                    }
                }
            }
        }

        for (name, value) in &visitor.fields {
            write!(writer, " {name}={}", quote(value))?;
        }
        writeln!(writer)
    }
}

/// Formats a span's fields as logfmt `name=value` pairs, for [`Logfmt`] to
/// include on every line inside the span.
#[derive(Clone, Copy, Debug, Default)]
pub struct LogfmtFields;

impl<'writer> FormatFields<'writer> for LogfmtFields {
    fn format_fields<R: RecordFields>(&self, writer: Writer<'writer>, fields: R) -> fmt::Result {
        let mut visitor = SpanFields {
            writer,
            first: true,
        };
        fields.record(&mut visitor);
        Ok(())
    }
}

struct SpanFields<'writer> {
    writer: Writer<'writer>,
    first: bool,
}

impl<'writer> SpanFields<'writer> {
    fn pair(&mut self, name: &str, value: &str) -> fmt::Result {
        if !self.first {
            write!(self.writer, " ")?;
        }
        self.first = false;
        write!(self.writer, "{name}={}", quote(value))
    }
}

impl Visit for SpanFields<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        let _ = self.pair(field.name(), value);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = self.pair(field.name(), &format!("{value:?}"));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        let _ = self.pair(field.name(), &value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        let _ = self.pair(field.name(), &value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        let _ = self.pair(field.name(), &value.to_string());
    }
}

#[derive(Default)]
struct EventFields {
    message: String,
    fields: Vec<(String, String)>,
}

impl Visit for EventFields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record(field, value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.record(field, format!("{value:?}"));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.record(field, value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.record(field, value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.record(field, value.to_string());
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.record(field, value.to_string());
    }
}

impl EventFields {
    fn record(&mut self, field: &Field, value: String) {
        if field.name() == "message" {
            self.message = value;
        } else {
            self.fields.push((field.name().to_owned(), value));
        }
    }
}

/// Quote a logfmt value when it needs it. Backslash, quote and the usual
/// whitespace escapes are the only ones written; other control characters are
/// replaced by a space so one event stays one line.
fn quote(value: &str) -> String {
    let needs_quotes = value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '=' | '"' | '\\') || c.is_control());
    if !needs_quotes {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn utc_millis(timestamp: Timestamp) -> String {
    let mut out = String::new();
    let printer = DateTimePrinter::new().precision(Some(3));
    let _ = printer.print_timestamp(&timestamp, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::{info, info_span};

    fn capture<F: FnOnce()>(emit: F) -> String {
        let buffer = SharedBuffer::new();
        let subscriber = debug_subscriber(buffer.clone());
        tracing::subscriber::with_default(subscriber, emit);
        String::from_utf8(buffer.contents()).unwrap()
    }

    #[test]
    fn escaping_quotes_only_what_needs_it() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote("two words"), "\"two words\"");
        assert_eq!(quote("a=b"), "\"a=b\"");
        assert_eq!(quote("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote("back\\slash"), "\"back\\\\slash\"");
        assert_eq!(quote("one\ntwo"), "\"one\\ntwo\"");
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("tab\there"), "\"tab\\there\"");
    }

    #[test]
    fn fields_are_in_order_and_span_fields_follow() {
        let line = capture(|| {
            let span = info_span!("sync", trigger = "poll", rev = "3n4");
            let _guard = span.enter();
            info!(kind = "incremental", ops = 2_i64, "sync done");
        });
        let line = line.trim();
        let at = |needle: &str| {
            line.find(needle)
                .unwrap_or_else(|| panic!("{needle}: {line}"))
        };
        assert!(at("ts=") < at("level="), "{line}");
        assert!(at("level=") < at("target="), "{line}");
        assert!(at("target=") < at("msg="), "{line}");
        assert!(at("msg=") < at("trigger="), "{line}");
        assert!(at("trigger=") < at("kind="), "{line}");
        assert!(at("kind=") < at("ops="), "{line}");
        assert!(line.contains("level=info"), "{line}");
        assert!(line.contains("target=applog::tests"), "{line}");
        assert!(line.contains("msg=\"sync done\""), "{line}");
        assert!(line.contains("trigger=poll"), "{line}");
        assert!(line.contains("rev=3n4"), "{line}");
        assert!(line.contains("ops=2"), "{line}");
        assert!(line.starts_with("ts="), "{line}");
        // RFC 3339 UTC with milliseconds.
        let ts = line.strip_prefix("ts=").unwrap().split(' ').next().unwrap();
        assert_eq!(ts.len(), 24, "{ts}");
        assert!(ts.ends_with('Z'), "{ts}");
    }

    #[test]
    fn chain_joins_every_cause() {
        #[derive(Debug)]
        struct Cause(&'static str);
        impl fmt::Display for Cause {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.0)
            }
        }
        impl std::error::Error for Cause {}

        #[derive(Debug)]
        struct Outer(Cause);
        impl fmt::Display for Outer {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("could not be sent")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        assert_eq!(
            chain(&Outer(Cause("connect"))),
            "could not be sent: connect"
        );
    }
}
