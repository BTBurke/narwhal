// An install's hostname label and display name (docs/signing-in.md, "The
// hostname"), built from the machine name and OS the app sends.

export const OSES = { linux: "Linux", macos: "macOS", windows: "Windows" };

// Every label the service makes, and the only ones it answers for:
// <machine>-<os>-<suffix>, or <os>-<suffix> when nothing of the name is left.
// Any other subdomain of narwhal.at stays free for us.
export const LABEL = /^(?:[a-z0-9]+(?:-[a-z0-9]+)*-)?(?:linux|macos|windows)-[a-z2-7]{4}$/;

// RFC 4648 base 32, lower-cased.
const BASE32 = "abcdefghijklmnopqrstuvwxyz234567";

// The longest machine name the app may send, in UTF-16 units.
export const MACHINE_MAX = 256;
// The longest display name kept, in code points.
const DISPLAY_MAX = 64;

// Latin letters with no decomposition to a base letter.
const SPELLED = { ß: "ss", æ: "ae", ø: "o", œ: "oe", ł: "l", đ: "d", þ: "th" };

/** The machine name as a DNS label part: lower-case letters and digits, other
 * runs as single hyphens, accents dropped ("José" → "jose", "Straße" → "strasse") and apostrophes
 * too ("Bob's" → "bobs"). Empty when nothing survives (a non-Latin name). */
export function cleanMachine(name) {
  return name
    .normalize("NFKD")
    .replace(/\p{M}/gu, "")
    .toLowerCase()
    .replace(/[ßæøœłđþ]/g, (c) => SPELLED[c])
    .replace(/['\u2019\u02bc`]/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** Four random base-32 characters. */
export function randomSuffix() {
  const bytes = crypto.getRandomValues(new Uint8Array(4));
  // 256 is a multiple of 32, so masking keeps every character equally likely.
  return Array.from(bytes, (b) => BASE32[b & 31]).join("");
}

/** The whole label, at most 63 characters (DNS's limit). */
export function makeLabel(machine, os, suffix) {
  const tail = `${os}-${suffix}`;
  const room = 63 - tail.length - 1;
  const name = cleanMachine(machine).slice(0, room).replace(/-+$/, "");
  return name ? `${name}-${tail}` : tail;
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
