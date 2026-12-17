#!/usr/bin/env bash
# Put the built docs site (site/dist) on the alpha VPS, as narwhal.at/docs.
# Run it as `just deploy-docs`, which builds the site first. Caddy's route is
# set up by scripts/deploy-alpha.sh.
set -euo pipefail

cd "$(dirname "$0")/.."
# shellcheck source=scripts/lib/alpha-host.sh
source scripts/lib/alpha-host.sh
need_key
[ -f site/dist/index.html ] || { echo "deploy-docs: no build in site/dist (run \`just docs\`)" >&2; exit 1; }

www=${NARWHAL_WWW_HOST:-narwhal.at}
dest=/usr/local/share/narwhal/www/docs
remote install -d -m 0755 "$dest"
# New files first and old ones deleted last, so a page never names a file that
# isn't there.
rsync -rlz --checksum --delay-updates --delete-after --chmod=D0755,F0644 \
    -e "ssh ${ssh_opts[*]}" site/dist/ "root@$host:$dest/"
# Only a 200 counts: without the /docs route, Caddy redirects to the repository.
status=$(curl -sS --max-time 20 -o /dev/null -w '%{http_code}' "https://$www/docs/") || true
if [ "$status" != 200 ]; then
    echo "deploy-docs: https://$www/docs/ answered ${status:-nothing}, not 200 (is the route there? \`just deploy-alpha --skip-build\`)" >&2
    exit 1
fi
echo "deploy-docs: https://$www/docs/ is served"
