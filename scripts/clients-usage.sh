#!/usr/bin/env bash
# How busy the install service's Durable Objects (Notices) were, hour by hour
# over the last HOURS hours (default 24): requests, websocket messages, and
# active time. Active time is what tells hibernation apart: an open socket
# that hibernates adds next to nothing; one that doesn't adds 3600 s an hour.
#
#   scripts/clients-usage.sh [HOURS]   (`just clients-usage`, under `secrets exec`)
#
# Uses the GraphQL Analytics API (the token needs "Account Analytics Read") and
# the namespace list (Workers Scripts Read), to keep to narwhal-clients' objects.
# Cloudflare's numbers lag by a few minutes.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/cloudflare.sh
source scripts/lib/cloudflare.sh

hours=${1:-24}
cf_login
# The account's Durable Object namespaces, as "script/Class" by id: the
# analytics name only ids, and other Workers' objects share the account.
spaces=$(curl -sS --max-time 30 \
    "https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID/workers/durable_objects/namespaces?per_page=1000" \
    -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN")
if [ "$(jq -r .success <<<"$spaces")" != true ]; then
    echo "clients-usage: could not list the Durable Object namespaces:" >&2
    jq -c '.errors // .' <<<"$spaces" >&2
    exit 1
fi
names=$(jq -c '[.result[] | {key: .id, value: "\(.script)/\(.class)"}] | from_entries' <<<"$spaces")
ours=$(jq -c '[.result[] | select(.script == "narwhal-clients") | .id]' <<<"$spaces")
[ "$ours" != "[]" ] || { echo "clients-usage: narwhal-clients has no Durable Objects" >&2; exit 1; }
since=$(date -u -d "-$hours hours" +%Y-%m-%dT%H:%M:%SZ)
until=$(date -u +%Y-%m-%dT%H:%M:%SZ)
# shellcheck disable=SC2016  # GraphQL variables, not shell ones
query='query ($account: String!, $since: Time!, $until: Time!, $ns: [String!]) {
  viewer { accounts(filter: {accountTag: $account}) {
    periodic: durableObjectsPeriodicGroups(limit: 1000,
        filter: {datetimeHour_geq: $since, datetimeHour_leq: $until, namespaceId_in: $ns},
        orderBy: [datetimeHour_ASC]) {
      dimensions { datetimeHour namespaceId }
      sum { activeTime cpuTime inboundWebsocketMsgCount outboundWebsocketMsgCount }
    }
    invocations: durableObjectsInvocationsAdaptiveGroups(limit: 1000,
        filter: {datetimeHour_geq: $since, datetimeHour_leq: $until, namespaceId_in: $ns},
        orderBy: [datetimeHour_ASC]) {
      dimensions { datetimeHour namespaceId }
      sum { requests }
    }
  } }
}'
body=$(jq -n --arg q "$query" --arg a "$CLOUDFLARE_ACCOUNT_ID" --arg s "$since" --arg u "$until" \
    --argjson ns "$ours" '{query: $q, variables: {account: $a, since: $s, until: $u, ns: $ns}}')
out=$(curl -sS --max-time 30 -X POST https://api.cloudflare.com/client/v4/graphql \
    -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" -H 'Content-Type: application/json' --data "$body")
if [ "$(jq -r '.errors | length' <<<"$out")" != 0 ]; then
    echo "clients-usage: the query failed:" >&2
    jq -c '.errors' <<<"$out" >&2
    exit 1
fi
jq -r --argjson names "$names" '
  def key: "\(.dimensions.datetimeHour) \(.dimensions.namespaceId)";
  .data.viewer.accounts[0] as $a
  | ([$a.invocations[] | {key: key, value: .sum.requests}]
     | group_by(.key) | map({key: .[0].key, value: (map(.value) | add)}) | from_entries) as $req
  | ["hour (UTC)", "object", "requests", "ws in", "ws out", "active s", "cpu ms"],
    ($a.periodic | group_by(key)[]
     | .[0] as $first
     | [$first.dimensions.datetimeHour[0:16],
        ($names[$first.dimensions.namespaceId] // $first.dimensions.namespaceId),
        ($req[$first | key] // 0),
        (map(.sum.inboundWebsocketMsgCount) | add),
        (map(.sum.outboundWebsocketMsgCount) | add),
        ((map(.sum.activeTime) | add) / 1e4 | round / 100),
        ((map(.sum.cpuTime) | add) / 1e3 | floor)])
  | @tsv' <<<"$out" | column -t -s $'\t'
