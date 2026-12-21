#!/usr/bin/env bash
# Deploy the site Worker (cloudflare/site) with the static files from
# target/site-www (scripts/site-build.sh), then check what it serves.
#
#   scripts/site-deploy.sh        (`just site-deploy`, under `secrets exec`)
#
# Creates the release bucket on first use. The check fetches install.sh,
# a docs page and download/LATEST from the deployed Worker: from narwhal.at once
# the route is there, else from its workers.dev address.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/cloudflare.sh
source scripts/lib/cloudflare.sh

[ -f target/site-www/docs/index.html ] && [ -f target/site-www/install.sh ] \
    || { echo "site-deploy: no site in target/site-www (run just site-build)" >&2; exit 1; }
cf_login

wr r2 bucket info "$r2_bucket" >/dev/null 2>&1 || wr r2 bucket create "$r2_bucket"

out=$(wr deploy 2>&1) || { echo "$out" >&2; exit 1; }
echo "$out" | grep -E "Uploaded|Deployed|https://|Current Version" || true
site=${NARWHAL_SITE_URL:-}
if [ -z "$site" ]; then
    if grep -q '"pattern": *"narwhal.at/\*"' "$site_dir/wrangler.jsonc"; then
        site=https://narwhal.at
    else
        site=$(echo "$out" | grep -oE 'https://[a-z0-9.-]+\.workers\.dev' | head -1)
    fi
fi
[ -n "$site" ] || { echo "site-deploy: deployed, but found no address to check" >&2; exit 1; }

# A new version takes a moment to be served everywhere (the first deploy's
# workers.dev address longest): check until it all passes, for up to a minute.
check() {
    fail=0
    report=()
    if cmp -s <(curl -fsS --max-time 20 "$site/install.sh" 2>/dev/null) scripts/install.sh; then
        report+=("ok: $site/install.sh matches scripts/install.sh")
    else
        report+=("FAILED: $site/install.sh does not match scripts/install.sh"); fail=1
    fi
    if [ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 20 "$site/docs/")" = 200 ]; then
        report+=("ok: $site/docs/ is served")
    else
        report+=("FAILED: $site/docs/ is not served"); fail=1
    fi
    if [ -n "$want_latest" ]; then
        got=$(curl -fsS --max-time 20 "$site/download/LATEST" 2>/dev/null | tr -d '[:space:]')
        if [ "$got" = "$want_latest" ]; then
            report+=("ok: $site/download/LATEST is $got")
        else
            report+=("FAILED: $site/download/LATEST says '$got', R2 has '$want_latest'"); fail=1
        fi
    fi
}
want_latest=""
if r2_has download/LATEST; then
    want_latest=$(wr r2 object get "$r2_bucket/download/LATEST" --remote --pipe 2>/dev/null | tr -d '[:space:]')
fi
for _ in $(seq 1 12); do
    check
    [ $fail = 0 ] && break
    sleep 5
done
printf 'site-deploy: %s\n' "${report[@]}"
exit "$fail"
