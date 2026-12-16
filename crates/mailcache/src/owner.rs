//! The account owner's own email address.
//!
//! comail has no record that maps a mailbox space to an address: the user's
//! space is keyed by DID only, and an `email.atmos.submissionIntent` carries
//! the sender of one send, not the account's canonical address. The address
//! is therefore resolved from the best source available, in order:
//!
//! 1. the user's `config.toml` (`address = "..."`);
//! 2. the latest `submissionIntent.sender` in the mailbox's records;
//! 3. a heuristic: the most common To/Cc address in received messages on the
//!    account's domain, taken from sent mail (or intents) where possible and
//!    `comail.at` otherwise;
//! 4. nothing: [`AddressSource::Unknown`], never a placeholder address.
//!
//! The heuristic is only a guess: Bcc, mailing lists and aliases mislead it.
//! Its result is marked as such by [`AddressSource::Heuristic`].

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use comail::records::{Record, collection};
use rusqlite::Connection;

use crate::error::Result;

/// Where the account's own address came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressSource {
    /// `address` in the user's `config.toml`.
    Config,
    /// The latest `submissionIntent.sender` in the mailbox's records.
    Sender,
    /// The most common To/Cc address on the account's domain: a guess.
    Heuristic,
    /// Nothing found; there is no placeholder.
    Unknown,
}

impl AddressSource {
    /// A short, stable name for logs and diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            AddressSource::Config => "config",
            AddressSource::Sender => "sender",
            AddressSource::Heuristic => "heuristic",
            AddressSource::Unknown => "unknown",
        }
    }
}

/// The resolved owner address and its source. `address` is `None` exactly
/// when `source` is [`AddressSource::Unknown`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerAddress {
    pub address: Option<String>,
    pub source: AddressSource,
}

impl OwnerAddress {
    fn unknown() -> Self {
        Self {
            address: None,
            source: AddressSource::Unknown,
        }
    }
}

/// The cheap inputs owner resolution depends on. When they are unchanged the
/// cached result still holds, so the heuristic does not run again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerInputs {
    configured: Option<String>,
    intent_count: i64,
    intent_max_rkey: Option<String>,
    stored_bodies: i64,
}

struct Intent {
    rkey: String,
    sender: String,
    not_before: Option<String>,
}

/// Read the cheap inputs owner resolution depends on.
pub(crate) fn inputs(
    state: &Connection,
    blobs: &Connection,
    configured: Option<&str>,
) -> Result<OwnerInputs> {
    let configured = configured
        .map(str::trim)
        .filter(|address| !address.is_empty())
        .map(str::to_owned);
    let (intent_count, intent_max_rkey): (i64, Option<String>) = state.query_row(
        "SELECT COUNT(*), MAX(rkey) FROM records WHERE collection = ?1",
        [collection::SUBMISSION_INTENT],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let stored_bodies: i64 = blobs.query_row("SELECT COUNT(*) FROM blobs", [], |row| row.get(0))?;
    Ok(OwnerInputs {
        configured,
        intent_count,
        intent_max_rkey,
        stored_bodies,
    })
}

/// Resolve the owner's address from `inputs`, which must have just been read
/// with [`inputs`].
pub(crate) fn resolve(
    state: &Connection,
    blobs: &Connection,
    inputs: &OwnerInputs,
) -> Result<OwnerAddress> {
    if let Some(address) = inputs.configured.as_deref() {
        return Ok(OwnerAddress {
            address: Some(address.to_owned()),
            source: AddressSource::Config,
        });
    }

    let intents = submission_intents(state)?;
    if let Some(sender) = latest_sender(&intents) {
        let sender = sender.trim();
        if !sender.is_empty() {
            return Ok(OwnerAddress {
                address: Some(sender.to_owned()),
                source: AddressSource::Sender,
            });
        }
    }

    let domain = account_domain(state, &intents)?;
    if let Some(address) = heuristic(state, blobs, &domain, inputs.stored_bodies)? {
        return Ok(OwnerAddress {
            address: Some(address),
            source: AddressSource::Heuristic,
        });
    }

    Ok(OwnerAddress::unknown())
}

fn submission_intents(state: &Connection) -> Result<Vec<Intent>> {
    let mut stmt = state.prepare(
        "SELECT rkey, value FROM records WHERE collection = ?1
          ORDER BY rkey",
    )?;
    let rows = stmt.query_map([collection::SUBMISSION_INTENT], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut intents = Vec::new();
    let mut skipped = 0usize;
    for row in rows {
        let (rkey, value) = row?;
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&value) else {
            skipped += 1;
            continue;
        };
        let Ok(Record::SubmissionIntent(intent)) =
            Record::decode(collection::SUBMISSION_INTENT, &parsed)
        else {
            skipped += 1;
            continue;
        };
        intents.push(Intent {
            rkey,
            sender: intent.sender,
            not_before: intent.not_before,
        });
    }
    if skipped > 0 {
        tracing::warn!(
            skipped,
            "some stored submission intents could not be decoded"
        );
    }
    Ok(intents)
}

/// The latest intent: newest `notBefore` when there is one, else newest rkey.
fn latest_sender(intents: &[Intent]) -> Option<&str> {
    intents
        .iter()
        .max_by(|a, b| compare_intents(a, b))
        .map(|intent| intent.sender.as_str())
}

fn compare_intents(a: &Intent, b: &Intent) -> Ordering {
    match (&a.not_before, &b.not_before) {
        (Some(x), Some(y)) => match (x.parse::<jiff::Timestamp>(), y.parse::<jiff::Timestamp>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => x.cmp(y),
        },
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
    .then_with(|| a.rkey.cmp(&b.rkey))
}

/// The domain the account's own address lives on: the most common domain of
/// sent mail's From addresses and of submission intents' senders, falling
/// back to `comail.at`.
fn account_domain(state: &Connection, intents: &[Intent]) -> Result<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for intent in intents {
        if let Some(domain) = domain_of(&intent.sender) {
            *counts.entry(domain).or_insert(0) += 1;
        }
    }
    let mut stmt = state.prepare(
        "SELECT DISTINCT m.from_addr
           FROM messages m
           JOIN message_folders mf ON mf.logical_id = m.logical_id
           JOIN folders f ON f.folder_id = mf.folder_id
          WHERE m.live = 1
            AND f.live = 1
            AND f.role = 'sent'
            AND m.from_addr IS NOT NULL
            AND m.from_addr <> ''",
    )?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    for row in rows {
        if let Some(domain) = domain_of(&row?) {
            *counts.entry(domain).or_insert(0) += 1;
        }
    }
    // BTreeMap iterates in address order, so equal counts pick the smallest
    // domain deterministically.
    let mut best: Option<(String, usize)> = None;
    for (domain, count) in counts {
        if best.as_ref().is_none_or(|(_, highest)| count > *highest) {
            best = Some((domain, count));
        }
    }
    Ok(best
        .map(|(domain, _)| domain)
        .unwrap_or_else(|| "comail.at".to_owned()))
}

/// How many received messages the heuristic samples: the newest ones with
/// stored bodies, so a large mailbox stays quick.
const SAMPLE_LIMIT: usize = 500;

/// The most common To/Cc address on `domain` across the newest received
/// messages whose body is stored, using only their header blocks. Ties pick
/// the lexicographically smallest address.
fn heuristic(
    state: &Connection,
    blobs: &Connection,
    domain: &str,
    stored_bodies: i64,
) -> Result<Option<String>> {
    if stored_bodies == 0 {
        return Ok(None);
    }
    let mut stored = HashSet::new();
    {
        let mut stmt = blobs.prepare("SELECT cid FROM blobs")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            stored.insert(row?);
        }
    }
    let mut stmt = state.prepare(
        "SELECT m.blob_cid, MAX(COALESCE(m.delivered_at, m.sent_at, '')) AS received
           FROM messages m
          WHERE m.live = 1
            AND NOT EXISTS (
              SELECT 1 FROM message_folders mf
                JOIN folders f ON f.folder_id = mf.folder_id
               WHERE mf.logical_id = m.logical_id
                 AND f.role IN ('sent', 'drafts')
            )
          GROUP BY m.blob_cid
          ORDER BY received DESC, m.blob_cid DESC",
    )?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut cids = Vec::new();
    for row in rows {
        let cid = row?;
        if !stored.contains(&cid) {
            continue;
        }
        cids.push(cid);
        if cids.len() == SAMPLE_LIMIT {
            break;
        }
    }

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for cid in cids {
        let Some(head) = crate::blobs::read_head(blobs, &cid)? else {
            continue;
        };
        let message = mailbody::Message::parse(&head);
        let mut addresses: Vec<String> = message
            .to()
            .into_iter()
            .map(|(_, address)| address)
            .collect();
        if let Some(cc) = message.headers().text("cc") {
            addresses.extend(
                split_addresses(&cc)
                    .into_iter()
                    .map(|address| mailbody::mime::parse_address(&address).1),
            );
        }
        for address in addresses {
            if domain_of(&address).as_deref() != Some(domain) {
                continue;
            }
            let address = address.trim().to_lowercase();
            let Some((local, _)) = address.split_once('@') else {
                continue;
            };
            if local.is_empty() || address.ends_with('@') {
                continue;
            }
            *counts.entry(address).or_insert(0) += 1;
        }
    }

    // BTreeMap iteration is sorted, so the first highest count wins ties.
    let mut best: Option<(String, usize)> = None;
    for (address, count) in counts {
        if best.as_ref().is_none_or(|(_, highest)| count > *highest) {
            best = Some((address, count));
        }
    }
    Ok(best.map(|(address, _)| address))
}

fn domain_of(address: &str) -> Option<String> {
    let (_, domain) = address.trim().rsplit_once('@')?;
    let domain = domain.trim().trim_end_matches('>').to_lowercase();
    (!domain.is_empty()).then_some(domain)
}

/// Split an address list on commas outside quotes and angle brackets.
pub(crate) fn split_addresses(raw: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let (mut quoted, mut angle) = (false, false);
    for c in raw.chars() {
        let cur = out.last_mut().expect("never empty");
        match c {
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' if !quoted && !angle => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.retain(|a| !a.trim().is_empty());
    out
}
