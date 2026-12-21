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

sleep 3
fail=0
ok() { echo "site-deploy: $*"; }
bad() { echo "site-deploy: $*" >&2; fail=1; }
if cmp -s <(curl -fsS --max-time 20 "$site/install.sh") scripts/install.sh; then
    ok "$site/install.sh matches scripts/install.sh"
else
    bad "$site/install.sh does NOT match scripts/install.sh"
fi
if [ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 20 "$site/docs/")" = 200 ]; then
    ok "$site/docs/ is served"
else
    bad "$site/docs/ is not served"
fi
if r2_has download/LATEST; then
    want=$(wr r2 object get "$r2_bucket/download/LATEST" --remote --pipe 2>/dev/null | tr -d '[:space:]')
    got=$(curl -fsS --max-time 20 "$site/download/LATEST" | tr -d '[:space:]')
    if [ "$got" = "$want" ]; then ok "$site/download/LATEST is $got"; else bad "$site/download/LATEST says '$got', R2 has '$want'"; fi
fi
exit $fail
