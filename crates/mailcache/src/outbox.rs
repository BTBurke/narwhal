//! Messages on their way out (`docs/local-store.md`, "Sending").
//!
//! A message the user sends is kept here, whole, until its fate is known: its
//! bytes in `blobs.sqlite` (which are the Sent copy's body, so it is never
//! downloaded again) and one `outbox` row in `state.sqlite`. Everything a
//! write needs is decided when the message is queued (its operation id and
//! timestamps above all), so a retry builds the same records under the same
//! keys and a message is never sent twice.

use std::collections::BTreeMap;

use comail::records::collection;
use comail::{BlobRef, Invalid, Record, ids};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::error::{Error, Result};
use crate::{Cache, blobs, new_operation_id, short};

/// Where an outgoing message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutgoingState {
    /// Only on this device, or not known to be complete on the PDS.
    Queued,
    /// The PDS has the Sent copy and the submission: comail's relay is next.
    Submitted,
    /// It won't go out, or not to everyone. Kept until the user has seen it.
    Failed,
}

impl OutgoingState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Submitted => "submitted",
            Self::Failed => "failed",
        }
    }
}

/// A message on its way out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingMessage {
    pub operation_id: String,
    pub state: OutgoingState,
    /// The envelope sender.
    pub sender: String,
    /// The envelope recipients, Bcc included: sorted, each once.
    pub recipients: Vec<String>,
    /// The bytes, under this CID in the body store.
    pub blob_cid: String,
    /// The `message` record's key.
    pub fingerprint: String,
    pub logical_id: String,
    pub created_at: String,
    /// The relay waits until then.
    pub not_before: String,
    pub attempts: i64,
    /// Why the last attempt, or the message, failed: short and safe.
    pub last_error: Option<String>,
    /// The recipients the relay could not deliver to, each with its reason.
    pub undelivered: Vec<(String, String)>,
}

impl OutgoingMessage {
    /// What the `message` record's `sourceKey` is, as comail's webmail
    /// writes it.
    pub fn source_key(&self) -> String {
        source_key(&self.operation_id)
    }
}

fn source_key(operation_id: &str) -> String {
    format!("webmail-send:{operation_id}")
}

/// A submitted message whose fate the last sync brought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    pub operation_id: String,
    pub delivered: bool,
}

const COLUMNS: &str = "operation_id, state, sender, recipients, blob_cid, fingerprint, logical_id, \
     created_at, not_before, attempts, last_error, undelivered";

impl Cache {
    /// Queue a message's bytes for sending from `sender` to `recipients`
    /// (Bcc included). Returns its operation id. `delay` is how long the
    /// relay waits before it delivers.
    ///
    /// Anything comail would refuse is refused here, so what is queued can be
    /// sent.
    pub fn queue_outgoing(
        &mut self,
        raw: &[u8],
        sender: &str,
        recipients: &[String],
        delay: std::time::Duration,
    ) -> Result<String> {
        let mut recipients = recipients.to_vec();
        recipients.sort();
        recipients.dedup();
        let operation_id = new_operation_id(&self.state)?;
        let source_key = source_key(&operation_id);
        let now = jiff::Timestamp::now();
        let created_at = comail::intent::timestamp(now);
        let not_before = now.as_second().saturating_add(delay.as_secs() as i64);
        let not_before = jiff::Timestamp::from_second(not_before)
            .map(comail::intent::timestamp)
            .map_err(|_| Error::Invalid(Invalid::new("notBefore is out of range")))?;

        let fingerprint = ids::delivery_fingerprint(&self.did, &source_key, raw);
        let logical_id = ids::logical_message_id(&self.did, &source_key, &fingerprint);
        let blob = BlobRef::for_message(raw);
        let blob_cid = blob.link.cid.clone();
        // Building the batches validates them.
        comail::intent::store_sent_copy(&self.did, raw, blob, &source_key, &created_at)
            .map_err(Error::Invalid)?;
        comail::intent::submission_intent(
            &self.did,
            &operation_id,
            &logical_id,
            &fingerprint,
            sender,
            &recipients,
            &not_before,
        )
        .map_err(Error::Invalid)?;

        // The bytes first: a row always has them.
        blobs::put(&self.blobs, &blob_cid, raw)?;
        self.state.execute(
            "INSERT INTO outbox (operation_id, state, sender, recipients, blob_cid, fingerprint,
                                 logical_id, created_at, not_before, attempts, undelivered)
             VALUES (?1, 'queued', ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, '[]')",
            params![
                operation_id,
                sender,
                serde_json::to_string(&recipients)?,
                blob_cid,
                fingerprint,
                logical_id,
                created_at,
                not_before
            ],
        )?;
        Ok(operation_id)
    }

    /// The outgoing messages in `state`, oldest first.
    pub fn outgoing(&self, state: OutgoingState) -> Result<Vec<OutgoingMessage>> {
        let mut stmt = self.state.prepare(&format!(
            "SELECT {COLUMNS} FROM outbox WHERE state = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([state.as_str()], row_from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// One outgoing message, if its fate isn't settled and seen.
    pub fn outgoing_message(&self, operation_id: &str) -> Result<Option<OutgoingMessage>> {
        Ok(self
            .state
            .query_row(
                &format!("SELECT {COLUMNS} FROM outbox WHERE operation_id = ?1"),
                [operation_id],
                row_from,
            )
            .optional()?)
    }

    /// Count an attempt, before anything leaves the device.
    pub fn outgoing_attempt(&mut self, operation_id: &str) -> Result<()> {
        self.state.execute(
            "UPDATE outbox SET attempts = attempts + 1 WHERE operation_id = ?1",
            [operation_id],
        )?;
        Ok(())
    }

    /// Record why an attempt failed; the message stays queued. `reason` must
    /// be short and safe: a status, never a body or an address.
    pub fn outgoing_error(&mut self, operation_id: &str, reason: &str) -> Result<()> {
        self.state.execute(
            "UPDATE outbox SET last_error = ?2 WHERE operation_id = ?1",
            params![operation_id, short(reason)],
        )?;
        Ok(())
    }

    /// The PDS has both the copy and the submission.
    pub fn outgoing_submitted(&mut self, operation_id: &str) -> Result<()> {
        self.state.execute(
            "UPDATE outbox SET state = 'submitted', last_error = NULL
              WHERE operation_id = ?1 AND state = 'queued'",
            [operation_id],
        )?;
        Ok(())
    }

    /// The message can't be sent as it is. It is kept for the user.
    pub fn outgoing_failed(&mut self, operation_id: &str, reason: &str) -> Result<()> {
        self.state.execute(
            "UPDATE outbox SET state = 'failed', last_error = ?2 WHERE operation_id = ?1",
            params![operation_id, short(reason)],
        )?;
        Ok(())
    }

    /// Forget a message: its fate is settled and, if it failed, seen. The
    /// bytes go too, unless a message in the mailbox has them as its body.
    pub fn forget_outgoing(&mut self, operation_id: &str) -> Result<()> {
        let Some(message) = self.outgoing_message(operation_id)? else {
            return Ok(());
        };
        self.state
            .execute("DELETE FROM outbox WHERE operation_id = ?1", [operation_id])?;
        let used: bool = self.state.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages WHERE blob_cid = ?1)",
            [&message.blob_cid],
            |row| row.get(0),
        )?;
        if !used {
            blobs::delete_body(&self.blobs, &message.blob_cid)?;
        }
        Ok(())
    }

    /// Whether the PDS is known to have this record.
    pub fn has_record(&self, collection: &str, rkey: &str) -> Result<bool> {
        Ok(crate::stored_cid(&self.state, collection, rkey)?.is_some())
    }

    /// Match the relay's results against the submitted messages. A message
    /// every recipient's server accepted is done with and forgotten; one the
    /// relay gave up on, for anyone, becomes [`OutgoingState::Failed`].
    pub fn settle_outgoing(&mut self) -> Result<Vec<Settled>> {
        let submitted = self.outgoing(OutgoingState::Submitted)?;
        if submitted.is_empty() {
            return Ok(Vec::new());
        }
        let decisions = decisions(&self.state)?;
        let mut settled = Vec::new();
        for message in submitted {
            let Some(decision) = decisions.get(&message.operation_id) else {
                continue;
            };
            let Some(undelivered) = decision.undelivered(&message.recipients) else {
                continue;
            };
            let delivered = undelivered.is_empty();
            if delivered {
                self.forget_outgoing(&message.operation_id)?;
            } else {
                self.state.execute(
                    "UPDATE outbox SET state = 'failed', undelivered = ?2 WHERE operation_id = ?1",
                    params![message.operation_id, serde_json::to_string(&undelivered)?],
                )?;
            }
            settled.push(Settled {
                operation_id: message.operation_id,
                delivered,
            });
        }
        Ok(settled)
    }
}

/// What the relay has recorded about one submission, over all its attempts.
#[derive(Default)]
struct Decision {
    cancelled: bool,
    /// The last word on each recipient: the attempt, the status, its code.
    outcomes: BTreeMap<String, (u32, String, Option<u16>)>,
}

impl Decision {
    /// Who it failed for, or `None` while it may still go out. Only
    /// `accepted` has been seen from comail so far, so the SMTP code decides
    /// for other words: 2xx is delivered, 4xx is tried again, and anything
    /// else has failed.
    fn undelivered(&self, recipients: &[String]) -> Option<Vec<(String, String)>> {
        if self.cancelled {
            let reason = "comail cancelled the delivery".to_owned();
            return Some(
                recipients
                    .iter()
                    .map(|r| (r.clone(), reason.clone()))
                    .collect(),
            );
        }
        let mut failed = Vec::new();
        for recipient in recipients {
            let (_, status, code) = self.outcomes.get(recipient)?;
            match code {
                _ if status == "accepted" => {}
                Some(200..=299) => {}
                Some(400..=499) => return None,
                Some(code) => failed.push((recipient.clone(), format!("{status}, SMTP {code}"))),
                None if matches!(status.as_str(), "deferred" | "pending") => return None,
                None => failed.push((recipient.clone(), status.clone())),
            }
        }
        Some(failed)
    }
}

fn decisions(conn: &Connection) -> Result<BTreeMap<String, Decision>> {
    let mut stmt =
        conn.prepare("SELECT collection, rkey, value FROM records WHERE collection IN (?1, ?2)")?;
    let rows = stmt.query_map(
        [
            collection::SUBMISSION_ATTEMPT,
            collection::SUBMISSION_RESULT,
        ],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    let mut out: BTreeMap<String, Decision> = BTreeMap::new();
    for row in rows {
        let (collection, rkey, value) = row?;
        match crate::derive::decode_entry(&collection, rkey, &value)?.record {
            Record::SubmissionAttempt(attempt) if attempt.decision != "send" => {
                out.entry(attempt.operation_id).or_default().cancelled = true;
            }
            Record::SubmissionResult(result) => {
                let decision = out.entry(result.operation_id).or_default();
                for outcome in result.outcomes {
                    let newer = decision
                        .outcomes
                        .get(&outcome.recipient)
                        .is_none_or(|(attempt, ..)| result.attempt >= *attempt);
                    if newer {
                        decision.outcomes.insert(
                            outcome.recipient,
                            (result.attempt, outcome.status, outcome.smtp_code),
                        );
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn row_from(row: &Row<'_>) -> rusqlite::Result<OutgoingMessage> {
    let state: String = row.get(1)?;
    let recipients: String = row.get(3)?;
    let undelivered: String = row.get(11)?;
    Ok(OutgoingMessage {
        operation_id: row.get(0)?,
        state: match state.as_str() {
            "queued" => OutgoingState::Queued,
            "submitted" => OutgoingState::Submitted,
            _ => OutgoingState::Failed,
        },
        sender: row.get(2)?,
        // Written above, so these parse.
        recipients: serde_json::from_str(&recipients).unwrap_or_default(),
        blob_cid: row.get(4)?,
        fingerprint: row.get(5)?,
        logical_id: row.get(6)?,
        created_at: row.get(7)?,
        not_before: row.get(8)?,
        attempts: row.get(9)?,
        last_error: row.get(10)?,
        undelivered: serde_json::from_str(&undelivered).unwrap_or_default(),
    })
}
