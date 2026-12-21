// The Worker end to end, with its D1 database and rate limiter (miniflare).
import { exports } from "cloudflare:workers";
import { describe, expect, it, vi } from "vitest";
import { COOKIE, SCOPE } from "../src/oauth.js";
import { didKey } from "../src/jose.js";
import { LABEL } from "../src/label.js";
import { newKey, now, sign } from "./keys.js";

const REGISTER = "https://clients.narwhal.at/";
let ip = 0;

function fetchAs(url, init = {}, from = `198.51.100.${++ip % 250}`) {
  const headers = new Headers(init.headers);
  headers.set("cf-connecting-ip", from);
  return exports.default.fetch(new Request(url, { redirect: "manual", ...init, headers }));
}

async function register(key, { machine = "Bob's MacBook Pro", os = "macos", from } = {}) {
  const token = await sign(key, { aud: REGISTER, iat: now(), exp: now() + 60, machine, os }, { jwk: key.jwk });
  return fetchAs(REGISTER, { method: "POST", body: token, headers: { "content-type": "application/jwt" } }, from);
}

async function install(options) {
  const key = await newKey();
  const response = await register(key, options);
  expect(response.status).toBe(201);
  const { hostname } = await response.json();
  return { key, hostname, origin: `https://${hostname}` };
}

function authorizationUrl(origin, extra = "") {
  const clientId = encodeURIComponent(`${origin}/oauth-client-metadata.json`);
  return `https://pds.example/oauth/authorize?client_id=${clientId}&request_uri=urn%3Aietf%3Aparams%3Aoauth%3Arequest_uri%3Areq-1${extra}`;
}

async function startUrl({ key, origin }, claims = {}) {
  const token = await sign(key, {
    aud: `${origin}/oauth/start`,
    iat: now(),
    exp: now() + 120,
    authorization_url: authorizationUrl(origin),
    state: "S".repeat(43),
    port: 51234,
    ...claims,
  });
  return `${origin}/oauth/start?request=${token}`;
}

function cookieOf(response) {
  return response.headers.get("set-cookie").split(";")[0];
}

describe("registration", () => {
  it("registers a key and answers its hostname", async () => {
    const key = await newKey();
    const response = await register(key);
    expect(response.status).toBe(201);
    const { hostname, client_id } = await response.json();
    expect(hostname).toMatch(/^client-[a-z2-7]{12}\.narwhal\.at$/);
    // Nothing of the machine or OS is in it.
    expect(hostname).not.toMatch(/bob|macbook|macos/);
    expect(client_id).toBe(`https://${hostname}/oauth-client-metadata.json`);

    // Again with the same key: the same install.
    const again = await register(key, { machine: "Other", os: "linux" });
    expect(again.status).toBe(200);
    expect((await again.json()).hostname).toBe(hostname);
  });

  it("names any machine, in any script, by its metadata alone", async () => {
    const { hostname } = await install({ machine: "我的电脑", os: "windows" });
    expect(hostname).toMatch(/^client-[a-z2-7]{12}\.narwhal\.at$/);
    const metadata = await (await fetchAs(`https://${hostname}/oauth-client-metadata.json`)).json();
    expect(metadata.client_name).toBe("Narwhal · 我的电脑 (Windows)");
  });

  it("refuses a key the request wasn't signed with", async () => {
    const key = await newKey();
    const other = await newKey();
    const token = await sign(other, { aud: REGISTER, iat: now(), exp: now() + 60, os: "linux" }, { jwk: key.jwk });
    expect((await fetchAs(REGISTER, { method: "POST", body: token })).status).toBe(401);
  });

  it("refuses a private key", async () => {
    const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign"]);
    const jwk = await crypto.subtle.exportKey("jwk", pair.privateKey);
    const token = await sign({ privateKey: pair.privateKey }, { aud: REGISTER, iat: now(), exp: now() + 60, os: "linux" }, { jwk });
    expect((await fetchAs(REGISTER, { method: "POST", body: token })).status).toBe(400);
  });

  it.each([
    ["another audience", { aud: "https://clients.example/" }],
    ["an unknown os", { os: "bsd" }],
    ["a long name", { machine: "x".repeat(257) }],
    ["a name that isn't a string", { machine: 7 }],
    ["an expired token", { iat: now() - 1000, exp: now() - 900 }],
  ])("refuses %s", async (_, claims) => {
    const key = await newKey();
    const token = await sign(key, { aud: REGISTER, iat: now(), exp: now() + 60, os: "linux", ...claims }, { jwk: key.jwk });
    const response = await fetchAs(REGISTER, { method: "POST", body: token });
    expect(response.status).toBeGreaterThanOrEqual(400);
    expect(response.status).toBeLessThan(500);
  });

  it("only takes POST at the root", async () => {
    expect((await fetchAs(REGISTER)).status).toBe(405);
    expect((await fetchAs("https://clients.narwhal.at/oauth-client-metadata.json")).status).toBe(404);
  });

  it("limits registrations per address", async () => {
    const statuses = [];
    for (let i = 0; i < 12; i++) statuses.push((await register(await newKey(), { from: "203.0.113.9" })).status);
    expect(statuses.slice(0, 10).every((s) => s === 201)).toBe(true);
    expect(statuses.at(-1)).toBe(429);
  });
});

describe("metadata", () => {
  it("serves the install's client metadata", async () => {
    const { key, hostname, origin } = await install();
    const response = await fetchAs(`${origin}/oauth-client-metadata.json`);
    expect(response.status).toBe(200);
    expect(response.headers.get("cache-control")).toBe("no-store");
    expect(await response.json()).toEqual({
      client_id: `${origin}/oauth-client-metadata.json`,
      client_name: "Narwhal · Bob's MacBook Pro (macOS)",
      client_uri: origin,
      application_type: "web",
      grant_types: ["authorization_code", "refresh_token"],
      response_types: ["code"],
      redirect_uris: [`${origin}/oauth/callback`],
      scope: SCOPE,
      token_endpoint_auth_method: "private_key_jwt",
      token_endpoint_auth_signing_alg: "ES256",
      dpop_bound_access_tokens: true,
      jwks: { keys: [{ kid: didKey(key.jwk), alg: "ES256", use: "sig", ...key.jwk }] },
    });
    expect(hostname.split(".")[0]).toMatch(LABEL);
  });

  it("asks for the same scope as today's server", () => {
    expect(SCOPE).toBe(
      "atproto blob:message/rfc822 space:email.atmos.mailbox?skey=primary" +
        "&collection=email.atmos.message&collection=email.atmos.messageStateRevision" +
        "&collection=email.atmos.messageStateOperation&collection=email.atmos.folderRevision" +
        "&collection=email.atmos.folderOperation&collection=email.atmos.submissionIntent" +
        "&action=read&action=create",
    );
  });

  it.each([
    "https://client-aaaaaaaaaaaa.narwhal.at", // install-shaped, never registered
    "https://bobs-macbook-pro-macos-aaaa.narwhal.at", // the old shape
    "https://clients.narwhal.at",
    "https://mail.narwhal.at",
    "https://narwhal.at",
    "https://a.b.narwhal.at",
    "https://client-abcdabcdabcd.narwhal.at.evil.example",
  ])("is 404 for %s", async (origin) => {
    expect((await fetchAs(`${origin}/oauth-client-metadata.json`)).status).toBe(404);
  });
});

describe("sign-in in the browser", () => {
  it("starts with a cookie and forwards the PDS's answer to loopback", async () => {
    const it = await install();
    const start = await fetchAs(await startUrl(it));
    expect(start.status).toBe(302);
    expect(start.headers.get("location")).toBe(authorizationUrl(it.origin));
    const setCookie = start.headers.get("set-cookie");
    expect(setCookie).toMatch(new RegExp(`^${COOKIE}=[A-Za-z0-9_-]+; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=900$`));

    const iss = encodeURIComponent("https://pds.example");
    const back = await fetchAs(`${it.origin}/oauth/callback?code=c0de&state=${"S".repeat(43)}&iss=${iss}&extra=x`, {
      headers: { cookie: `other=1; ${cookieOf(start)}` },
    });
    expect(back.status).toBe(303);
    expect(back.headers.get("location")).toBe(
      `http://127.0.0.1:51234/callback?code=c0de&state=${"S".repeat(43)}&iss=${iss}`,
    );
    expect(back.headers.get("set-cookie")).toContain("Max-Age=0");
    expect(back.headers.get("referrer-policy")).toBe("no-referrer");
  });

  it("forwards a refusal at the PDS too", async () => {
    const it = await install();
    const start = await fetchAs(await startUrl(it));
    const back = await fetchAs(`${it.origin}/oauth/callback?error=access_denied&state=${"S".repeat(43)}`, {
      headers: { cookie: cookieOf(start) },
    });
    expect(back.status).toBe(303);
    expect(back.headers.get("location")).toBe(`http://127.0.0.1:51234/callback?state=${"S".repeat(43)}&error=access_denied`);
  });

  it("refuses a callback this browser didn't start, naming the machine safely", async () => {
    const it = await install({ machine: '<img src=x onerror="alert(1)">' });
    const response = await fetchAs(`${it.origin}/oauth/callback?code=c&state=${"S".repeat(43)}`);
    expect(response.status).toBe(400);
    expect(response.headers.get("content-type")).toContain("text/html");
    expect(response.headers.get("set-cookie")).toBeNull();
    const html = await response.text();
    expect(html).toContain("didn&#39;t start in this browser");
    expect(html).toContain("&lt;img src=x onerror=&quot;alert(1)&quot;&gt;");
    expect(html).not.toContain("<img");
  });

  it("refuses a callback for another sign-in's state", async () => {
    const it = await install();
    const start = await fetchAs(await startUrl(it));
    const response = await fetchAs(`${it.origin}/oauth/callback?code=c&state=${"T".repeat(43)}`, {
      headers: { cookie: cookieOf(start) },
    });
    expect(response.status).toBe(400);
    expect(response.headers.get("set-cookie")).toBeNull();
  });

  it("refuses a start signed by another install's key", async () => {
    const a = await install();
    const b = await install();
    // b's key, for a's address.
    const response = await fetchAs(await startUrl({ ...b, origin: a.origin }));
    expect(response.status).toBe(401);
    expect(response.headers.get("set-cookie")).toBeNull();
  });

  it("refuses a start meant for another install", async () => {
    const a = await install();
    const b = await install();
    const url = (await startUrl(a)).replace(a.origin, b.origin);
    expect((await fetchAs(url)).status).toBe(401);
  });

  it.each([
    ["no token", {}, (u) => u.replace(/request=.*/, "")],
    ["an expired token", { iat: now() - 1000, exp: now() - 900 }],
    ["a bad state", { state: "short" }],
    ["a low port", { port: 80 }],
    ["a port that isn't a number", { port: "51234" }],
    ["plain http", { authorization_url: "http://pds.example/oauth/authorize" }],
    ["another site", { authorization_url: "https://evil.example/" }],
    ["another client", { authorization_url: authorizationUrl("https://client-abcdabcdabcd.narwhal.at") }],
  ])("refuses a start with %s", async (_, claims, edit = (u) => u) => {
    const it = await install();
    const response = await fetchAs(edit(await startUrl(it, claims)));
    expect(response.status).toBeGreaterThanOrEqual(400);
    expect(response.headers.get("set-cookie")).toBeNull();
    expect(response.headers.get("location")).toBeNull();
  });

  it("refuses an authorization URL with anything added", async () => {
    const it = await install();
    for (const extra of ["&redirect=https://evil.example", "#x"]) {
      const response = await fetchAs(await startUrl(it, { authorization_url: authorizationUrl(it.origin, extra) }));
      expect(response.status).toBe(400);
    }
  });
});

describe("removing an install", () => {
  async function removal({ key, origin }, claims = {}) {
    const token = await sign(key, { aud: `${origin}/installs/self`, htm: "DELETE", iat: now(), exp: now() + 60, ...claims });
    return fetchAs(`${origin}/installs/self`, { method: "DELETE", headers: { authorization: `Bearer ${token}` } });
  }

  it("takes the key out, and never gives the hostname out again", async () => {
    const it = await install();
    expect((await removal(it)).status).toBe(204);
    expect((await fetchAs(`${it.origin}/oauth-client-metadata.json`)).status).toBe(404);
    expect((await fetchAs(await startUrl(it))).status).toBe(404);

    // The same key may register again, as a new client.
    const again = await register(it.key);
    expect(again.status).toBe(201);
    expect((await again.json()).hostname).not.toBe(it.hostname);
  });

  it("needs the install's own signature, for this method", async () => {
    const it = await install();
    const other = await install();
    expect((await removal({ ...other, origin: it.origin })).status).toBe(401);
    expect((await removal(it, { htm: "GET" })).status).toBe(401);
    expect((await fetchAs(`${it.origin}/installs/self`, { method: "DELETE" })).status).toBe(401);
    expect((await fetchAs(`${it.origin}/oauth-client-metadata.json`)).status).toBe(200);
  });
});

describe("logs", () => {
  it("log the ray id and the path, never the query", async () => {
    const lines = [];
    const spy = vi.spyOn(console, "log").mockImplementation((line) => lines.push(line));
    try {
      const where = await install();
      const response = await fetchAs(`${where.origin}/oauth/callback?code=SECRET-CODE&state=x`, {
        headers: { "cf-ray": "8f00000000000001-AMS" },
      });
      expect(response.status).toBe(400);
    } finally {
      spy.mockRestore();
    }
    const last = JSON.parse(lines.at(-1));
    expect(last).toMatchObject({ method: "GET", path: "/oauth/callback", status: 400, ray: "8f00000000000001-AMS" });
    expect(lines.join("\n")).not.toContain("SECRET-CODE");
  });
});
