import { describe, expect, it } from "vitest";
import { Refused, base58Decode, base58Encode, b64urlDecode, checkClaims, didKey, publicJwk } from "../src/jose.js";
import { newKey } from "./keys.js";

describe("did:key", () => {
  // atproto-identity's own P-256 example.
  const known = "did:key:zDnaeXduWbJ1b1Kgjf3uCdCpMDF1LEDizUiyxAxGwerou3Nh2";

  it("round-trips base58btc", () => {
    const bytes = base58Decode(known.slice("did:key:z".length));
    expect(bytes.slice(0, 2)).toEqual(Uint8Array.from([0x80, 0x24]));
    expect(bytes).toHaveLength(35);
    expect(`did:key:z${base58Encode(bytes)}`).toBe(known);
  });

  it("is the compressed point of the JWK", async () => {
    for (let i = 0; i < 8; i++) {
      const { jwk } = await newKey();
      const key = didKey(jwk);
      expect(key).toMatch(/^did:key:zDn/);
      const bytes = base58Decode(key.slice("did:key:z".length));
      const y = b64urlDecode(jwk.y);
      expect(bytes[2]).toBe(y[31] & 1 ? 3 : 2);
      expect(bytes.slice(3)).toEqual(b64urlDecode(jwk.x));
    }
  });
});

describe("publicJwk", () => {
  it("keeps only the public members", async () => {
    const { jwk } = await newKey();
    expect(await publicJwk({ ...jwk, kid: "x", alg: "ES256", use: "sig" })).toEqual(jwk);
  });

  it("refuses a private key", async () => {
    const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign"]);
    const priv = await crypto.subtle.exportKey("jwk", pair.privateKey);
    await expect(publicJwk(priv)).rejects.toBeInstanceOf(Refused);
  });

  it("refuses other curves and points off the curve", async () => {
    const { jwk } = await newKey();
    await expect(publicJwk({ ...jwk, crv: "P-384" })).rejects.toThrow("P-256");
    await expect(publicJwk({ ...jwk, alg: "ES256K" })).rejects.toThrow("ES256");
    const y = b64urlDecode(jwk.y);
    y[31] ^= 1;
    const bad = btoa(String.fromCharCode(...y)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
    await expect(publicJwk({ ...jwk, y: bad })).rejects.toThrow("not a valid P-256 point");
    await expect(publicJwk({ ...jwk, x: "AAAA" })).rejects.toThrow("32 bytes");
    await expect(publicJwk(null)).rejects.toThrow("no key");
  });
});

describe("checkClaims", () => {
  const now = 1_800_000_000;
  const ok = { aud: "https://a/", iat: now, exp: now + 60 };
  const check = (payload) => () => checkClaims(payload, { audience: "https://a/", lifetime: 600, now });

  it("accepts a current token, and clocks off by a few minutes", () => {
    expect(check(ok)).not.toThrow();
    expect(check({ ...ok, iat: now + 290, exp: now + 350 })).not.toThrow();
    expect(check({ ...ok, iat: now - 400, exp: now - 290 })).not.toThrow();
  });

  it.each([
    ["another audience", { ...ok, aud: "https://b/" }],
    ["no exp", { aud: ok.aud, iat: now }],
    ["too long a life", { ...ok, exp: now + 601 }],
    ["exp before iat", { ...ok, exp: now - 1 }],
    ["from the future", { ...ok, iat: now + 301, exp: now + 400 }],
    ["expired", { ...ok, iat: now - 500, exp: now - 301 }],
  ])("refuses %s", (_, payload) => {
    expect(check(payload)).toThrow(Refused);
  });
});
