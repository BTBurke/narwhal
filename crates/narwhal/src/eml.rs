//! Real `.eml` files as a folder, for working on the reader with real mail:
//! `just dev --eml testdata` (or `MAIL_EML_DIR=testdata`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fixtures::{Attachment, Flags, ImportedMessage};

/// The directory named by `--eml DIR` or `MAIL_EML_DIR`.
pub fn dir_from_args() -> Option<PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--eml" {
            return args.next().map(PathBuf::from);
        }
        if let Some(dir) = arg.strip_prefix("--eml=") {
            return Some(dir.into());
        }
    }
    std::env::var_os("MAIL_EML_DIR").map(PathBuf::from)
}

/// Every `.eml` in `dir`, parsed for the list. Unreadable files are
/// reported and skipped.
pub fn load(dir: &Path) -> Vec<ImportedMessage> {
    let mut paths: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("eml")))
            .collect(),
        Err(err) => {
            tracing::error!(dir = %dir.display(), error = %err, "eml");
            return Vec::new();
        }
    };
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| match std::fs::read(&path) {
            Ok(raw) => Some(imported(raw, Flags::default())),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "eml");
                None
            }
        })
        .collect()
}

/// Parse raw bytes for the list; `flags` as the source has them.
pub fn imported(raw: Vec<u8>, flags: Flags) -> ImportedMessage {
    let (message, reader) = mailbody::reader_from_raw(&raw);
    ImportedMessage {
        from: message.from(),
        to: message.to(),
        cc: message.cc(),
        subject: message.subject(),
        snippet: reader.snippet,
        received_at: message.date().unwrap_or_else(jiff::Timestamp::now),
        attachments: message
            .attachments()
            .into_iter()
            .map(|a| Attachment {
                name: a.name,
                mime_type: a.mime_type,
                size: a.size,
            })
            .collect(),
        flags,
        raw: Arc::from(raw),
    }
}
