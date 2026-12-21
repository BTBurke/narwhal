#!/usr/bin/env bash
# What Workers Logs stored for the install service (cloudflare/clients): the
# events of the last HOURS hours (default 1), newest first, as JSON, every
# field included, so you can see exactly what Cloudflare keeps.
#
#   scripts/clients-logs.sh [HOURS]   (`just clients-logs`, under `secrets exec`)
#
# Uses the Workers Observability query API; the token needs "Workers
# Observability Read". Not `wrangler tail`: that streams each request's full
# URL live, sign-in codes included.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/cloudflare.sh
source scripts/lib/cloudflare.sh

hours=${1:-1}
cf_login
now=$(date +%s%3N)
body=$(jq -n --argjson from $((now - hours * 3600000)) --argjson to "$now" '{
    queryId: "clients-logs",
    timeframe: {from: $from, to: $to},
    view: "events",
    limit: 200,
    parameters: {filters: [{key: "$metadata.service", operation: "eq", type: "string", value: "narwhal-clients"}]}
}')
out=$(curl -sS --max-time 30 -X POST \
    "https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID/workers/observability/telemetry/query" \
    -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" -H 'Content-Type: application/json' --data "$body")
if [ "$(jq -r .success <<<"$out")" != true ]; then
    echo "clients-logs: the query failed:" >&2
    jq -c '.errors // .' <<<"$out" >&2
    exit 1
fi
jq '.result.events.events | sort_by(-.timestamp)' <<<"$out"
echo "clients-logs: $(jq '.result.events.count // (.result.events.events | length)' <<<"$out") events in the last $hours h" >&2
