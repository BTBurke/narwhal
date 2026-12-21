# shellcheck shell=bash
# Shared by the Cloudflare scripts (site-deploy, release-publish, r2-import):
# credentials from the vault, never `wrangler login`. Source it from the
# repository root, inside `secrets exec`.

# shellcheck disable=SC2034  # used by the scripts that source this
{
r2_bucket=narwhal-releases
site_dir=cloudflare/site
}

cf_login() {
    CLOUDFLARE_API_TOKEN=$(secrets decrypt narwhal/cloudflare-api-token)
    CLOUDFLARE_ACCOUNT_ID=$(secrets decrypt cloudflare/account_id | tr -d '[:space:]')
    export CLOUDFLARE_API_TOKEN CLOUDFLARE_ACCOUNT_ID
    export WRANGLER_SEND_METRICS=false
}

# wrangler, run from the site Worker's directory (its wrangler.jsonc).
wr() { (cd "$site_dir" && wrangler "$@"); }

# Whether KEY exists in the release bucket.
r2_has() { wr r2 object get "$r2_bucket/$1" --remote --pipe >/dev/null 2>&1; }

r2_put() { # KEY FILE
    wr r2 object put "$r2_bucket/$1" --file "$2" --remote >/dev/null \
        || { echo "could not upload $1" >&2; return 1; }
}

# The release files of a version folder, in upload order: packages and sums
# first, release.json (what the app reads) last.
release_files() { # DIR
    local dir=$1 f
    for f in "$dir"/narwhal-*; do [ -f "$f" ] && basename "$f"; done
    for f in SHA256SUMS SHA256SUMS.sig release.json.sig release.json; do
        [ -f "$dir/$f" ] && echo "$f"
    done
}

# Check a signed release folder against the public key built into the app.
verify_release() { # DIR
    local dir=$1 pub=crates/update/release.pub.pem f
    (cd "$dir" && sha256sum --quiet -c SHA256SUMS) || return 1
    for f in release.json SHA256SUMS; do
        openssl dgst -sha256 -verify "$pub" -signature "$dir/$f.sig" "$dir/$f" >/dev/null || return 1
    done
}
