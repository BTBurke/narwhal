// An install's hostname label and display name (docs/signing-in.md, "The
// hostname"): the label is random; the display name is the machine name and
// OS the app sends.

export const OSES = { linux: "Linux", macos: "macOS", windows: "Windows" };

// Every label the service makes, and the only ones it answers for: opaque, so
// the hostname (in TLS SNI, DNS logs and browser history) says nothing of the
// machine, its OS or who uses it. The machine name is only in `client_name`.
// The prefix keeps every other subdomain of narwhal.at free for us.
export const LABEL = /^client-[a-z2-7]{12}$/;

// RFC 4648 base 32, lower-cased: no look-alike characters.
const BASE32 = "abcdefghijklmnopqrstuvwxyz234567";
// 12 characters, 60 bits: not guessable, so the metadata (with the machine
// name in it) can't be found by trying hostnames.
const SUFFIX_LENGTH = 12;

// The longest machine name the app may send, in UTF-16 units.
export const MACHINE_MAX = 256;
// The longest display name kept, in code points.
const DISPLAY_MAX = 64;

/** Twelve random base-32 characters. */
export function randomSuffix() {
  const bytes = crypto.getRandomValues(new Uint8Array(SUFFIX_LENGTH));
  // 256 is a multiple of 32, so masking keeps every character equally likely.
  return Array.from(bytes, (b) => BASE32[b & 31]).join("");
}

/** The whole label: `client-<suffix>`. */
export function makeLabel(suffix) {
  return `client-${suffix}`;
}

/** The machine name as the user typed it, made safe to show beside a consent
 * or on the PDS's Apps page: no control or format characters (bidi overrides
 * could make it read as something else), whitespace runs as one space, at most
 * 64 characters. */
export function displayName(machine) {
  const plain = machine
    .replace(/\p{Cf}/gu, "")
    .replace(/[\p{Cc}\p{Z}]+/gu, " ")
    .trim();
  return [...plain].slice(0, DISPLAY_MAX).join("").trim();
}

/** `client_name` in the metadata: "Narwhal · Bob's MacBook Pro (macOS)". */
export function clientName(display, os) {
  return display ? `Narwhal · ${display} (${OSES[os]})` : `Narwhal (${OSES[os]})`;
}
