# Releases

What `scripts/sign-release.sh` puts in a release besides its files:

- `minimum`: the oldest version that may still sync. Raise it only when an older version would do
  harm (a change in comail's protocol, or a bug that damages mail): versions below it stop syncing
  and ask to be updated. It takes effect with the next release.
- `changelogs`: the page that says what changed, one `VERSION URL` line per release, `https` only.
  Optional: with a line, the app's update dialog links to it. Commit it before `just release-tag` (the
  release is signed from the tagged commit's `releases/`), since a published release never changes;
  the page itself can change whenever you like.
