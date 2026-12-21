// POST /reports end to end (D1, R2, rate limiter in miniflare), and the DM.
import { env, exports } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import { b64urlEncode } from "../src/jose.js";
import { dmText, notify, resetSession } from "../src/notify.js";
import { newKey, now, sign } from "./keys.js";

let ip = 0;
function fetchAs(url, init = {}, from = `203.0.113.${++ip % 250}`) {
  const headers = new Headers(init.headers);
  headers.set("cf-connecting-ip", from);
  return exports.default.fetch(new Request(url, { redirect: "manual", ...init, headers }));
}

async function install() {
  const key = await newKey();
  const aud = "https://clients.narwhal.at/";
  const token = await sign(key, { aud, iat: now(), exp: now() + 60, machine: "Box", os: "linux" }, { jwk: key.jwk });
  const response = await fetchAs(aud, { method: "POST", body: token });
  expect(response.status).toBe(201);
  const { hostname } = await response.json();
  return { key, hostname, origin: `https://${hostname}` };
}

let n = 0;
function newId() {
  n++;
  return `0f8fad5b-d9cb-469f-a165-${String(n).padStart(12, "0")}`;
}

function aReport(extra = {}) {
  return {
    report_id: newId(),
    type: "error",
    message: "I moved a message and it came back.",
    did: "did:plc:abcdefghijklmnopqrstuvwx",
    handle: "alice.example.com",
    version: "0.1.0-alpha.3",
    os: "linux",
    arch: "x86_64",
    faults: [{ kind: "write-refused", detail: "HTTP 400", op: null, at: "2026-12-21T10:00:00Z" }],
    log: "ts=... level=info msg=\"sync done\"\n",
    ...extra,
  };
}

async function bodyHash(text) {
  return b64urlEncode(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text))));
}

async function send(where, report, { claims = {}, body, from } = {}) {
  const text = body ?? JSON.stringify(report);
  const token = await sign(where.key, {
    aud: `${where.origin}/reports`,
    htm: "POST",
    bh: await bodyHash(text),
    iat: now(),
    exp: now() + 60,
    ...claims,
  });
  return fetchAs(
    `${where.origin}/reports`,
    { method: "POST", body: text, headers: { authorization: `Bearer ${token}`, "content-type": "application/json" } },
    from,
  );
}

describe("reports", () => {
  it("stores the report in R2 and indexes it, once", async () => {
    const where = await install();
    const report = aReport();
    const response = await send(where, report);
    expect(response.status).toBe(201);
    expect(await response.json()).toEqual({ id: report.report_id });

    const stored = await (await env.REPORTS.get(`${report.report_id}.json`)).json();
    expect(stored).toMatchObject({ ...report, install: where.hostname });
    expect(stored.received_at).toMatch(/^\d{4}-\d\d-\d\dT/);

    const row = await env.DB.prepare("SELECT * FROM reports WHERE report_id = ?").bind(report.report_id).first();
    expect(row).toMatchObject({
      hostname: where.hostname,
      type: "error",
      did: report.did,
      handle: report.handle,
      version: report.version,
      os: "linux",
    });

    // Sent again (the answer was lost): the same id, nothing new.
    const again = await send(where, report);
    expect(again.status).toBe(200);
    expect(await again.json()).toEqual({ id: report.report_id });
    // Another install can't take the id.
    expect((await send(await install(), report)).status).toBe(409);
  });

  it("takes feedback with no log, and signed-out reports with no account", async () => {
    const where = await install();
    const feedback = { report_id: newId(), type: "feedback", message: "A star button, please.", version: "0.1.0" };
    expect((await send(where, feedback)).status).toBe(201);
    const signedOut = aReport({ did: undefined, handle: undefined });
    expect((await send(where, signedOut)).status).toBe(201);
    const row = await env.DB.prepare("SELECT did, handle FROM reports WHERE report_id = ?")
      .bind(signedOut.report_id)
      .first();
    expect(row).toEqual({ did: null, handle: null });
  });

  it("refuses what doesn't check out", async () => {
    const where = await install();
    const other = await install();
    // Signed by another install's key.
    expect((await send({ ...other, origin: where.origin }, aReport())).status).toBe(401);
    // A token for another body, method or address.
    expect((await send(where, aReport(), { claims: { bh: await bodyHash("{}") } })).status).toBe(401);
    expect((await send(where, aReport(), { claims: { htm: "DELETE" } })).status).toBe(401);
    expect((await send(where, aReport(), { claims: { aud: `${where.origin}/installs/self` } })).status).toBe(401);
    // No token.
    expect((await fetchAs(`${where.origin}/reports`, { method: "POST", body: "{}" })).status).toBe(401);
    // Bad fields.
    expect((await send(where, aReport({ report_id: "nope" }))).status).toBe(400);
    expect((await send(where, aReport({ type: "praise" }))).status).toBe(400);
    expect((await send(where, aReport({ handle: "<script>" }))).status).toBe(400);
    expect((await send(where, { report_id: newId(), type: "feedback", message: "  " })).status).toBe(400);
    expect((await send(where, null, { body: "not json" })).status).toBe(400);
    // Too large.
    expect((await send(where, aReport({ log: "x".repeat(1024 * 1024) }))).status).toBe(413);
    // Only POST.
    expect((await fetchAs(`${where.origin}/reports`)).status).toBe(405);
  });

  it("refuses removed installs", async () => {
    const where = await install();
    const token = await sign(where.key, { aud: `${where.origin}/installs/self`, htm: "DELETE", iat: now(), exp: now() + 60 });
    const removed = await fetchAs(`${where.origin}/installs/self`, {
      method: "DELETE",
      headers: { authorization: `Bearer ${token}` },
    });
    expect(removed.status).toBe(204);
    expect((await send(where, aReport())).status).toBe(404);
  });

  it("caps an install at 50 a day", async () => {
    const where = await install();
    const old = Math.floor(Date.now() / 1000) - 3600;
    const insert = env.DB.prepare(
      "INSERT INTO reports (report_id, hostname, type, bytes, received_at) VALUES (?, ?, 'error', 1, ?)",
    );
    await env.DB.batch(Array.from({ length: 50 }, () => insert.bind(newId(), where.hostname, old)));
    expect((await send(where, aReport())).status).toBe(429);
  });

  it("logs the id and size, nothing from the body", async () => {
    const lines = [];
    const spy = vi.spyOn(console, "log").mockImplementation((line) => lines.push(line));
    const where = await install();
    const report = aReport({ message: "SECRET-TEXT", log: "SECRET-LOG\n" });
    try {
      expect((await send(where, report)).status).toBe(201);
    } finally {
      spy.mockRestore();
    }
    const all = lines.join("\n");
    expect(all).toContain(report.report_id);
    expect(all).not.toContain("SECRET");
    expect(all).not.toContain(report.handle);
  });
});

describe("the DM", () => {
  afterEach(() => resetSession());

  const config = {
    NOTIFY_PDS: "https://pds.example",
    NOTIFY_ACCOUNT: "narwhal.at",
    NOTIFY_TO: "did:plc:developer",
    NOTIFY_APP_PASSWORD: "aaaa-bbbb-cccc-dddd",
  };
  const row = {
    report_id: "0f8fad5b-d9cb-469f-a165-70867728950e",
    type: "error",
    handle: "alice.example.com",
    did: "did:plc:alice",
    version: "0.1.0",
    os: "linux",
    fault: "write-refused",
  };

  function fakePds({ expire = null, prefix = "access" } = {}) {
    const calls = [];
    let token = 0;
    const fetcher = async (url, init = {}) => {
      const { pathname, searchParams } = new URL(url);
      const auth = new Headers(init.headers).get("authorization");
      calls.push({ path: pathname, auth, proxy: new Headers(init.headers).get("atproto-proxy"), body: init.body, searchParams });
      if (pathname.endsWith("createSession")) return Response.json({ accessJwt: `${prefix}-${++token}` });
      if (expire && auth === `Bearer ${expire}`) return Response.json({ error: "ExpiredToken" }, { status: 400 });
      if (pathname.endsWith("getConvoForMembers")) return Response.json({ convo: { id: "convo-1" } });
      if (pathname.endsWith("sendMessage")) return Response.json({ id: "m1" });
      return new Response("no", { status: 404 });
    };
    return { calls, fetcher };
  }

  it("says what came in, never the user's text", () => {
    const text = dmText(row);
    expect(text).toBe(
      "Error report from @alice.example.com (Narwhal 0.1.0 on linux)\nFault: write-refused\njust report 0f8fad5b-d9cb-469f-a165-70867728950e",
    );
    expect(dmText({ ...row, type: "feedback", handle: null, did: null, fault: null })).toMatch(
      /^Feedback from someone not signed in/,
    );
  });

  it("logs in once, and sends through the chat proxy", async () => {
    const pds = fakePds();
    expect(await notify(config, row, pds.fetcher)).toBe("sent");
    expect(await notify(config, row, pds.fetcher)).toBe("sent");
    const paths = pds.calls.map((call) => call.path.split("/").at(-1));
    expect(paths).toEqual([
      "com.atproto.server.createSession",
      "chat.bsky.convo.getConvoForMembers",
      "chat.bsky.convo.sendMessage",
      "chat.bsky.convo.getConvoForMembers",
      "chat.bsky.convo.sendMessage",
    ]);
    const send = pds.calls.at(-1);
    expect(send.proxy).toBe("did:web:api.bsky.chat#bsky_chat");
    expect(JSON.parse(send.body)).toEqual({ convoId: "convo-1", message: { text: dmText(row) } });
    expect(pds.calls[1].searchParams.get("members")).toBe("did:plc:developer");
  });

  it("logs in again when the session ran out", async () => {
    const pds = fakePds();
    await notify(config, row, pds.fetcher);
    // The cached token (access-1, from the first server) is refused.
    const expiring = fakePds({ expire: "access-1", prefix: "fresh" });
    expect(await notify(config, row, expiring.fetcher)).toBe("sent");
    expect(expiring.calls.filter((call) => call.path.endsWith("createSession"))).toHaveLength(1);
  });

  it("is skipped without the app password", async () => {
    const pds = fakePds();
    expect(await notify({ ...config, NOTIFY_APP_PASSWORD: undefined }, row, pds.fetcher)).toBe("skipped");
    expect(pds.calls).toHaveLength(0);
  });
});
