#!/usr/bin/env bash
# Read the reports installs send (docs/reports.md, "Reading them").
#
#   scripts/reports.sh list [DAYS]   the index of the last DAYS days (default 14), newest first
#   scripts/reports.sh get ID        download one into reports/ (gitignored) and summarize it
#
# `just reports` and `just report ID`, under `secrets exec`. ID may be the
# whole report id or its start (as long as it names one report).
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/cloudflare.sh
source scripts/lib/cloudflare.sh

dir=cloudflare/clients
db=narwhal-clients
bucket=narwhal-reports
wc() { (cd "$dir" && wrangler "$@"); }
# Rows of a query against the remote index, as a JSON array.
query() { wc d1 execute "$db" --remote --json --command "$1" | jq '.[0].results'; }

cf_login

case "${1:-list}" in
list)
    days=${2:-14}
    [[ "$days" =~ ^[0-9]+$ ]] || { echo "reports: DAYS must be a number" >&2; exit 2; }
    rows=$(query "SELECT report_id, type, did, handle, version, os, bytes, received_at, notified, hostname
        FROM reports WHERE received_at > unixepoch() - $days * 86400 ORDER BY received_at DESC")
    if [ "$(jq length <<<"$rows")" = 0 ]; then
        echo "No reports in the last $days days."
        exit 0
    fi
    jq -r '(["RECEIVED (UTC)", "TYPE", "FROM", "VERSION", "OS", "KB", "DM", "ID"] | @tsv),
        (.[] | [(.received_at | strftime("%Y-%m-%d %H:%M")), .type,
                (if .handle then "@" + .handle else (.did // "(signed out)") end),
                (.version // "-"), (.os // "-"), ((.bytes / 1024) | ceil | tostring),
                (.notified // "-"), .report_id] | @tsv)' <<<"$rows" | column -t -s $'\t'
    ;;
get)
    want=${2:?usage: scripts/reports.sh get ID}
    # Only hex and dashes: it goes into the query as text.
    [[ "$want" =~ ^[0-9a-f-]{4,36}$ ]] || { echo "reports: an id is hex digits and dashes" >&2; exit 2; }
    ids=$(query "SELECT report_id FROM reports WHERE report_id LIKE '$want%'" | jq -r '.[].report_id')
    count=$(grep -c . <<<"$ids" || true)
    [ "$count" = 1 ] || { echo "reports: $want names $count reports" >&2; exit 1; }
    mkdir -p reports
    file=reports/$ids.json
    wc r2 object get "$bucket/$ids.json" --remote --file "../../$file" >/dev/null
    jq -r '"\(.type // "error") from \(if .handle then "@" + .handle else (.did // "(signed out)") end) (claimed)",
        "Narwhal \(.version // "?") on \(.os // "?")/\(.arch // "?"), made \(.created_at // "?"), received \(.received_at)",
        "Install \(.install)",
        (if (.faults // []) | length > 0 then "Faults: " + ([.faults[].kind] | join(", ")) else empty end),
        (if .log then "Log: \(.log | length / 1024 | ceil) KiB" else "No log" end),
        "",
        (.message // "" | if . == "" then "(no message)" else . end)' "$file"
    echo
    echo "Saved as $file"
    ;;
*)
    echo "usage: scripts/reports.sh list [DAYS] | get ID" >&2
    exit 2
    ;;
esac
