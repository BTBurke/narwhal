#!/usr/bin/env bash
# Write and sign what installed apps and install.sh trust about a release:
#
#   scripts/sign-release.sh vX DIR
#
# DIR holds the release's files and SHA256SUMS. This adds
#   release.json       version, minimum version, changelog link if any, and
#                      each platform's file, size and SHA-256 (the app reads it)
#   release.json.sig, SHA256SUMS.sig   ECDSA P-256 over SHA-256, DER
#
# The minimum and changelog come from releases/ (see its README). The private key
# is in the vault (devkit's `secrets`, narwhal/release.key.pem), decrypted for
# the run into a private temporary file that is removed on exit; run under
# `secrets exec` (or after `secrets push HOST`) so it unlocks once.
# crates/update/release.pub.pem is its public half, built into the app and
# copied into install.sh.
#
#   NARWHAL_RELEASE_KEY   a key file to use instead of the vault's
set -euo pipefail

tag=${1:?usage: sign-release.sh vX DIR} dir=$(cd "${2:?usage: sign-release.sh vX DIR}" && pwd)
cd "$(dirname "$0")/.."
version=${tag#v}
pub=crates/update/release.pub.pem
if [ -n "${NARWHAL_RELEASE_KEY:-}" ]; then
    key=$NARWHAL_RELEASE_KEY
    [ -f "$key" ] || { echo "sign-release: no signing key at $key" >&2; exit 1; }
else
    keydir=$(umask 077 && mktemp -d)
    trap 'rm -rf "$keydir"' EXIT
    key=$keydir/release.key.pem
    (umask 077 && secrets decrypt narwhal/release.key.pem > "$key") && [ -s "$key" ] \
        || { echo "sign-release: could not decrypt narwhal/release.key.pem from the vault" >&2; exit 1; }
fi
# The wrong key would publish a release that no installed app accepts.
[ "$(openssl pkey -in "$key" -pubout)" = "$(cat "$pub")" ] \
    || { echo "sign-release: $key is not the key in $pub" >&2; exit 1; }
(cd "$dir" && sha256sum --quiet -c SHA256SUMS)

python3 -I - "$version" "$dir" <<'PY'
import json, pathlib, re, sys

version, folder = sys.argv[1], pathlib.Path(sys.argv[2])
minimum = pathlib.Path("releases/minimum").read_text().strip()
changelogs = [
    line.split()
    for line in pathlib.Path("releases/changelogs").read_text().splitlines()
    if line.strip() and not line.startswith("#")
]
pattern = r"\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?"


def fail(why):
    sys.exit(f"sign-release: {why}")


def order(text):
    """SemVer precedence, as a sort key."""
    core, _, pre = text.partition("-")
    parts = [(0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre.split(".")] if pre else []
    return [int(n) for n in core.split(".")], not pre, parts


for text in (version, minimum):
    if not re.fullmatch(pattern, text):
        fail(f"{text!r} is not a version")
if order(minimum) > order(version):
    fail(f"the minimum, {minimum}, is newer than {version}")
for line in changelogs:
    if len(line) != 2 or not line[1].startswith("https://"):
        fail(f"releases/changelogs: {' '.join(line)!r} is not VERSION https://...")
changelog = dict(changelogs).get(version)

platforms = {
    "linux-x86_64": "tar.gz",
    "macos-arm64": "dmg",
    "windows-x86_64": "zip",
}
sums = {}
for line in (folder / "SHA256SUMS").read_text().splitlines():
    digest, name = line.split(maxsplit=1)
    sums[name.lstrip("*")] = digest
files = {}
for platform, extension in platforms.items():
    name = f"narwhal-{version}-{platform}.{extension}"
    if name not in sums:
        fail(f"SHA256SUMS has no {name}")
    files[platform] = {
        "name": name,
        "size": (folder / name).stat().st_size,
        "sha256": sums[name],
    }
release = {"format": 1, "version": version, "minimum": minimum}
if changelog:
    release["changelog"] = changelog
release["files"] = files
(folder / "release.json").write_text(json.dumps(release, indent=2, ensure_ascii=False) + "\n")
PY

for file in release.json SHA256SUMS; do
    openssl dgst -sha256 -sign "$key" -out "$dir/$file.sig" "$dir/$file"
    openssl dgst -sha256 -verify "$pub" -signature "$dir/$file.sig" "$dir/$file" >/dev/null
done
echo "sign-release: signed $tag" >&2
