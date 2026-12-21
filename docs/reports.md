# Reports

Status: built 2026-12-13; feedback, the text box and the install service route 2026-12-21 (issues
8b77c55, 795d8ff). `crates/mailsync/src/report.rs` (building and saving), the app's dialog
(`crates/narwhal/src/problems.rs`, `problem_dialog.rs`), the upload (`crates/signin`,
`SignIn::send_report`) and `POST /reports` on the install service (`cloudflare/clients`).

Narwhal is a desktop app: if nobody sends reports, the people who write it never hear about a bug
that a retry or a new release won't fix, or about what people want from it. There are two kinds:

- **Error reports.** When the sync worker classifies an error as a bug (`docs/local-store.md`,
  "Errors"), the dialog opens by itself as "Narwhal hit a problem". The palette's **Send an error
  report…** (`send-error-report`) opens it any time.
- **Feedback.** The palette's **Send feedback…** (`send-feedback`): feature requests, what gets in
  the way.

## The dialog

One dialog for both. It has the title, one sentence, a text box (plain text or Markdown), an
**Include Narwhal's log** box, a × in the corner to close it, and **Preview report** and **Send
report** / **Send feedback**.

| | Title | Text | Log box |
|---|---|---|---|
| a fault opened it | Narwhal hit a problem | optional | checked |
| Send an error report… | Send an error report | optional | checked |
| Send feedback… | Send feedback | required | unchecked |

When a fault opens it, the sentence says what was hit:

| Kind | Sentence |
|---|---|
| `write-refused`, `write-unbuildable` | "A change you made couldn't be saved, so it was undone." |
| `send-refused` | "A message you wrote couldn't be sent." |
| `snapshot-unverified`, `delegation-refused`, `authorize-refused`, `config`, `store`, `records-refused` | "Your mail couldn't be synced." |
| `body-refused` | "A message couldn't be opened." |

Under the box it says what goes: "Your report will include your handle so we can reply.", plus,
with the log in, "The log has your account ID but no message contents, subjects, addresses or
passwords."

Keys: the text box has them. Enter is a new line, **Ctrl+Enter** (⌘↩ on macOS) sends, Tab moves to
the log box, Esc closes it like the ×. A click outside doesn't close it (it would lose the text). One dialog at
a time; faults that arrive while it is open join the same report, and the same kind opens it once per
run. Faults that arrive while feedback is open wait for the next error report.

## What a report is

JSON, made on the device before it is sent:

```json
{
  "report_id": "0f8fad5b-d9cb-469f-a165-70867728950e",
  "type": "error",
  "version": "0.1.0",
  "os": "linux",
  "arch": "x86_64",
  "created_at": "2026-12-13T10:00:00Z",
  "did": "did:plc:abcdefghijklmnopqrstuvwx",
  "handle": "alice.example.com",
  "message": "I moved a message to Archive and it came back.",
  "faults": [{ "kind": "write-refused", "detail": "HTTP 400 InvalidRequest ...", "op": "...", "at": "..." }],
  "pending": [{ "op": "...", "logical": "...", "change": "move", "attempts": 1, "state": "sent", "last_error": "HTTP 500" }],
  "counts": { "records": 10, "folders": 7, "messages": 3, "live_messages": 3, "problems": 0, "blobs": 2, "queued": 1, "pending": 1 },
  "log": "ts=... level=error target=mailsync::worker msg=\"fault\" kind=write-refused ...\n"
}
```

- `report_id` is a UUID the client makes.
- `type` is `error` or `feedback` (missing means `error`).
- `did` and `handle` are the signed-in account's, `null` when signed out. They are **claimed**: the
  service stores what the app says (`docs/signing-in.md`, "Reports").
- `message` is what the user typed, as typed (Markdown or plain). It is never written to the app's
  log or the service's.
- `faults` are the faults the dialog collected, each with when it was seen; empty for feedback.
- `pending`, `counts` and `log` are there only with **Include Narwhal's log** checked:
  - `pending` is what the device still has to push (operation, message id, change kind, attempts,
    state, last error). It has no record values.
  - `counts` is the store's counts (`docs/local-store.md`, "Schema").
  - `log` is the tail of `narwhal.log`, and of `narwhal.log.1` when the current one is short,
    capped at 512 KiB and cut at a line boundary.

Never in a report: a token, refresh token, DPoP key or proof, nonce, delegation token, credential,
MAC key, record value, message body, subject or address (`AGENTS.md`, "Secrets and logs"), except
what the user types themselves. The log already follows that rule, and the fault details only carry
statuses, XRPC error names and messages, and our own error chains.

## Where it goes

The app writes the report to `<data dir>/reports/<report_id>.json` before sending
(`places::Home::reports`), then sends it as `POST https://<install hostname>/reports`, signed with the
install key (`docs/signing-in.md`, "Reports"). This works signed out, as long as the computer has
registered with the install service once (the first sign-in does that). On success it says "Report
sent (id XXXX). Thank you." and deletes the file.

If it can't be sent (offline, never registered), the file stays and the app says "Report saved;
Narwhal will send it when it can reach the server." At the next successful sync it sends the saved
reports quietly and deletes each one that went.

The service (`cloudflare/clients`, `POST /reports`):

- checks the token: the install's own key, `aud` the URL, `htm` POST, `bh` the body's SHA-256,
  short-lived. Removed installs get a 404.
- limits: 10 a minute per address and per install, 50 a day per install (429 above), 1 MiB a
  report (413 above). Feedback without a message is refused (400).
- keeps one copy per `report_id`: a resend from the same install answers the same `{ "id": ... }`
  with a 200; another install sending that id gets a 409.
- stores the JSON in R2 (`narwhal-reports`, `<report_id>.json`) with `install` (the hostname) and
  `received_at` added, and an index row in D1 (`reports`: id, install, type, claimed did and handle,
  version, OS, size, when, and how the DM went).
- logs `report stored` with the id, type and size, and nothing else from the report.

## Being told

After answering the app, the service sends a Bluesky DM from @narwhal.at to @rtw.run
(`cloudflare/clients/src/notify.js`):

```
Error report from @alice.example.com (Narwhal 0.1.0 on linux)
Fault: write-refused
just report 0f8fad5b-d9cb-469f-a165-70867728950e
```

Only what the index has goes in it: never the user's text or log, which would otherwise sit on
Bluesky's chat service. The DM goes through @narwhal.at's PDS (selfhosted.social) with its
`atproto-proxy` chat header, logged in with an app password that is allowed DMs (needed to send as
well as to read). The password is in the vault as `narwhal/app-password`; `just clients-deploy` sets it
as the Worker secret `NOTIFY_APP_PASSWORD`. Without it reports are still stored and nobody is told
(`notified` is `skipped` in the index).

The recipient must accept DMs from @narwhal.at: Bluesky's default is people you follow, so @rtw.run
follows @narwhal.at. The session is kept while the Worker's isolate lives, since a login per report
would hit the PDS's login limit (30 in 5 minutes); an expired one logs in again once. A failed DM is
`failed` in the index, with its status in the Worker's logs (`just clients-logs`).

## Reading them

```sh
just reports          # the last 14 days, newest first: when, type, from, version, OS, size, DM, id
just reports 90       # the last 90 days
just report 0f8fad5b  # download one into reports/ (gitignored) and show its summary and message
```

Both run under `secrets exec` (`scripts/reports.sh`) with the Cloudflare token from the vault. `just
report` takes the id from the DM, or its start. The file is the whole report; from there:

```sh
jq -r .message reports/<id>.json                                       # what they wrote
jq -r '.faults[] | "\(.kind)\t\(.detail)"' reports/*.json | sort | uniq -c | sort -rn   # what's breaking
jq -r .log reports/<id>.json | grep 'msg="fault"'                      # the log's faults
jq -r 'select(.type == "feedback") | "\(.received_at) @\(.handle): \(.message)"' reports/*.json
```

A report's log tail is plain logfmt, one line per event; search it for `msg="fault"` for the kinds and
`error=` for the chain. `install` matches the hostname in the service's logs (`just clients-logs`).
Reports hold people's own words and their account: keep the downloads in `reports/`, which is never
committed.
