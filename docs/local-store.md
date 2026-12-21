# Mail on the device

Status: built, 2026-12-13: `crates/mailcache` (the store, pending writes), `crates/mailsync` (the
sync worker, pushing writes, and the error bins), and the app's projection of the store
(`crates/narwhal/src/projection.rs`, `account.rs`). The app shows comail mail when it has an
install service to sign in through (`docs/signing-in.md`): `NARWHAL_INSTALLS`, else `narwhal.at` in a
release build (`crates/narwhal/src/build_info.rs`). Set `NARWHAL_INSTALLS` empty for synthetic
mail in a release build; a debug build runs on synthetic mail unless it is set. "Sign in…" and
"Sign out" are palette commands, and signing out deletes the account's directory. A bug that will not fix itself asks the user to send a report
(`docs/reports.md`).

The goal: the app opens instantly with the mail it had, catches up in the background, and a fresh
device shows its Inbox before it has downloaded everything else. Mail lives only on the device
(`docs/signing-in.md`, "Mail stays on the device"); this doc is how.

Background: comail's records and how they reduce to a mailbox are in `docs/comail.md`; how the app
gets a credential to read the space is in `docs/signing-in.md`, "Reading a space".

## The shape

```
 space host ──getRepo (STAR)──────────────▶ records ──reduce──▶ folders, messages ──▶ UI
            ──listRepoOps (values inline)──▶   │                       ▲
            ──getBlob──▶ blob queue ──▶ blobs ──── headers ────────────┘
```

Per account, two SQLite files:

| File | Holds | Size |
|---|---|---|
| `state.sqlite` | every record of the mailbox repo, the sync cursor, and what the records reduce to (folders, messages, header summaries) | ~25-30 MB per 10,000 messages (history included, see below) |
| `blobs.sqlite` | message bodies (RFC 5322 bytes) by CID, and the download queue | the mail itself |

Both live in `<data dir>/accounts/<did>/` (`places::home()`, see [Development builds](#development-builds):
`~/.local/share/narwhal` on Linux, `~/Library/Application Support/narwhal` on macOS), created `0700`. Signing out deletes the account's
directory. Signing in as another account while one is signed in only switches which directory the
app reads and writes: both stay on the device (say, a personal and a work account) until one is
signed out. One account at a time for now; several signed in at once comes later.

Beside them, `identity.json` and `avatar` keep the account's Atmosphere handle, display name and
profile picture (from the DID document and the `app.bsky.actor.profile/self` record on the PDS),
so the status bar shows them at launch; the worker fetches them again at each start, and the
picture only when its blob CID changed (`crates/narwhal/src/identity.rs`).

Why two files: bodies are most of the bytes and never change once written. Kept apart, the state
file stays small and quick to back up, vacuum or rebuild, and a 15 MB newsletter doesn't go through
the state file's WAL.

## The account's address

comail has no record that maps the mailbox space to the user's email address, and the handle is not
the address. The app resolves the owner's address in this order, from `Cache::owner_address`:

1. **`address` in the user's `config.toml`** (`crates/narwhal/config.toml` documents the key). The
   user's value always wins, including aliases.
2. **The latest `submissionIntent.sender`** in the mailbox's records, newest by its timestamp
   (`notBefore`) or by rkey when it has none.
3. **A heuristic:** the most common To/Cc address on the account's domain across the newest 500
   received messages whose bodies are already stored (by received date), reading only their header
   blocks. The domain comes from the From addresses of sent mail (or submission intents) when there
   is one, otherwise `comail.at`. It is a guess: Bcc, mailing lists and aliases mislead it. Ties pick
   the lexicographically smallest address.
4. **Nothing:** no placeholder address. The UI shows "address unknown" where it would show the
   address.

The app sets the store's owner contact from this after opening the account and after each sync
(sources 2 and 3 can change), and marks a heuristic result as guessed. Resolution is skipped while
its cheap inputs (the configured value, the submission intents' count and highest rkey, and the
number of stored bodies) are unchanged, so reprojection does not run the heuristic every sync.
Stored submission intents that fail to decode are skipped and counted, never printed; a resolution
failure logs a warning and keeps the previous result rather than hiding the mailbox. Logs carry the
source (`config`, `sender`, `heuristic`, `unknown`) when it changes, but never the address itself:
it is personal data. There is one address for the signed-in account for now; per-account addresses
come with multi-account. Synthetic mail (no install service) is unchanged.

## Keep the records, derive the rest

`state.sqlite` keeps **every record**, not only the reduced state, and the folder and message tables
are derived from them. Records are the truth; the derived tables can be dropped and rebuilt at any
time without the network.

This costs history: comail never deletes records (`docs/comail.md`, "Nothing is ever deleted"), so a
deleted spam message still holds its ~7 records. In return:

- a fix to our reducer, or a change in comail's format (it is alpha and versioned), is a local
  rebuild, not a new download of the whole repo;
- the same records the host committed are on disk, so the LtHash can be recomputed and checked
  against the cursor at any time;
- writes (Server 9) need the current heads of a message's state graph, which come from its records.

The compact state sketched in `docs/comail.md` ("Local storage and sync": tombstone markers, per-field
stamps, no history) is the later optimisation if size starts to matter. It isn't needed to start.

## Schema

`state.sqlite` (`PRAGMA journal_mode = WAL`, `user_version` = schema version):

```sql
-- One row: which repo this is and where sync stands.
CREATE TABLE repo (
  did        TEXT NOT NULL,
  space      TEXT NOT NULL,     -- at:space/<did>/email.atmos.mailbox/primary
  rev        TEXT NOT NULL,     -- everything up to and including this rev is in `records`
  set_hash   BLOB NOT NULL,     -- the 2,048-byte LtHash state of `records` (with `rev`, the sync cursor)
  synced_at  TEXT NOT NULL
);

-- Every record of the repo, as the host committed it.
CREATE TABLE records (
  collection TEXT NOT NULL,
  rkey       TEXT NOT NULL,
  cid        TEXT NOT NULL,
  subject    TEXT,              -- logical message id or folder id the record belongs to; NULL for others
  value      TEXT NOT NULL,     -- the record as JSON (decoded from DRISL)
  PRIMARY KEY (collection, rkey)
) WITHOUT ROWID;
CREATE INDEX records_subject ON records (subject);

-- Derived: rebuilt from `records` by comail::Mailbox::reduce.
CREATE TABLE folders (
  folder_id  TEXT PRIMARY KEY,
  name       TEXT NOT NULL,
  role       TEXT,              -- inbox, archive, ... for the standard folders
  live       INTEGER NOT NULL
);
CREATE TABLE messages (
  logical_id   TEXT PRIMARY KEY,
  version_rkey TEXT NOT NULL,   -- the `message` record the current version names
  blob_cid     TEXT NOT NULL,
  size         INTEGER NOT NULL,
  delivered_at TEXT,
  keywords     TEXT NOT NULL,   -- JSON array: $seen, $flagged, ...
  live         INTEGER NOT NULL,
  heads        TEXT NOT NULL,   -- JSON: current heads, for writes
  -- Filled from the body once it is downloaded (NULL until then).
  from_name TEXT, from_addr TEXT, subject_line TEXT, snippet TEXT, sent_at TEXT,
  has_attachments INTEGER,
  body_indexed INTEGER NOT NULL DEFAULT 0  -- 1 once the body text is in the search index
);
CREATE TABLE message_folders (
  logical_id TEXT NOT NULL,
  folder_id  TEXT NOT NULL,
  PRIMARY KEY (folder_id, logical_id)
) WITHOUT ROWID;
-- Search (schema 3): the searchable text per live message, an external-content
-- FTS5 index over it (kept in sync by triggers), and the addresses seen for
-- from:/to: suggestions.
CREATE TABLE message_text (
  id         INTEGER PRIMARY KEY,
  logical_id TEXT NOT NULL UNIQUE,
  sender     TEXT NOT NULL DEFAULT '',
  recipients TEXT NOT NULL DEFAULT '',
  subject    TEXT NOT NULL DEFAULT '',
  body       TEXT NOT NULL DEFAULT ''
);
CREATE VIRTUAL TABLE message_fts USING fts5(
  sender, recipients, subject, body,
  content = 'message_text', content_rowid = 'id',
  tokenize = 'unicode61 remove_diacritics 2',
  prefix = '2 3'
);
CREATE TABLE message_addresses (
  logical_id TEXT NOT NULL,
  address    TEXT NOT NULL,
  name       TEXT,
  PRIMARY KEY (logical_id, address)
) WITHOUT ROWID;
CREATE TABLE pending (             -- changes made locally, not confirmed yet
  id           INTEGER PRIMARY KEY AUTOINCREMENT, -- insertion order
  operation_id TEXT NOT NULL UNIQUE,              -- a UUID; the claim's rkey derives from it
  logical_id   TEXT NOT NULL,
  change       TEXT NOT NULL,                     -- comail::intent::Change as JSON
  created_at   TEXT NOT NULL,
  state        TEXT NOT NULL,                     -- queued | sent
  attempts     INTEGER NOT NULL DEFAULT 0,
  last_error   TEXT,
  corrects     TEXT                               -- the operation this one repairs
);
-- Messages on their way out (schema 4); see "Sending".
CREATE TABLE outbox (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  operation_id TEXT NOT NULL UNIQUE,
  state        TEXT NOT NULL,   -- queued | submitted | failed
  sender       TEXT NOT NULL,
  recipients   TEXT NOT NULL,   -- JSON array, Bcc included
  blob_cid     TEXT NOT NULL,   -- the message's bytes, in blobs.sqlite
  fingerprint  TEXT NOT NULL,   -- the `message` record's key
  logical_id   TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  not_before   TEXT NOT NULL,
  attempts     INTEGER NOT NULL DEFAULT 0,
  last_error   TEXT,
  undelivered  TEXT NOT NULL    -- JSON: [recipient, reason] pairs
);
CREATE TABLE meta (               -- schema 5; see "Updating the store"
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE problems (           -- records the reducer refused, for diagnostics
  subject TEXT NOT NULL,
  error   TEXT NOT NULL
);
```

`blobs.sqlite`:

```sql
CREATE TABLE blobs (
  cid        TEXT PRIMARY KEY,
  size       INTEGER NOT NULL,
  bytes      BLOB NOT NULL,
  fetched_at TEXT NOT NULL
);                              -- a rowid table: incremental blob I/O addresses rows by rowid
CREATE TABLE queue (
  cid        TEXT PRIMARY KEY,
  priority   INTEGER NOT NULL,     -- lower first; see "Downloading bodies"
  attempts   INTEGER NOT NULL DEFAULT 0,
  next_try   TEXT,
  last_error TEXT                  -- the HTTP status or reason, never content
);
CREATE INDEX queue_order ON queue (priority, next_try);
```

Bodies are read and written with SQLite's incremental blob I/O, so a large message is streamed, not
held whole in memory.

## Updating the store

`user_version` in each file is its schema number, the one place it is kept. `Cache::open` compares
it with the build's `SCHEMA_VERSION`:

- **Newer than the build knows:** refused (`Error::Newer`) before either file is changed. The app
  shows a dialog that offers the newest version (`docs/deploying.md`, "Updates"), not an empty
  mailbox.
- **Older:** `state.sqlite` is copied to `state.sqlite.backup` (`VACUUM INTO`, so what is still in
  the WAL is included), then every missing step runs in one transaction per file, version number
  included. A crash or a failed step leaves the file as it was. If the copy can't be made, nothing
  is migrated. The copy is deleted at the first open more than 7 days after the migration, and with
  the rest of the store at sign-out. Restoring it is manual.

Only `state.sqlite` is copied: unsent messages and unconfirmed changes exist nowhere else. The bytes
of unsent messages are in `blobs.sqlite`, which no migration so far has changed; one that does has
to copy them first.

`meta` (schema 5) in `state.sqlite` holds what the schema number doesn't say:

| Key | Value |
|---|---|
| `derived_version` | which logic built the derived tables (`derive::DERIVED_VERSION`) |
| `app_version` | the last app build that opened the store |
| `migrated_from`, `migrated_at` | the schema the last migration started from, and when |

**Raise `DERIVED_VERSION` when a reducer or header-parsing change makes existing rows wrong.** The
next open then rebuilds them from the records, offline. A rebuild that fails is logged and tried
again at the next open; the old rows stay.

### Development builds

A dev build migrates the store as soon as it opens it, so it must never open the installed app's.
Every path the app and `mailsync` write to comes from one function, `places::home()`
(`crates/places`):

| Run | Config | Data (accounts, logs, reports, updates) | Secrets |
|---|---|---|---|
| `NARWHAL_HOME=DIR`, any build | `DIR/config` | `DIR/data` | files under `DIR/data/accounts` |
| debug build (`just dev`, `cargo run`) | `.dev-home/config` in its checkout | `.dev-home/data` | files, likewise |
| release build | `~/.config/narwhal` (platform) | `~/.local/share/narwhal` (platform) | the OS keyring |

Each jj workspace has its own `.dev-home`; `just dev-reset` wipes it. `just release` runs an
optimised build with the checkout's `.dev-home` too. `mailsync --home DIR` is `NARWHAL_HOME`.

Someone whose installed app already met a store a dev build migrated gets the "newer" dialog above;
moving `~/.local/share/narwhal/accounts/<did>` aside (or signing out) lets it start fresh.

## Reducing incrementally

Every comail record belongs to one **subject**: a message's records (`message`,
`messageStateRevision`, `messageStateOperation`) to its logical message id, a folder's to its folder
id. That is the `records.subject` column, set when a record is stored.

- **Full rebuild:** `Mailbox::reduce` over all records; replace the derived tables in one transaction.
  Used after a snapshot, after a schema or reducer change, and as a self-check.
- **After a sync:** collect the subjects the new ops touched, reduce those subjects' records plus all
  folder records (folders are few, and a message's folders must be live), and the messages currently
  in any folder that changed; replace only their derived rows. A message that named a folder before
  the folder existed is only picked up by a full rebuild (comail creates folders before moving mail
  into them, so this takes an unusual history).
- **Header columns** are filled from the body when it is stored, and a rebuild refills them from the
  bodies already in `blobs.sqlite`, so neither path blanks them.

Both give the same result because each message's state graph is reduced on its own; only the folder
check spans messages.

## Syncing

One sync worker per account owns the write connections; the UI reads through its own read-only
connections (WAL lets them run during writes), so gpui never waits on the network or a write.

**Launch.** Open `state.sqlite` and show folders and messages straight away: no network. Then sync.

Sync follows the spaces proposal's syncer (0016, "Incremental sync" and "Full-state recovery"): a
local copy of the repo plus a running set hash over it, advanced incrementally and checked against
the host's commit, with full-state recovery whenever that can't be done. Correctness rests on the
set hash comparison, not on receiving every op: a missed or corrupted op shows up as a mismatch and
heals by recovery.

**Full-state recovery** (a newly added account, and whenever incremental sync can't proceed):

1. Get a space credential (`docs/signing-in.md`).
2. `getRepo`, asking for a commit MAC. Verify the archive: the MAC, the commit names this repo and
   space, and every record folds to the commit's `data` (`atproto_space::sync::verify_repo_star`,
   then `comail::snapshot`).
3. In one transaction: replace `records` with the archive's, removing every record it doesn't hold;
   set `repo` (rev, set hash); rebuild the derived tables.
4. Queue the bodies.

A device that already had a state keeps showing it until the new snapshot's transaction commits.

**Incremental sync** (at launch, on a notice from the relay, after the relay connects, every minute
while the live-update webhook isn't registered, every 10 minutes while it is, and after our own
writes):

1. `listRepoOps` since our `rev`, asking for a commit MAC, following `cursor` to the last page (the
   one without a cursor). Every page carries the host's current commit; an empty listing is how
   "already up to date" looks, so there is no separate `getLatestCommit` call.
2. Each op is `{rev, collection, rkey, cid, prev}`: `cid` null for a delete, `prev` null for a
   create; ops sharing a `rev` were one atomic batch. Apply each to the local copy (in a transaction
   not yet committed) and to the running set hash (`comail::sync::Cursor::apply_page`). Its `prev`
   must be the CID our copy holds for that path (none for a create): anything else means our copy
   has diverged.
3. Values: by default each create or update op carries the record's value inline, so one listing is
   the whole catch-up. Only a path's current value is inlined; an op whose record a later op updates
   or deletes comes without one. A value is checked against its op (encode to DRISL, compare the CID)
   before it's stored, since the set hash covers CIDs, not values.
4. After the last page: verify the response's commit MAC, then compare the commit's `data` with our
   running set hash and its `rev` with ours (`Cursor::verify`). Match: commit the transaction (records,
   `repo`, re-reduced subjects). We are exactly up to date.

**Falling back.** Any failure of the protocol or of the data abandons the incremental transaction
and runs full-state recovery: the host's log doesn't cover `since` (it keeps only a backfill window, may
compact or drop its log, and a new host after an account migration starts its log afresh); an op
that can't be applied or whose `prev` doesn't match our copy; a value that is missing at the end or
whose CID doesn't match; a page without a commit; a MAC that doesn't verify; a digest or rev that
doesn't match. Only transport failures (no connection, a timeout, a 5xx, an expired credential,
which is renewed) retry incremental sync at the next trigger, since recovery would fail the same
way. A failed sync of either kind leaves the database as it was.

Later, maybe: the proposal's lighter healing for a copy that has only slightly diverged
(`getLatestCommit`, `listRecords` with `excludeValues` to diff paths and CIDs, then `getRecord` for
just what differs). Not needed until full recovery is too slow for real mailboxes.

### Status events and the status bar widget

The worker reports the connection and sync state on the same event channel as the view events:

- `Connected` / `Disconnected`: the live-update websocket (re)opened or closed. `signin`'s
  `Notices` yields `Notice::Connected` after every (re)connect and `Notice::Disconnected` when the
  socket closes; the worker turns them into these events. While the websocket is down the worker
  keeps its safety-net poll and reconnect running.
- `SyncStarted`: a sync (records, and then bodies/push) began.
- `Synced`: the existing event; a sync committed at `rev` with `counts` (including `pending`).
- `TransportFailed { reason, retry_in }`: a scheduled sync hit a transport failure; the worker will
  retry after `retry_in` (its backoff: 5 s doubling to 5 min; a bug retries at the maximum). `reason`
  is a short, safe status or message.
- `PendingChanged { pending }`: the number of pending local writes changed (submit, confirm, reject,
  drop, correction). A sync's `Synced` also carries the current count.
- `WriteRejected { operation_id, reason }` and `Fault`: as before; a refused write or a bug is a
  warning in the widget.
- `SignInNeeded`: the session lapsed and the user has to sign in again.

Events stay small and safe: no token, record value, message content or body (`AGENTS.md`, "Secrets
and logs").

The app's status bar widget (gpui-free state machine in
`crates/narwhal/src/connection_status.rs`, rendered in `shell.rs` / `connection_details.rs`) shows
at a glance:

| Aspect | States |
|---|---|
| Account | signed in / not signed in / signing in / sign in needed |
| Connection | live (the relay is connected and the space host took the webhook) / polling (no live updates: a poll every minute, and the relay reconnecting) / offline (transport failing, "retry in N s" counting down) |
| Sync | syncing now / last synced N ago (relative, refreshed every 30 s; the retry countdown every 1 s while offline, never per frame) |
| Writes | N pending / warning on a refused write or a fault |

The compact label is one short phrase with a coloured dot (`Live`, `Polling · 2 min ago`, `Syncing…`, `Offline · retry in
12 s`, `3 pending`, `Sign in needed`, `Write refused`, `Sync problem`), coloured from the theme's
`statusBar` `ok` / `busy` / `warning` / `error` tokens. Clicking the widget, or the palette command
"Connection details…", opens a small popover anchored to the status bar showing the state, this
computer's install hostname, last sync time and rev, pending count, last error (short, safe reason)
and next retry. With no install service (synthetic mail) there is no account connection to show: the bar says "Offline
demo" instead.

## Downloading bodies

The list needs From, Subject, a snippet and Date, and comail's records don't carry any of them: they
are only in the body. So bodies are downloaded in the background after every sync, not only when a
message is opened:

- **Order:** Inbox first, then the other standard folders, then custom folders, Junk and Trash last;
  within a folder, newest `delivered_at` first. Opening a message moves its body to the front.
- **Six at a time**, retrying with backoff (`attempts`, `next_try`). The queue survives restarts.
- **Checked before storing:** size and SHA-256 against the `message` record
  (`comail::validate::message_bytes`). A mismatch is an error in the queue, never stored.
- **Headers once:** when a body is stored, parse its headers (`mailbody`) and fill the message's
  summary columns, so drawing the list never parses a body. Rows whose body hasn't arrived show a
  placeholder.

A body is immutable (named by its CID), so it is never re-downloaded once stored. A size cap that
evicts old bodies from large folders is possible later; an evicted body can always be fetched again.

## Writing

Moves, flags and deletes are optimistic. The user's change is applied to the view at once, pushed in
the background, and confirmed by what the PDS's op log reports back. That is a sync engine's pattern
(Replicache-style); comail's side of it is `docs/comail.md` "Writing safely".

**Pending intents.** `state.sqlite` has the `pending` table above: one row per change made locally
that the PDS hasn't confirmed. `change` is `comail::intent::Change` as JSON, `operation_id` a UUID
(the JSON body written for it names the same id), `id` the insertion order (operation ids are
random). `corrects` names the operation a corrective intent repairs.

`Cache::submit(logical_id, change)` inserts an intent and re-derives that message in one short
`IMMEDIATE` transaction, so the derived tables show it immediately. The app can write through its own
`Cache` while the worker syncs on another: the state file is WAL with a `busy_timeout`, and the
transaction is short. `Cache::drop_pending` removes one; `Cache::pending` lists them oldest first;
`Counts::pending` counts them. `Cache::confirmed_state(logical_id)` gives the reduced state with no
pending intent applied: that is what a write is built on.

**The view is confirmed + pending.** Whenever a message is re-derived (a sync, a submit, a
confirmation, a drop) its confirmed records are reduced as before and then its pending intents are
applied to the resulting `MessageState`, in order. That single rule is the rebase: new confirmed
state from any writer arrives, and what is still pending is re-applied on top. A pending intent on a
message that is tombstoned in confirmed state applies as nothing (a tombstone can't be undone).

**Confirmation.** A pending intent's claim (`messageStateOperation`) is its receipt: the operation
id is fixed and the claim's rkey derives from it, so a retried batch can't create a second. When a
sync page brings a claim whose operation id is pending, `Sync::finish` deletes the intent in the same
transaction, before the message is re-derived: the view never shows a confirmed change twice, nor
drops back to the old state in between. Full recovery (`replace_all`) keeps the pending table, drops
any intent whose claim the snapshot holds, and re-applies the rest.

**Push.** `mailsync::Worker` pushes queued intents one at a time, oldest first, after each sync and
when poked through its `Changes` handle (the app calls `poke` after `submit`). For one intent:

1. catch up with an incremental sync; a push never builds on an unverified view;
2. if the claim is already in `records`, the write is confirmed: drop the intent (this is what makes
   a retry after a lost response safe);
3. take `confirmed_state`; if the message is tombstoned the intent is moot and dropped; if the state
   already has what it asks for, drop it without writing (every write is two permanent records);
4. build the batch with `comail::intent::change` (the intent's operation id, the rev just caught up
   to, now), mark the intent `sent`, and POST it through our server's `applyWrites` proxy;
5. sync from the rev the batch was built on; the claim confirms it. Then check the intent still holds
   in confirmed state: a concurrent revision at the same height with a higher operation id may have
   overwritten its field. If it does not hold, exactly one corrective intent is queued (`corrects` =
   the original, same change); a correction is never itself corrected.

A transport failure, a 5xx, a 408 or a 429 keeps the intent (its `last_error` says why) and the next
attempt starts again at step 1, so a write whose response was lost is found by its claim and not
written twice, for as long as it takes (backoff 5 s doubling to 5 min). A 4xx without an XRPC error
body is treated the same way: it comes from a proxy in front of the PDS (pds.rip's Caddy answers an
empty 400 now and then), so the PDS never decided. A 4xx with an XRPC error is a refusal the PDS
decided: it is a bug, so the intent is dropped at once (one attempt, no retry), the view reverts to
confirmed state, and the app offers to send a report (see "Errors" below). A dropped intent reverts
the view to confirmed state and sends `WriteRejected` with a short safe reason; a bug also sends
`Fault`.

## Sending

The compose window (`crates/narwhal/src/compose_window.rs`) hands over a finished message: its bytes
(`mailbody::compose`), the sender and the envelope recipients. What the records are is in
`docs/comail.md`, "Sending".

**The bytes.** `multipart/alternative` with the text as typed (`text/plain`) and rendered as Markdown
(`text/html`), inside `multipart/mixed` when there are attachments. Plain text has to survive the
rendering, so a single line break stays one, indented lines aren't code, `--` under a line doesn't
make it a heading, and HTML is shown as text. comail delivers the same bytes to everyone, so **Bcc is
never in them**: those recipients are only in the envelope. comail takes at most 10 MB, as encoded.

**The outbox.** `Cache::queue_outgoing` checks the message against comail's rules, stores its bytes in
`blobs.sqlite` (they are the Sent copy's body, so it is never downloaded) and adds an `outbox` row
with everything the records need: the operation id and both timestamps are fixed there, so a retry
writes the same records under the same keys.

**Push.** The worker pushes the outbox on a poke and in every sync, before body downloads (a first
import can take minutes). For one message:

1. catch up with an incremental sync;
2. if the `submissionIntent` is in `records`, it is submitted: done;
3. if the Sent copy's `message` is not, upload the bytes through our server's `uploadBlob`, check the
   CID that comes back, write the copy, and sync;
4. write the `submissionIntent` and sync; it is submitted once the record comes back.

So an attempt that stopped anywhere, a lost answer included, is picked up where it was, and nothing
is sent twice. Failures are sorted as for changes ("Errors" below): a retryable one leaves the row
`queued`; one the PDS decided makes it `failed`, with a `send-refused` fault.

**Outcome.** After each sync the relay's `submissionResult` records are matched to the `submitted`
rows, the latest attempt counting for each recipient. Accepted by every recipient's server: the row is
forgotten. Given up on for anyone: `failed`, with the recipients and reasons. Only `accepted` has
been seen from comail so far; for any other status the SMTP code decides (2xx delivered, 4xx still
trying, else failed). The relay may take an hour or more to look (`docs/comail.md`, "A
client can send by writing the records"), so the app says "handed to
comail" when the message is submitted and "delivered" only on the result.

A failed message is kept, bytes and all, until the user discards it or sends it again: the app asks
when it fails and at every start. "Edit and send again" opens it in a compose window, addressed only
to those who didn't get it. If the Sent copy was written before the submission was refused, it stays
in Sent.

There are no drafts: a compose window with something written in it asks before it closes, and so does
quitting.

**Replies and forwards** (`mailbody::respond`) need the original's body, so on a message still being
downloaded the command moves it to the front of the queue and says to try again.

- **Who:** a reply goes to `Reply-To`, else `From`; reply all adds To and keeps Cc. Our own address is
  left out (only the one address the app knows: aliases wait for def130f). Replying to a message of
  our own goes to its recipients.
- **Text:** the plain text part, or text made from the HTML when there is none or it is a stub of
  under 20 words. A reply quotes it with `> ` under "On …, … wrote:"; a forward has it under the
  original's From, Date, Subject, To and Cc.
- **Files:** a forward carries every attachment, and the pictures shown inside the text, which the
  forwarded text can't show. They count towards the 10 MB.
- **Threading:** a reply sets `In-Reply-To` and `References` (at most 50: the first and the latest).
  The `message` record's optional `inReplyTo` and `references` stay unset: no record seen from
  comail has them.
- **Replied:** queueing a reply also queues `$answered` on the original, unless it has it. It stays if
  the send later fails. A forward changes nothing.

## Search

`crates/mailcache` keeps a full-text index of every live message in `state.sqlite` and exposes a
small query language for the search bar. No gpui in it: the UI parses the input, calls
`Cache::search`, and asks `Cache::suggest_addresses` for `from:`/`to:` completion. The index ranks
candidate addresses by every live message they're on; the app then counts each one the way the
inserted query would find it (sender for `from:`, To and Cc for `to:`, in the search's folders, so
not Spam or Trash by default) on the messages the list shows, and offers the top few. A search
result the app's view no longer shows, or shows outside the searched folders, is left out of the
results and their total.

**What is indexed.** One `message_text` row per live message holds the sender (from name and
address), recipients (To and Cc names and addresses), subject and body text. Body text is the
plain-text part when there is one, or `mailbody::reader`'s text/Markdown conversion of HTML (the
existing parser, not a new stripper). `message_fts` is an FTS5 external-content index over
`message_text` with `tokenize = 'unicode61 remove_diacritics 2'` and `prefix = '2 3'`, kept in sync
by triggers. Headers are indexed from the derived message row (from headers-once); a message whose
body is not downloaded yet has `messages.body_indexed = 0` and is only searchable by whatever
header columns the store has. Body arrival (`store_body`) fills the header columns, sets
`body_indexed = 1`, extracts the body text and updates the index in the same transaction. A
pending move leaves the indexed text alone but the folder filters run against `messages` and
`message_folders`, which carry the confirmed-plus-pending view; a tombstone removes the message
from the index. Schema 3 migrates an existing `state.sqlite` in place and backfills the index from
the `messages` rows and the bodies already in `blobs.sqlite`.

**Query language.** `parse_query(input) -> ParsedQuery { query: Query, warnings: Vec<QueryWarning> }`
(or `Query::parse`) has no SQLite in it:

- free text terms are ANDed; `"quoted phrases"` match adjacent words; `-term` excludes (also
  `-"phrase"` and `-from:...`);
- `from:`, `to:` (matches To and Cc), `subject:` restrict a term to that column;
- `has:attachment`, `in:<folder path>` (a live folder's name or role, case-insensitive),
  `is:unread`, `is:read`, `is:flagged` / `is:starred`, `before:YYYY-MM-DD`,
  `after:YYYY-MM-DD` are filters, ANDed with each other and the terms. Dates compare the message's
  `COALESCE(sent_at, delivered_at)` UTC date, strictly before/after the given day;
- an unknown `foo:bar` is a plain text term, never an error; a malformed date is ignored and
  reported as `QueryWarning::BadDate` (Display gives the UI's message);
- the last bare text term is a prefix match while the user types (for example `subj` matches
  `subject`).

`Cache::search(&Query, limit) -> SearchResults { ids: Vec<String>, total, header_only_matches,
snippets }` returns matching live logical message ids, best BM25 relevance first then newest date
first (a filter-only query is newest first), at most `limit` ids. `snippets` runs beside `ids`: for
each, FTS5's `snippet()` of the body around the matched terms (16 tokens), each match between
`MATCH_START` (U+0001) and `MATCH_END` (U+0002), or `None` when the body has no match or the query
has no text terms. `Filters::exclude_folders` is never parsed: the caller sets it to leave folders
out (names or roles, as for `in:`; a name no folder has is ignored). `total` counts every match before the
limit; `header_only_matches` counts matched messages with `body_indexed = 0` (the UI's "N results;
M not downloaded yet, searched by header only"). User text is always placed inside FTS5 string
literals with quotes doubled, and all SQL filter values are bound parameters. Logs carry counts
and timings only, never the query text or results.

`Cache::suggest_addresses(prefix, limit)` returns `AddressSuggestion { address, name, count }` over
known senders and recipients of live messages whose address or display name starts with `prefix`
(case-insensitive, LIKE metacharacters literal), most frequent first.

### Search in the app

`crates/narwhal/src/search.rs`. The title bar's box is a text input; `/` (`focus-search`) puts the
cursor in it with its text selected.

- **Live.** Results follow typing after a 150 ms pause; Enter runs the query at once, selects the
  first result and focuses the list, where j/k, the message keys and the reader work on the
  results as on a folder (`Shell::list_order` is the results or the folder's messages).
- **Scope.** With no `in:` the app sets `exclude_folders = ["junk", "spam", "trash"]`: every folder
  but Spam and Trash. `in:` names the folders instead, Spam and Trash included.
- **Results** replace the folder in the message list until the search ends, newest-relevance order
  with no day headers; each row has its folder as a badge, the day as well as the time, and the
  body snippet with the matched words in bold. A header above them gives the count, the scope, the
  `header_only_matches` note ("N not downloaded yet, searched by sender and subject only") and any
  query warnings. At most 500 are listed; the count covers them all. When the mail changes (sync,
  a move, a delete) the open search runs again, so a message moved out of an `in:` scope, or to
  Trash, drops out, and the selection moves on as it does in a folder.
- **Dropdown.** While the box has focus: filter help when it is empty; after `from:` or `to:`
  (also `-from:`), up to six `suggest_addresses` matches, ↑↓ to choose, Tab or Enter to insert.
- **Ending.** Esc in the box closes the dropdown, then empties the box and returns to the folder,
  then leaves the box; picking a folder also ends the search. Esc elsewhere doesn't end it.
- **Synthetic mail** has no index: `search_store` matches the same query in memory, on sender,
  recipients, subject and snippet (word prefixes, case ignored), with the same filters and scope,
  newest first, and marks matched words in the snippet itself.

Nothing in the app logs the query text or what it found.

## Errors

Every error the worker meets is put in one of five bins, decided in one place
(`crates/mailsync/src/fault.rs`) and documented here:

| Bin | Meaning | What happens |
|---|---|---|
| **Retryable** | the trouble clears itself | retried quietly with the worker's backoff (5 s doubling to 5 min); no UI |
| **Needs the user** | the session lapsed or lacks a scope (`SignInAgain`) | the app's **Sign in again** dialog (`docs/signing-in.md`); nothing else asks the user to act |
| **Conflict** | a newer write, or a change that is moot or already satisfied | settled by the write path's correction/moot logic, silently |
| **Not retryable** | a bug (ours, the PDS's or another client's) that will never fix itself | a write is dropped at once; the app shows a dialog asking the user to send a report |
| **Unavailable** | the mailbox can't be reached, for a reason that is the PDS's or the account's state, not a bug | the worker stops; the app says why and offers to remove the account (`docs/signing-in.md`, "Adding an account"); no report |

The table:

| Error | Bin |
|---|---|
| transport (connect, timeout, request, body), 5xx, 408, 429 | retryable |
| 4xx with no XRPC error in the body (a proxy answered; pds.rip's Caddy sends empty 400s) | retryable |
| space credential refused (401/403): renew once, as before; still refused | retryable |
| DPoP nonce challenges | handled inside signin |
| the PDS refuses the access token (401 `InvalidToken`/`ExpiredToken`, DPoP `invalid_token`) | handled inside signin: one refresh, then the request again |
| the refresh is refused (`invalid_grant`, `invalid_client`), the stored session is unreadable (`SignInAgain`, `Corrupt`, `BadKey`) | needs the user |
| applyWrites, uploadBlob or getDelegationToken 403 `ScopeMissingError` (the grant predates a scope the app now asks for) | needs the user: a new sign-in asks for today's scope; the intent stays pending |
| applyWrites or uploadBlob 4xx with another XRPC error (`InvalidRequest`, `PayloadTooLarge`, …) | bug: drop the intent at once, `write-refused` |
| a batch `comail` refuses to build | bug: drop, `write-unbuildable` |
| an outgoing message refused in either way above, at the upload or a write | bug: the message is kept as `failed`, `send-refused` |
| the message is gone / the change is moot or satisfied | conflict: silent, as before |
| repo snapshot doesn't verify (MAC/LtHash) after a full recovery | bug, `snapshot-unverified` |
| delegation token: 4xx with an error, answer not JSON, no token | bug, `delegation-refused` |
| authorizeSpaceSync `SpaceNotFound`, `SpaceDeleted`, `RepoDeactivated`, `RepoTakendown`, `AccountNotAuthorized`, `AppNotAuthorized`, `NotAuthorized`, `RegistrationNotConfirmed` | unavailable (`space-not-found`, `space-deleted`, `account-deactivated`, `account-taken-down`, `not-authorized`, `registration-not-confirmed`) |
| authorizeSpaceSync 4xx with another XRPC error, other than auth | bug, `authorize-refused` |
| SignInError::WrongServer / Config | bug, `config` |
| store errors (except SQLite busy/locked) | bug, `store` |
| the store is from a newer build, or can't be opened or migrated, when the app opens it | the app's own dialog ("Updating the store"); the worker never starts |
| reducer refuses records (the `problems` count grows) | bug, `records-refused` (once per new problem) |
| a downloaded body fails validation | bug, `body-refused` (the body stays queued with its backoff) |

A fault is `Fault { kind, detail, op }` (`crates/mailsync/src/fault.rs`): `kind` is the stable
fingerprint in the table, `detail` is short and safe (a status, an XRPC error name and message, or
our error chain; never a token, key, record value, subject, address or body), and `op` is the write's
operation id when a write's fault it is. Every fault is logged at `error` with its kind, detail and
op.

A sync-level bug (snapshot, delegation, authorize, config, store) can't make progress: it is
reported once and the worker keeps retrying at the maximum backoff (5 min) in case a server fix
makes it work, without reporting the same kind again in this run. A write-level bug drops that
intent and moves on to the next one. The app shows each fault kind once per run and joins faults
that arrive while the dialog is open into the same report.

The app shows the user none of the bins above except the lapsed session and the bug dialog.
Transient failures are retried, conflicts with newer writes are settled by the correction, and
everything is in the log (see "Logs"). `SignInAgain` stops the worker.

The worker reports `Changed` when the view changed, `WriteConfirmed { operation_id }`,
`WriteRejected { operation_id, reason }`, `WriteCorrected { operation_id }`, and `Fault` for a bug.
It also reports the status events listed under "Status events and the status bar widget" above
(`Connected`, `Disconnected`, `SyncStarted`, `TransportFailed`, `PendingChanged`). Reasons are
statuses and short messages; never a record value.

## Privacy

- This is real mail on disk. The account directory is `0700`; there is no encryption at rest beyond
  the OS's disk encryption for now.
- Logs carry counts, revs, CIDs and HTTP statuses, never headers, bodies or record values.
- Nothing here is ever sent to our server.

## Logs

The client crates log through `crates/applog` to one logfmt line per event
(`ts=... level=... target=... msg="..." field=...`). Timestamps are RFC 3339 UTC with milliseconds,
so the app's lines line up with the server's by time.

- The app always writes `<data dir>/narwhal/logs/narwhal.log` and stderr, prints the log path at
  startup, and logs our crates at `info`; `--debug` or `MAIL_DEBUG=1` raises our crates to `debug`
  (dependencies stay at `info`). At startup the previous run becomes `narwhal.log.1`.
- `mailsync` logs to stderr (`--debug`/`MAIL_DEBUG=1` for debug), and `--log FILE` appends the same
  lines to a file.
- `MAIL_LOG` is an [`EnvFilter`](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html)
  string and overrides both.
- Every request the client makes to our server carries a random `X-Request-Id` (12 hex characters;
  a fresh one for the DPoP nonce retry) and logs it as `req=`. Write lines also carry `op=` (the
  intent's operation id). The server logs the same `req=` on its request line.
- Spans (`sync`, `push`, `sign_in`, `notices`, `body`) put their fields on every line inside them: a
  `sync` line says `trigger=notice`, an incremental run adds `mode=incremental from=<rev>`, and an
  outcome adds the counts and `ms=`.
- Failures log the whole cause chain (`error=`), and a `reqwest` failure also says its kind
  (`connect`, `timeout`, `request`, `body`, `decode`, `status`), so a log tells a transient network
  problem from a refusal from a bug.
- A bug is logged at `error` as `msg="fault"` with `kind=`, `detail=` and `op=`; the app's report
  carries the tail of this log (`docs/reports.md`).
- Never in a log: tokens, refresh tokens, DPoP keys or proofs, nonces, delegation tokens,
  credentials, MAC keys, record values, message bodies or headers, request/response bodies. DIDs,
  handles, revs, CIDs, logical ids, operation ids, counts, sizes, status codes, XRPC error names and
  messages, and URLs without query strings are fine.

## Crates

- `crates/comail`: records, reduction, snapshot reading and the sync cursor (exists).
- `crates/spaces`: the space credential and signed reads (exists). `getRepo` and `listRepoOps`
  ask for a commit MAC with a fresh key share against the author's `#atproto_kem` key
  (`spaces::kem_key`, from the DID document); `getRepo` returns what `comail::snapshot::read_verified`
  checks it with, and a `listRepoOps` page must carry a commit and checks it with
  `OpsPage::verify_commit`. Ops keep their inlined value, checked against the op's CID by
  `Op::checked_value`.
- `crates/mailcache`: the two databases, the schema above, the transactions, the body queue. No
  gpui, no network: callers hand it verified snapshots, op pages and bodies. `Cache::replace_all` is
  full-state recovery; `Cache::begin_sync` gives a `Sync` that takes `listRepoOps` pages and commits
  in `finish(head commit)` only when the set hash matches (any error or drop rolls back, and
  `Error::needs_full_recovery` says when to fall back); `rebuild` re-derives offline;
  `enqueue_bodies` / `next_batch` / `store_body` / `failed` drive downloads (queue priority: Inbox,
  other standard folders, custom, Junk and Trash; newest first in each; backoff from 30 s to 6 h).
  Writing is `submit` / `submit_correction` / `drop_pending` / `pending` / `confirmed_state`, with
  the pending-intent table and the confirmed + pending re-derivation described above.
- `crates/mailsync`: the worker that ties them together. It syncs, downloads bodies, pushes queued
  intents, reports events, and bins every error (`fault.rs`); `report.rs` builds the report a bug
  offers to send (`docs/reports.md`), with no gpui.

## Open questions

- **Record encoding at rest.** JSON is easy to inspect and is what `comail::Record` decodes; storing
  the DRISL bytes as received would let the CID be recomputed locally. Decide before the first
  release, since changing it means a rebuild.
- **Checked live** against pds.rip on 2026-12-12 (the server's `/dev/sessions/{id}/probe`):
  `getRepo` and `listRepoOps` answer commit MAC requests and both MACs verify; `listRepoOps` inlines
  every create's value as JSON, each matching its op's CID; every page carries the commit; a
  credential lasts 600 s.
- **An unknown `since` is not an error** (checked live against selfhosted.social, the reference
  PDS, on 2026-12-16). The beta `listRepoOps` lexicon has no such error, and a `since` older than
  the log returns every op the host still has, as pds.rip did. A cursor that doesn't line up with
  the host's log therefore shows up as ops that don't apply to our copy, or a fold that doesn't
  match the commit, and falls back to full recovery: with our cursor moved to `2222222222222`,
  `listRepoOps` answered 200 with all 63 ops, the first one failed to apply, and full recovery
  ended in the same state as a fresh sync (rev, 63 records, 7 folders, 4 messages, no problems).
