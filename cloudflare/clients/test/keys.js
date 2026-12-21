// Install keys and the JWTs the app signs with them, for tests.
import { b64urlEncode } from "../src/jose.js";

const encoder = new TextEncoder();

export async function newKey() {
  const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
  const { kty, crv, x, y } = await crypto.subtle.exportKey("jwk", pair.publicKey);
  return { privateKey: pair.privateKey, jwk: { kty, crv, x, y } };
}

export async function sign(key, payload, header = {}) {
  const head = b64urlEncode(encoder.encode(JSON.stringify({ alg: "ES256", typ: "JWT", ...header })));
  const body = b64urlEncode(encoder.encode(JSON.stringify(payload)));
  const signature = await crypto.subtle.sign(
    { name: "ECDSA", hash: "SHA-256" },
    key.privateKey,
    encoder.encode(`${head}.${body}`),
  );
  return `${head}.${body}.${b64urlEncode(new Uint8Array(signature))}`;
}

export function now() {
  return Math.floor(Date.now() / 1000);
}
