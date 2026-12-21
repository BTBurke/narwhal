//! Sending (`docs/local-store.md`, "Sending"; `docs/comail.md`, "Sending"):
//! the queued messages, each taken through uploading its bytes, writing the
//! Sent copy and writing the submission that hands it to comail's relay.
//!
//! Like a change, every step starts from a verified view and is skipped when
//! its record is already there, so an attempt that stopped anywhere (a lost
//! answer, a quit) is picked up where it was and never done twice.

use comail::BlobRef;
use comail::records::{MESSAGE_MIME, collection};
use mailcache::{OutgoingMessage, OutgoingState};
use tracing::{Instrument as _, debug, info, info_span, warn};

use crate::worker::{Answer, answer};
use crate::{Event, Failure, Fault, Worker, fault};

/// How one attempt at a message ended, short of a failure to retry.
enum Attempt {
    Submitted,
    /// Written, but the sync after it did not bring the record back yet.
    Unconfirmed,
    Failed(Fault),
}

impl Worker {
    /// Queue a message's bytes for sending ([`mailcache::Cache::queue_outgoing`]).
    /// Returns its operation id.
    pub fn queue_message(
        &mut self,
        raw: &[u8],
        sender: &str,
        recipients: &[String],
        delay: std::time::Duration,
    ) -> Result<String, Failure> {
        let operation_id = self
            .cache
            .queue_outgoing(raw, sender, recipients, delay)
            .map_err(crate::worker::store)?;
        info!(
            op = %operation_id,
            bytes = raw.len(),
            recipients = recipients.len(),
            "message queued"
        );
        self.send_pending();
        Ok(operation_id)
    }

    /// Hand every queued message over for delivery, oldest first. A failure
    /// to retry stops the round; the message stays queued.
    pub async fn push_outgoing(&mut self) -> Result<(), Failure> {
        for message in self
            .cache
            .outgoing(OutgoingState::Queued)
            .map_err(crate::worker::store)?
        {
            let span = info_span!(
                "send",
                op = %message.operation_id,
                attempt = message.attempts + 1
            );
            if !self.push_message(&message).instrument(span).await? {
                break;
            }
        }
        Ok(())
    }

    /// Returns whether the round may go on.
    async fn push_message(&mut self, message: &OutgoingMessage) -> Result<bool, Failure> {
        let operation_id = message.operation_id.clone();
        self.cache
            .outgoing_attempt(&operation_id)
            .map_err(crate::worker::store)?;
        let event = match self.attempt(message).await? {
            Attempt::Unconfirmed => {
                warn!("the message is not confirmed yet; the round stops");
                return Ok(false);
            }
            Attempt::Submitted => {
                self.cache
                    .outgoing_submitted(&operation_id)
                    .map_err(crate::worker::store)?;
                info!("message submitted");
                Event::MessageSubmitted { operation_id }
            }
            Attempt::Failed(fault) => {
                self.cache
                    .outgoing_failed(&operation_id, &fault.message())
                    .map_err(crate::worker::store)?;
                self.emit_fault(&fault.for_op(&operation_id));
                Event::MessageFailed { operation_id }
            }
        };
        self.send_pending();
        let _ = self.events.send(event);
        Ok(true)
    }

    async fn attempt(&mut self, message: &OutgoingMessage) -> Result<Attempt, Failure> {
        self.sync_records().await?;
        let submission = comail::ids::submission_intent_rkey(&self.did, &message.operation_id);
        if self.has(collection::SUBMISSION_INTENT, &submission)? {
            return Ok(Attempt::Submitted);
        }

        if !self.has(collection::MESSAGE, &message.fingerprint)? {
            let raw = self
                .cache
                .read_body(&message.blob_cid)
                .map_err(crate::worker::store)?;
            let Some(raw) = raw else {
                return Ok(Attempt::Failed(Fault::new(
                    fault::kind::SEND_REFUSED,
                    "the message's bytes are missing",
                )));
            };
            let blob = BlobRef::for_message(&raw);
            let copy = comail::intent::store_sent_copy(
                &self.did,
                &raw,
                blob.clone(),
                &message.source_key(),
                &message.created_at,
            );
            let uploaded = self.upload(message, raw).await?;
            match uploaded {
                Ok(cid) if cid == blob.link.cid => debug!("message uploaded"),
                Ok(_) => {
                    return Ok(Attempt::Failed(Fault::new(
                        fault::kind::SEND_REFUSED,
                        "the PDS stored different bytes than were sent",
                    )));
                }
                Err(fault) => return Ok(Attempt::Failed(fault)),
            }
            if let Some(ended) = self.create(message, copy).await? {
                return Ok(ended);
            }
            if !self.has(collection::MESSAGE, &message.fingerprint)? {
                return Ok(Attempt::Unconfirmed);
            }
            info!("sent copy written");
            let _ = self.events.send(Event::Changed);
        }

        let submit = comail::intent::submission_intent(
            &self.did,
            &message.operation_id,
            &message.logical_id,
            &message.fingerprint,
            &message.sender,
            &message.recipients,
            &message.not_before,
        );
        if let Some(ended) = self.create(message, submit).await? {
            return Ok(ended);
        }
        Ok(if self.has(collection::SUBMISSION_INTENT, &submission)? {
            Attempt::Submitted
        } else {
            Attempt::Unconfirmed
        })
    }

    /// Write one batch and catch up. `Some` when that ends the attempt.
    async fn create(
        &mut self,
        message: &OutgoingMessage,
        batch: Result<comail::Batch, comail::Invalid>,
    ) -> Result<Option<Attempt>, Failure> {
        let batch = match batch {
            Ok(batch) => batch,
            Err(error) => {
                return Ok(Some(Attempt::Failed(Fault::new(
                    fault::kind::SEND_REFUSED,
                    format!("the message was refused: {error}"),
                ))));
            }
        };
        let answer = self.write(&batch).await?;
        match self.retry_or(message, answer)? {
            Ok(_) => {}
            Err(fault) => return Ok(Some(Attempt::Failed(fault))),
        }
        self.sync_records().await?;
        Ok(None)
    }

    /// Upload the message's bytes. Returns the CID the PDS gave them.
    async fn upload(
        &mut self,
        message: &OutgoingMessage,
        raw: Vec<u8>,
    ) -> Result<Result<String, Fault>, Failure> {
        let url = format!(
            "{}/xrpc/com.atproto.repo.uploadBlob",
            self.sign_in.pds().unwrap_or_default()
        );
        let response = self.sign_in.upload(&url, MESSAGE_MIME, raw).await;
        let answer = answer("the upload", response)?;
        Ok(self.retry_or(message, answer)?.map(|body| {
            body.as_ref()
                .and_then(|body| body["blob"]["ref"]["$link"].as_str())
                .unwrap_or_default()
                .to_owned()
        }))
    }

    /// An answer, with one to retry turned into the failure that stops the
    /// round.
    fn retry_or(
        &mut self,
        message: &OutgoingMessage,
        answer: Answer,
    ) -> Result<Result<Option<serde_json::Value>, Fault>, Failure> {
        match answer {
            Answer::Done(body) => Ok(Ok(body)),
            Answer::Refused { reason, .. } => {
                Ok(Err(Fault::new(fault::kind::SEND_REFUSED, reason)))
            }
            Answer::Retry { note, reason } => {
                let _ = self.cache.outgoing_error(&message.operation_id, &note);
                Err(Failure::Transport(reason))
            }
        }
    }

    fn has(&self, collection: &str, rkey: &str) -> Result<bool, Failure> {
        self.cache
            .has_record(collection, rkey)
            .map_err(crate::worker::store)
    }

    /// After a sync: whose fate has the relay recorded?
    pub(crate) fn settle_outgoing(&mut self) {
        match self.cache.settle_outgoing() {
            Ok(settled) => {
                for message in settled {
                    let operation_id = message.operation_id;
                    info!(op = %operation_id, delivered = message.delivered, "message settled");
                    let _ = self.events.send(if message.delivered {
                        Event::MessageDelivered { operation_id }
                    } else {
                        Event::MessageFailed { operation_id }
                    });
                }
            }
            // The records stay: the next sync settles it.
            Err(error) => warn!(error = %error, "the delivery results could not be read"),
        }
    }
}
