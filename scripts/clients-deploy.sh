#!/usr/bin/env bash
# Deploy the install service Worker (cloudflare/clients) on *.narwhal.at, then
# check what it serves (docs/deploying.md, "The install service").
#
#   scripts/clients-deploy.sh        (`just clients-deploy`, under `secrets exec`)
#
# The first run creates the D1 database and writes its id into wrangler.jsonc
# (commit that). Every run applies new migrations before deploying the code.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/cloudflare.sh
source scripts/lib/cloudflare.sh

dir=cloudflare/clients
config=$dir/wrangler.jsonc
db=narwhal-clients
placeholder=00000000-0000-0000-0000-000000000000
wc() { (cd "$dir" && wrangler "$@"); }
# The id of the D1 database named $db, if there is one.
db_id() { wc d1 list --json | jq -r --arg n "$db" '.[] | select(.name == $n) | .uuid'; }

cf_login

if grep -q "\"database_id\": \"$placeholder\"" "$config"; then
    id=$(db_id)
    if [ -z "$id" ]; then
        wc d1 create "$db" >/dev/null
        id=$(db_id)
    fi
    [ -n "$id" ] || { echo "clients-deploy: could not find or create D1 database $db" >&2; exit 1; }
    sed -i "s/\"database_id\": \"$placeholder\"/\"database_id\": \"$id\"/" "$config"
    echo "clients-deploy: D1 database $db is $id; wrote it into $config (commit it)"
fi

wc d1 migrations apply "$db" --remote

# The reports bucket (docs/reports.md), made once.
reports_bucket=narwhal-reports
if ! wc r2 bucket info "$reports_bucket" >/dev/null 2>&1; then
    wc r2 bucket create "$reports_bucket" >/dev/null
    echo "clients-deploy: created R2 bucket $reports_bucket"
fi
out=$(wc deploy 2>&1) || { echo "$out" >&2; exit 1; }
echo "$out" | grep -E "Uploaded|Deployed|narwhal.at|Current Version" || true

# The app password the report DMs log in with (docs/reports.md, "Being
# told"), when the vault has it; without it, reports are stored but nobody is
# told. Piped, so it is never on a command line.
if password=$(secrets decrypt narwhal/app-password 2>/dev/null) && [ -n "$password" ]; then
    printf '%s' "$password" | wc secret put NOTIFY_APP_PASSWORD >/dev/null
    echo "clients-deploy: set NOTIFY_APP_PASSWORD"
else
    echo "clients-deploy: no narwhal/app-password in the vault; report DMs are off" >&2
fi
unset password

# A new route takes a moment to be served everywhere: check for up to a minute.
# Nothing here registers an install: these are the answers anyone gets.
# 000 when there is no answer (a name not resolving yet, a timeout): a failed
# check to retry, not the end of the script.
status() { # URL [curl args...]
    curl -s -o /dev/null -w '%{http_code}' --max-time 20 "$@" || true
}
check() {
    fail=0
    report=()
    expect() { # WANT DESCRIPTION URL [curl args...]
        local want=$1 what=$2 got
        shift 2
        got=$(status "$@")
        if [ "$got" = "$want" ]; then
            report+=("ok: $what ($got)")
        else
            report+=("FAILED: $what: wanted $want, got $got"); fail=1
        fi
    }
    expect 405 "clients.narwhal.at takes only POST" https://clients.narwhal.at/
    expect 400 "registration refuses a malformed request" -X POST --data 'x.y.z' https://clients.narwhal.at/
    expect 404 "an unregistered install has no metadata" https://linux-aaaa.narwhal.at/oauth-client-metadata.json
    expect 404 "a name that isn't an install's is not found" https://www.narwhal.at/
    expect 404 "an unregistered install has no live updates" -X POST --data '{}' \
        https://client-aaaaaaaaaaaa.narwhal.at/xrpc/com.atproto.space.notifySpaceUpdate
    # The apex is the site Worker's, untouched by this one.
    if cmp -s <(curl -fsS --max-time 20 https://narwhal.at/install.sh 2>/dev/null) scripts/install.sh; then
        report+=("ok: narwhal.at/install.sh is still the site's")
    else
        report+=("FAILED: narwhal.at/install.sh does not match scripts/install.sh"); fail=1
    fi
}
for attempt in $(seq 1 7); do
    check
    [ "$fail" = 0 ] && break
    [ "$attempt" = 7 ] || sleep 10
done
printf '%s\n' "${report[@]}"
[ "$fail" = 0 ] || { echo "clients-deploy: deployed, but the checks failed (DNS, route or bot protection?)" >&2; exit 1; }
