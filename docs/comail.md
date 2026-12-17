# comail's mailbox format

Status: learned 2026-12-08 from a test account, comail's published lexicons and its open-source
broker. Everything here is ALPHA on comail's side and versioned (`-v1`, validation `v10`); expect
changes.

Sources:

- Lexicons: `email.atmos.*`, published by `did:plc:yu6rmwoemqfnmsdkljyvmuhg` (comail.at) as
  `com.atproto.lexicon.schema` records (`_lexicon.atmos.email` TXT points there).
- Broker: [comail-atproto/space-host](https://github.com/comail-atproto/space-host) (Go, **AGPL-3.0**),
  especially `docs/architecture.md`, `docs/mailbox-operations.md`,
  `docs/authority-v3-request-digests.md`, `internal/mailbox/model.go`,
  `internal/mailboxstate/revision.go` and `folder_revision.go`. We implement from this description,
  not by copying its code.
- comail's webmail/JMAP side ("Inbox", Bulwark UI, optional Stalwart copy) is a private repo.

## Where the mail lives

One permissioned space per user, owned by the user: `at:space/<user DID>/email.atmos.mailbox/primary`
(policy `com.atproto.memberspace.policy`, nothing public). All records sit in **the user's own repo**
in that space. comail's broker writes them *as the user*, with an OAuth grant it holds; there is no
separate comail repo. The account also has `email.atmos.contacts/personal` and
`email.atmos.calendar/primary` spaces.

A password session (`createSession`) can read and write the space on today's PDS (legacy sessions are
still accepted while spaces are alpha). Fine for spikes; the app uses OAuth (`docs/signing-in.md`).

## Collections

| Collection | Key | What it is |
|---|---|---|
| `message` | `sha256-<delivery fingerprint>` | Immutable. Points at the RFC 5322 blob (`message/rfc822`, CRLF) with its SHA-256 and size. A draft save writes a new one. |
| `messageStateRevision` | `state-<hash>` | Immutable node in one message's state graph: `parents`, `revision` (height), and field assignments (`version`, `mailboxIds`, `keywords`, `deletePending`, `tombstone`). |
| `messageStateOperation` | `operation-<hash>` | Claim created in the same batch as each revision: `operationId` → `revisionRkey`, plus `requestDigest`. |
| `folderRevision` / `folderOperation` | `folder-state-<hash>` / `folder-operation-<hash>` | The same pattern for folders: `folderId`, `name`, `role`, `parents`, `tombstone`. |
| `submissionIntent` / `Attempt` / `Result` | `submission-…`, `decision-…` | Outgoing mail queued for comail's relay and its SMTP outcome. |
| `imapIdentity` | consecutive | IMAP UIDVALIDITY/UIDs (broker-owned; not seen yet on the test account). |

Keywords are JMAP's (`$seen`, `$flagged`, `$draft`, ...). Seven standard folders exist from the start
(Inbox, Archive, Drafts, Sent, Junk, Trash, Important); they can't be renamed or deleted.

## Keys and ids

All are SHA-256, lowercase hex, over a domain string ending in `\0`, then fields. Two encodings are
used, and which one matters:

- **`\0`-joined:** raw bytes separated by a `0` byte.
- **canonical:** text and byte strings as unsigned LEB128 length + bytes; arrays as LEB128 count +
  items; integers as LEB128; booleans as one byte.

| Id | Domain | Fields |
|---|---|---|
| delivery fingerprint (`message` key) | `comail-habitat-delivery-v2` | `\0`-joined: user DID, source key, raw bytes |
| logical message id | `comail-logical-message-v1` | `\0`-joined: user DID, source key. **Inbound mail has no source key: logical id = fingerprint.** Drafts/sent use a source key (`webmail-draft:<uuid>`), so every saved version shares one logical id. |
| standard folder id | `comail-standard-folder-v1` | canonical: user DID, role → `folder-<hex>` |
| state revision key | `comail-message-state-revision-rkey-v1` | `\0`-joined: user DID, then the revision's canonical bytes (below) |
| operation key | `comail-message-state-operation-v1` | `\0`-joined: user DID, logical id, operation id |
| folder revision / operation keys | `comail-folder-state-revision-rkey-v1` / `comail-folder-state-operation-v1` | as for messages; custom-folder first-create uses `comail-folder-initial-name-operation-v1/v2` |

Revision canonical bytes (`comail-message-state-revision-canonical-v1\0`): `$type`, logical id,
operation id, parents (array), revision (int), version (text, "" if absent), mailboxIds (byte `0` if
absent, else `1` + array), keywords (count, then name + boolean each), deletePending (byte `0` absent,
`1` false, `2` true), tombstone (bool), merge (bool), createdAt (text, exactly as stored).

`requestDigest` (spec: `docs/authority-v3-request-digests.md`): comail recomputes it only on its
own retries; validation checks just its format. For inbound mail it is
`comail-authority-v3-store-request-v1\0` + canonical: user DID, source key `""`, one folder
(`"role:inbox"`, `"Inbox"`, `"inbox"`), keywords `[]`, raw bytes.

`testdata/comail/verify_keys.py` (gitignored) recomputes all of the above against a dump; 56 of 56
matched.

## Rebuilding state

Per logical message, take all its revisions (`Reduce` in `revision.go`):

- Exactly one root: `parents: []`, `revision: 1`, with `version` and `mailboxIds`.
- Every other revision: parents sorted and unique, each with a lower revision, and
  `revision = max(parent) + 1`.
- Each revision has a matching operation claim; no operation id twice.
- Apply revisions in order of (revision, operation id by UTF-8 bytes). A field present in a revision
  overwrites it (`version`, `mailboxIds`); each keyword assignment sets that keyword; `tombstone` is
  sticky and nothing may follow it causally.
- Current heads = revisions nobody names as a parent.

The selected `version` names the `message` record whose blob is the current body. Superseded draft
versions and tombstoned messages are not shown. Folders reduce the same way.

## Writing

Tested 2026-12-08: one inbound message written directly to the PDS (blob upload, then one
`com.atproto.space.applyWrites` with `validate: false` creating `message`, its root revision in Inbox
and the claim) **appeared in comail's webmail**. comail's UI follows writes made by others.

A state change (move, flag, delete) is one batch of a new revision plus its claim:

- `parents` = all current heads (sorted), `revision` = max parent revision + 1;
- a fresh operation id (comail uses UUIDs);
- only the fields being changed: a move sets `mailboxIds`, a flag sets that one keyword. Concurrent
  revisions on the same message tie at the same height and are ordered by operation id (random
  UUIDs), each overwriting the fields it carries. comail's webmail writes the full state (`version`,
  `mailboxIds`, `keywords`, `deletePending`), so its concurrent "mark read" can undo our move
  (silently, about half the time); a minimal assignment from us never undoes its changes;
- `merge: true` with no fields only to join several heads without changing anything.

`comail::intent::change` builds and validates this batch; its JSON body is what
`com.atproto.space.applyWrites` takes. The app does not call the PDS itself: `crates/server` proxies
`applyWrites` for the signed-in account's mailbox space with its OAuth session
(`docs/signing-in.md`, "Writing").

Rules that would break comail's reads if we got them wrong (its validator rejects the whole
mailbox, "SnapshotFailed"): no unknown or null fields, exact record keys, sorted unique arrays,
RFC 3339 `createdAt`, folders that exist, no live fields after a tombstone, revision heights exact.
Our writer must check every batch against a reimplementation of these rules before sending it, and
tests must cover it with recorded fixtures.

## Sending

Observed 2026-12-08. comail's webmail sends with `POST https://inbox.comail.at/api/mail/submissions`,
a cookie-authenticated REST route of comail's private Inbox server (not JMAP, no public API). On the
PDS that produces:

1. **Sent copy** (Inbox server): `message` with `sourceKey: "webmail-send:<operation id>"`,
   `initialMailbox: "Sent"`, logical id from that source key; root revision in Sent with `$seen`.
   Its `requestDigest` is the native-create form: `comail-authority-v3-create-request-v1\0` +
   canonical: user DID, source key, mailbox ids `[sent folder id]`, keywords `["$seen"]`, raw bytes.
2. **`submissionIntent`** (Inbox server), a few seconds later: `sender`, `recipients`, `fingerprint`
   (the Sent copy's delivery fingerprint), `logicalMessageId`, `operationId` (same id as the source
   key), `notBefore` (about 3 s ahead; probably the undo-send window), optional `dsnNotify`.
3. **`submissionAttempt`** (relay): `decision: "send"`, claim token, recipients.
4. **`submissionResult`** (relay): per-recipient status and SMTP code.

These records use a third encoding: fields as 4-byte big-endian length + bytes, lists as 4-byte
count + fields.

- intent key: `submission-` + SHA-256(`comail-pds-submission-intent-v1\0`, user DID, operation id)
- attempt/result key: `decision-` + SHA-256(`comail-pds-submission-decision-v1\0`, user DID,
  operation id, attempt as 4-byte big-endian)
- intent `requestDigest`: SHA-256(`comail-pds-submission-request-v1\0`, user DID, operation id,
  logical id, fingerprint, sender, recipients (list), notBefore, dsnNotify (list))

All verified against two real sends.

**A client can send by writing the records.** Tested 2026-12-08: a Sent copy and intent written
directly were delivered, DKIM-signed by comail (four signatures, RSA and Ed25519, `d=comail.at`),
DMARC aligned, with our headers and body unchanged. But the relay doesn't watch the PDS: comail's
Inbox server hands it each webmail send through the broker's token-protected `/v3/submissions/*`
routes (claimed ~4 s after `notBefore`), and anything else waits until something makes comail look.
Ours was claimed 18 minutes after `notBefore`, which we took for a periodic sweep; delivery after the
claim took 3 s.

Don't count on a sweep. On 2026-12-17 three of Narwhal's sends sat unclaimed for 45 to 57 minutes,
until the user sent a message from comail's webmail: all three were claimed within 8 s around it (the
first 2 s *before* that message's own `notBefore`) and accepted 1 to 3 s later. So the records were
good, and webmail activity is what made comail look. Whether it would ever have looked by itself is
not known; the code that decides is in comail's private server.

Reading webmail is not that activity. The same day the user signed in to webmail and opened a thread
there while four of Narwhal's sends were waiting (the oldest since 07:33:44Z): at 08:10Z, minutes
later, none had been claimed. A send from webmail (`notBefore` 08:16:30Z) then got all four claimed
between 08:16:28Z and 08:16:38Z, before its own claim at 08:16:40Z, and all were accepted. The oldest
had waited 43 minutes. So far only a send from webmail has been seen to wake the relay.

Outgoing mail carries `X-Atmos-Member-Did` and a `Feedback-ID` containing the sender's DID, so
recipients can link the address to the atproto identity.

Narwhal sends this way (`docs/local-store.md`, "Sending"): the bytes go to the PDS with
`com.atproto.repo.uploadBlob` as `message/rfc822`, then one `applyWrites` creates the Sent copy and a
second one the `submissionIntent`. The bytes are delivered unchanged, so a Bcc header must never be
in them.

comail publishes no SMTP submission, IMAP or JMAP endpoint (no SRV records, no `/.well-known/jmap`).

## Writing safely

The pattern is a sync engine's (Replicache-style): the client keeps local intents, pushes them, syncs,
and rebases what's still pending on top of the confirmed state. `docs/local-store.md` "Writing" is
how the device does it.

1. **Queue intents, not revisions.** "Move X to Archive", "set `$seen` on Y". Apply them to the local
   view immediately (optimistic), and keep them until confirmed. Each intent carries its operation
   id; the claim written with the revision is its receipt.
2. **Catch up before writing.** `getLatestCommit` gives the repo's `rev` and `data` (SHA-256 of its
   LtHash state). If they match ours, we're current. Otherwise `listRepoOps` since our `rev`, apply the
   ops, and check our LtHash equals `data`: proof the view is complete.
3. **Build on current heads.** Re-reduce the message; the revision lists every head as a parent,
   `revision` = max + 1, and carries only the fields the intent changes.
4. **Check after writing.** `com.atproto.space.applyWrites` has no `swapCommit` (unlike
   `com.atproto.repo.applyWrites`) and returns no commit `rev`, so a write can't be made conditional.
   Afterwards, `listRepoOps` from the `rev` we built on: the claim arriving means confirmed; if ops
   other than ours are in between, re-reduce, and if the intent no longer holds, write one corrective
   revision. Retry once, not in a loop: a correction is never corrected.

The only race left is two writers acting within the same round trip, which converges. A push always
starts by catching up, so a write whose response was lost is found by its claim and never written a
second time.

## Nothing is ever deleted

comail's grant is `read` + `create` only (`docs/architecture.md`: "no wildcard, update, delete, or
space management permission"). A deleted message is a tombstone revision: its `message` records,
revisions, claims and blob stay in the PDS, readable by anyone who can read the space. comail holds
back compaction on purpose (`docs/personal-contacts-spaces.md`, "Erasure and compaction"): without a
compare-and-swap on the space `applyWrites`, deleting superseded revisions can race a writer that
still names them as parents, and a missing parent makes comail's reader reject the mailbox. Full
erasure is comail's account-level GDPR process. Limits fail closed instead: 4,096 revisions per
message, 100,000 records for the IMAP allocator.

So: our UI must not promise that "Delete forever" or "Empty Trash" erases content, and we must not
purge records ourselves (a concurrent writer or comail's IMAP identity records could still reference
them). Every change is two permanent records, so bulk actions cost write budget for good.

## Local storage and sync

How the app stores and syncs a mailbox is `docs/local-store.md`; this section is what the format
allows.

Verification and reduction both work without keeping history locally.

**Commit hash (LtHash, proposal 0016 "Commit digest").** The state is a 2,048-byte buffer of 1,024
little-endian `u16` lanes (wrapping). Each record is one element: the bytes of
`{collection}/{rkey}/{record_cid}`, expanded to 2,048 bytes with BLAKE3 in XOF mode, added on create
and subtracted on delete. The commit's `data` is `sha256(state)`; the empty state is all zeroes.
`listRepoOps` entries carry `cid` (after) and `prev` (before), so applying an op is "subtract
`path/prev` if set, add `path/cid` if set". Keep only the 2 KB state and the cursor; no record bodies,
no key-to-CID map.

**Reduction.** Per message, keep:

- **tombstoned:** a marker for its logical id, so late revisions for it are ignored (a tombstone can't
  be undone). Drop its versions, revisions and claims.
- **live:** the reduced state, and per field (`version`, `mailboxIds`, `deletePending`, each keyword)
  the (revision, operation id) that last set it. A new revision overwrites a field when its
  (revision, operation id) is higher: a last-writer-wins register per field, identical to replaying
  the graph in order. Plus the heads, and each revision's height (to check a late revision whose
  parents are older), about 40 bytes per revision.
- superseded draft versions: drop.

Local storage then grows with live mail, not history.

**Bootstrap cost.** A fresh device downloads the whole repo as STAR (`getRepo`; records, no blobs):
every record ever written, deleted spam included. A spam message delivered, filed to Junk and deleted
leaves about 7 records of a few hundred bytes, so 10,000 of them is ~25-30 MB to download, verify and
fold away. The same happens when our cursor falls behind a truncated op log. The proposal's healing
path (`listRecords` with `excludeValues`, then fetch what differs) only helps a mostly-current device.
Cheaper long-term needs comail: purging tombstoned messages, and rejecting spam at SMTP so it never
becomes records.

## Open

- **Concurrent writers.** Each message and folder has its own graph and every write is a create, so
  writes to different messages never conflict (no repo-level compare-and-swap either). Same-message
  races resolve deterministically, with the field-level last-writer effect above. What can break:
  tombstoning a folder while another writer moves a message into it leaves a live message in a deleted
  folder, which comail's reducer rejects (`live folder`). Never delete folders from our client. IMAP UID
  allocation is comail's; don't write `imapIdentity`.
- **Sending latency.** Intents from other clients wait until comail looks (18 minutes once; nearly an
  hour, ended only by a webmail send, another time). Blocks relying on Narwhal to send. See
  "Asks for comail" below.
- **Stability.** All of this is alpha. Pin to the record versions seen, refuse unknown ones, and keep
  in touch with comail's developer.

## Asks for comail

What would make a third-party client simpler or safer, collected from the integration so far (issue
34c6079). Not sent yet; written so it can go to comail's developer as it stands.

1. **The account's email address in a record.** Nothing in the mailbox space maps it to the address,
   and the handle doesn't give it. Today a client takes the latest `submissionIntent.sender` (only once
   the user has sent through comail) or guesses from the To/Cc of received mail. A small profile
   record in the mailbox space (address, and aliases if there are any) would settle it.
2. **A "poke" for outgoing mail.** A client that writes a Sent copy and a `submissionIntent` to the
   user's PDS has no way to tell the relay; the intent waits until comail happens to look: 18 minutes in
   our first test, and on 2026-12-17 45 to 57 minutes for three messages, which all went out within
   seconds of a send from webmail (~4 s is normal there). An authenticated XRPC call, "check this PDS for outgoing
   mail now" (DID plus operation id, the caller proving it acts for the DID), would make sending from
   any client as quick as webmail.
3. **Spam and not-spam reports.** Moving a message to Spam is only a folder change; nothing tells
   comail's classifier. A way to report spam / not spam (a record type the classifier reads, or an
   endpoint) is needed before a client offers a Report spam button that does more than move.
4. **Typed errors and a changelog for record shapes.** The reducer's rules were worked out from the
   open-source broker. A list of the validation errors a write can hit (as stable codes), and notice
   when a record version or shape changes, would let a client tell its own bug from a format change.
