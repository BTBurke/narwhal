// The install key: its public JWK, its did:key, and JWTs it signs (ES256 only).

/** Thrown for anything a client sent that doesn't check out. The message is
 * ours and never quotes the input, so it is safe to answer with. */
export class Refused extends Error {
  constructor(message, status = 400) {
    super(message);
    this.status = status;
  }
}

const B64URL = /^[A-Za-z0-9_-]*$/;

export function b64urlDecode(text) {
  if (typeof text !== "string" || !B64URL.test(text) || text.length % 4 === 1) {
    throw new Refused("bad base64url");
  }
  const padded = text.replace(/-/g, "+").replace(/_/g, "/") + "===".slice((text.length + 3) % 4);
  return Uint8Array.from(atob(padded), (c) => c.charCodeAt(0));
}

export function b64urlEncode(bytes) {
  let binary = "";
  for (const b of bytes) binary += String.fromCharCode(b);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

// Members a public P-256 JWK may carry. Anything else (above all `d`, the
// private scalar) is refused rather than dropped: a client sending its private
// key has a bug we want it to see.
const JWK_MEMBERS = new Set(["kty", "crv", "x", "y", "kid", "alg", "use"]);

/** The public P-256 key in `jwk`, reduced to {kty, crv, x, y}. */
export async function publicJwk(jwk) {
  if (!jwk || typeof jwk !== "object" || Array.isArray(jwk)) throw new Refused("no key");
  for (const member of Object.keys(jwk)) {
    if (!JWK_MEMBERS.has(member)) throw new Refused("the key must be a public P-256 JWK");
  }
  if (jwk.kty !== "EC" || jwk.crv !== "P-256") throw new Refused("the key must be P-256");
  if (jwk.alg !== undefined && jwk.alg !== "ES256") throw new Refused("the key must be for ES256");
  if (b64urlDecode(jwk.x).length !== 32 || b64urlDecode(jwk.y).length !== 32) {
    throw new Refused("the key's coordinates must be 32 bytes");
  }
  const key = { kty: "EC", crv: "P-256", x: jwk.x, y: jwk.y };
  // Importing checks the point is on the curve.
  await verifier(key);
  return key;
}

/** A WebCrypto key for checking signatures by `jwk` (already reduced). */
export async function verifier(jwk) {
  try {
    return await crypto.subtle.importKey("jwk", jwk, { name: "ECDSA", namedCurve: "P-256" }, false, [
      "verify",
    ]);
  } catch {
    throw new Refused("the key is not a valid P-256 point");
  }
}

// --- did:key ----------------------------------------------------------------

const BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
// The multicodec prefix for a P-256 public key (0x1200, as a varint).
const P256_PUB = [0x80, 0x24];

export function base58Encode(bytes) {
  let zeros = 0;
  while (zeros < bytes.length && bytes[zeros] === 0) zeros++;
  let n = 0n;
  for (const b of bytes) n = n * 256n + BigInt(b);
  let out = "";
  while (n > 0n) {
    out = BASE58[Number(n % 58n)] + out;
    n /= 58n;
  }
  return "1".repeat(zeros) + out;
}

export function base58Decode(text) {
  let n = 0n;
  for (const c of text) {
    const digit = BASE58.indexOf(c);
    if (digit < 0) throw new Refused("bad base58");
    n = n * 58n + BigInt(digit);
  }
  const bytes = [];
  while (n > 0n) {
    bytes.unshift(Number(n % 256n));
    n /= 256n;
  }
  let zeros = 0;
  while (zeros < text.length && text[zeros] === "1") zeros++;
  return Uint8Array.from([...new Array(zeros).fill(0), ...bytes]);
}

/** The key's did:key (compressed point). atproto-oauth uses it as the `kid` of
 * the client assertions it signs, so the metadata lists the key under it. */
export function didKey(jwk) {
  const x = b64urlDecode(jwk.x);
  const y = b64urlDecode(jwk.y);
  const point = [y[31] & 1 ? 0x03 : 0x02, ...x];
  return `did:key:z${base58Encode(Uint8Array.from([...P256_PUB, ...point]))}`;
}

// --- JWTs signed by the install key -------------------------------------------

// The most a JWT may be off from our clock either way: the app runs on
// people's computers, whose clocks drift.
export const SKEW = 300;
const MAX_TOKEN = 8192;
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });

function parsePart(part) {
  try {
    const value = JSON.parse(decoder.decode(b64urlDecode(part)));
    if (value && typeof value === "object" && !Array.isArray(value)) return value;
  } catch {
    // fall through
  }
  throw new Refused("bad token");
}

/** The header and payload of compact JWS `token`, unchecked. */
export function decodeJws(token) {
  if (typeof token !== "string" || token.length > MAX_TOKEN) throw new Refused("bad token");
  const parts = token.split(".");
  if (parts.length !== 3) throw new Refused("bad token");
  const header = parsePart(parts[0]);
  if (header.alg !== "ES256") throw new Refused("the token must be ES256");
  if (header.crit !== undefined) throw new Refused("bad token");
  return { header, payload: parsePart(parts[1]), parts };
}

/** Checks the signature of a token from decodeJws, with WebCrypto key `key`. */
export async function checkSignature({ parts }, key) {
  const signature = b64urlDecode(parts[2]);
  // JWS ES256 signatures are r || s, the form WebCrypto takes.
  const ok =
    signature.length === 64 &&
    (await crypto.subtle.verify(
      { name: "ECDSA", hash: "SHA-256" },
      key,
      signature,
      encoder.encode(`${parts[0]}.${parts[1]}`),
    ));
  if (!ok) throw new Refused("bad signature", 401);
}

/** Checks `aud`, `iat` and `exp`: for `audience`, current within SKEW, and
 * living at most `lifetime` seconds. */
export function checkClaims(payload, { audience, lifetime, now = Math.floor(Date.now() / 1000) }) {
  const { aud, iat, exp } = payload;
  if (aud !== audience) throw new Refused("the token is for another address", 401);
  if (!Number.isInteger(iat) || !Number.isInteger(exp)) throw new Refused("the token needs iat and exp", 401);
  if (exp <= iat || exp - iat > lifetime) throw new Refused("the token lives too long", 401);
  if (iat > now + SKEW) throw new Refused("the token is from the future (check the clock)", 401);
  if (exp < now - SKEW) throw new Refused("the token has expired (check the clock)", 401);
}
