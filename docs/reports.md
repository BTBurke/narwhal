# Reports

Status: built, 2026-12-13. `crates/mailsync/src/report.rs` (building and saving), the app's dialog
(`crates/narwhal/src/problems.rs`, `problem_dialog.rs`) and `POST /reports`
(`crates/server/src/reports.rs`).

Narwhal is a desktop app: if nobody sends reports, the people who write it never hear about a bug
that a retry or a new server release won't fix. So when the sync worker classifies an error as a bug
(`docs/local-store.md`, "Errors"), the app shows one dialog, "Narwhal hit a problem", with one plain
sentence about what was hit:

| Kind | Sentence |
|---|---|
| `write-refused`, `write-unbuildable` | "A change you made couldn't be saved, so it was undone." |
| `snapshot-unverified`, `delegation-refused`, `authorize-refused`, `config`, `store`, `records-refused` | "Your mail couldn't be synced." |
| `body-refused` | "A message couldn't be opened." |

It then says: "Please send a report so we can fix it. It includes Narwhal's recent log, which has
your account ID but no message contents, subjects, addresses or passwords." The buttons are **Send
report** (the default; Enter), **Show report** (opens the file), and **Not now** (Esc). One dialog
at a time; faults that arrive while it is open join the same report, and the same kind is shown once
per run. The palette's "Send a report…" opens the same dialog with no new fault, for testers.

## What a report is

JSON, made on the device before it is sent:

```json
{
  "report_id": "0f8fad5b-d9cb-469f-a165-70867728950e",
  "version": "0.1.0",
  "os": "linux",
  "arch": "x86_64",
  "created_at": "2026-12-13T10:00:00Z",
  "faults": [{ "kind": "write-refused", "detail": "HTTP 400 InvalidRequest ...", "op": "...", "at": "..." }],
  "pending": [{ "op": "...", "logical": "...", "change": "move", "attempts": 1, "state": "sent", "last_error": "HTTP 500" }],
  "counts": { "records": 10, "folders": 7, "messages": 3, "live_messages": 3, "problems": 0, "blobs": 2, "queued": 1, "pending": 1 },
  "log": "ts=... level=error target=mailsync::worker msg=\"fault\" kind=write-refused ...\n"
}
```

- `report_id` is a UUID the client makes.
- `faults` are the faults the dialog collected, each with when it was seen.
- `pending` is what the device still has to push (operation, message id, change kind, attempts,
  state, last error). It has no record values.
- `counts` is the store's counts (`docs/local-store.md`, "Schema").
- `log` is the tail of `narwhal.log`, and of `narwhal.log.1` when the current one is short, capped
  at 512 KiB and cut at a line boundary.

Never in a report: a token, refresh token, DPoP key or proof, nonce, delegation token, credential,
MAC key, record value, message body, subject or address (`AGENTS.md`, "Secrets and logs"). The log
already follows that rule, and the fault details only carry statuses, XRPC error names and messages,
and our own error chains.

## Where it goes

The app writes the report to `<data dir>/narwhal/reports/<report_id>.json` before sending, then
POSTs it to our server as `POST /reports` with the account's session (DPoP-bound, like the app's
other calls; `docs/signing-in.md`). On success it says "Report sent (id XXXX). Thank you." and
deletes the file.

If it can't be sent (offline, not signed in), the file stays and the app says "Report saved; Narwhal
will send it when it can reach the server." At the next successful sync it sends the saved reports
quietly and deletes each one that went.

The server stores it at `<data dir>/reports/<YYYY-MM-DD>-<report_id>.json`, with `did` (taken from
the device's grant, never the body) and `received_at` added. A resend of the same report_id answers the same `{ "id": ... }` without storing a second copy; one grant may
leave 50 reports a day (a 429 above that), and the body is capped at 1 MiB (a 413 above that). The
server logs `report stored id=… bytes=…` and nothing else from the report.

## Reading them

Reports land on the server as JSON files under its data directory's `reports/`. To read them:

```sh
ls "$MAIL_SERVER_DATA_DIR"/reports            # oldest name first: the date leads
jq -r '"\(.received_at) \(.did) \(.faults[0].kind) \(.version)"' "$MAIL_SERVER_DATA_DIR"/reports/*.json
jq -r '.faults[] | "\(.kind)\t\(.detail)"' "$MAIL_SERVER_DATA_DIR"/reports/*.json | sort | uniq -c | sort -rn
```

The second line counts fault kinds across every report: the shortest path to "what is breaking".
`report_id` is unique, so the same report sent twice is one file. A report's log tail is plain
logfmt, one line per event; search it for `msg="fault"` for the kinds and `error=` for the chain.
