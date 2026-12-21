#!/usr/bin/env bash
# Assemble the site Worker's static files into target/site-www
# (cloudflare/site/wrangler.jsonc): the docs (site/dist, built by `just docs`),
# install.sh, robots.txt and the social card. Releases aren't here: they live
# in R2 (scripts/release-publish.sh).
set -euo pipefail
cd "$(dirname "$0")/.."

[ -f site/dist/index.html ] || { echo "site-build: no docs build in site/dist (run just docs)" >&2; exit 1; }
out=target/site-www
rm -rf "$out"
mkdir -p "$out/docs"
cp -R site/dist/. "$out/docs/"
cp scripts/install.sh "$out/install.sh"
cp brand/social/og.png "$out/og.png"
printf 'User-agent: *\nDisallow: /download/\n' > "$out/robots.txt"
echo "site-build: $(find "$out" -type f | wc -l) files in $out"
