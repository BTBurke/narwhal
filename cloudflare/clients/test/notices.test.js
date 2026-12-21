// Live updates end to end in workerd: the app's socket, the space host's
// webhooks, and the Durable Object between them.
import { runInDurableObject } from "cloudflare:test";
import { env, exports } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { MAX_TOKENS, TOKEN_LIFETIME_MS } from "../src/notices.js";
import { newKey, now, sign } from "./keys.js";

const SPACE = "at:space/did:plc:abcdefghijklmnopqrstuvwx/email.atmos.mailbox/primary";
let counter = 0;

function fetchAs(url, init = {}) {
  return exports.default.fetch(new Request(url, { redirect: "manual", ...init }));
}

async function install() {
  const key = await newKey();
  const aud = "https://clients.narwhal.at/";
  const token = await sign(key, { aud, iat: now(), exp: now() + 60, machine: "Box", os: "linux" }, { jwk: key.jwk });
  const response = await fetchAs(aud, {
    method: "POST",
    body: token,
    headers: { "cf-connecting-ip": `192.0.2.${++counter % 250}` },
  });
  expect(response.status).toBe(201);
  const { hostname } = await response.json();
  return { key, hostname, origin: `https://${hostname}` };
}

function newToken() {
  return `tok_${String(++counter).padStart(4, "0")}_${"x".repeat(40)}`;
}

// A connected socket, with its messages queued for `next`.
async function connect(where, claims = {}) {
  const jwt = await sign(where.key, { aud: `${where.origin}/notices`, htm: "GET", iat: now(), exp: now() + 60, ...claims });
  const response = await fetchAs(`${where.origin}/notices`, {
    headers: { upgrade: "websocket", authorization: `Bearer ${jwt}` },
  });
  if (response.status !== 101) return { status: response.status };
  const ws = response.webSocket;
  ws.accept();
  const queue = [];
  const waiting = [];
  ws.addEventListener("message", (event) => {
    const resolve = waiting.shift();
    if (resolve) resolve(event.data);
    else queue.push(event.data);
  });
  const next = () =>
    queue.length
      ? Promise.resolve(queue.shift())
      : new Promise((resolve, reject) => {
          waiting.push(resolve);
          setTimeout(() => reject(new Error("no message within 2 s")), 2000);
        });
  return { status: 101, ws, next };
}

async function watch(socket, space, token) {
  socket.ws.send(JSON.stringify({ type: "watch", space, token }));
  expect(JSON.parse(await socket.next())).toEqual({ type: "watching", space });
}

function post(where, method, body) {
  return fetchAs(`${where.origin}/xrpc/com.atproto.space.${method}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
}

describe("the app's socket", () => {
  it("needs the install's own signature for GET /notices", async () => {
    const where = await install();
    const other = await install();
    expect((await connect({ ...other, origin: where.origin })).status).toBe(401);
    expect((await connect(where, { htm: "POST" })).status).toBe(401);
    expect((await connect(where, { aud: `${where.origin}/reports` })).status).toBe(401);
    expect((await fetchAs(`${where.origin}/notices`, { headers: { upgrade: "websocket" } })).status).toBe(401);
    const socket = await connect(where);
    expect(socket.status).toBe(101);
    socket.ws.close(1000);
  });

  it("answers ping with pong", async () => {
    const socket = await connect(await install());
    socket.ws.send("ping");
    expect(await socket.next()).toBe("pong");
    socket.ws.close(1000);
  });

  it("refuses a malformed watch", async () => {
    const socket = await connect(await install());
    socket.ws.send(JSON.stringify({ type: "watch", space: "nope", token: "short" }));
    expect(JSON.parse(await socket.next())).toMatchObject({ type: "refused" });
    socket.ws.close(1000);
  });
});

describe("the space host's webhooks", () => {
  it("echo the challenge only for a token this install watches, for its space", async () => {
    const where = await install();
    const socket = await connect(where);
    const token = newToken();
    await watch(socket, SPACE, token);

    const ok = await post(where, "confirmRegistration", { space: SPACE, token, challenge: "c1" });
    expect(ok.status).toBe(200);
    expect(await ok.json()).toEqual({ challenge: "c1" });

    const otherSpace = await post(where, "confirmRegistration", { space: `${SPACE}2`, token, challenge: "c2" });
    expect(otherSpace.status).toBe(400);
    const unknown = await post(where, "confirmRegistration", { space: SPACE, token: newToken(), challenge: "c3" });
    expect(unknown.status).toBe(401);
    expect((await unknown.json()).error).toBe("InvalidToken");
    // Another install's host doesn't know it.
    const elsewhere = await install();
    expect((await post(elsewhere, "confirmRegistration", { space: SPACE, token, challenge: "c4" })).status).toBe(401);
    socket.ws.close(1000);
  });

  it("pass updates to the socket", async () => {
    const where = await install();
    const socket = await connect(where);
    const token = newToken();
    await watch(socket, SPACE, token);

    const update = { $type: "com.atproto.space.defs#repoWrite", spaceRev: "3mabc22" };
    expect((await post(where, "notifySpaceUpdate", { space: SPACE, token, update })).status).toBe(200);
    expect(JSON.parse(await socket.next())).toEqual({ type: "space", space: SPACE, rev: "3mabc22" });

    const deleted = { $type: "com.atproto.space.notifySpaceUpdate#spaceDeleted" };
    expect((await post(where, "notifySpaceUpdate", { space: SPACE, token, update: deleted })).status).toBe(200);
    expect(JSON.parse(await socket.next())).toEqual({ type: "spaceDeleted", space: SPACE });

    const expired = { $type: "com.atproto.space.notifySpaceUpdate#registrationExpired", spaceRev: "3mabc23" };
    expect((await post(where, "notifySpaceUpdate", { space: SPACE, token, update: expired })).status).toBe(200);
    expect(JSON.parse(await socket.next())).toEqual({ type: "registrationExpired", space: SPACE, rev: "3mabc23" });

    // A kind this build doesn't know: accepted, nothing sent.
    const strange = { $type: "com.example.future#thing" };
    expect((await post(where, "notifySpaceUpdate", { space: SPACE, token, update: strange })).status).toBe(200);
    // A write without a revision is malformed.
    const bare = { $type: "com.atproto.space.defs#repoWrite" };
    expect((await post(where, "notifySpaceUpdate", { space: SPACE, token, update: bare })).status).toBe(400);
    socket.ws.close(1000);
  });

  it("refuse an update with nobody listening, and keep the token for the next socket", async () => {
    const where = await install();
    const first = await connect(where);
    const token = newToken();
    await watch(first, SPACE, token);
    first.ws.close(1000);
    // Let the close reach the object.
    await new Promise((resolve) => setTimeout(resolve, 50));

    const update = { $type: "com.atproto.space.defs#repoWrite", spaceRev: "3mabc24" };
    const refused = await post(where, "notifySpaceUpdate", { space: SPACE, token, update });
    expect(refused.status).toBe(401);

    // The token survives: the next socket gets updates without watching again.
    const second = await connect(where);
    expect((await post(where, "notifySpaceUpdate", { space: SPACE, token, update })).status).toBe(200);
    expect(JSON.parse(await second.next())).toEqual({ type: "space", space: SPACE, rev: "3mabc24" });
    second.ws.close(1000);
  });

  it("refuse malformed calls without waking anything", async () => {
    const where = await install();
    expect((await post(where, "notifySpaceUpdate", { space: SPACE, token: "short" })).status).toBe(401);
    expect((await post(where, "notifySpaceUpdate", { space: "nope", token: newToken() })).status).toBe(400);
    const notJson = await fetchAs(`${where.origin}/xrpc/com.atproto.space.notifySpaceUpdate`, {
      method: "POST",
      body: "not json",
    });
    expect(notJson.status).toBe(400);
    expect((await fetchAs(`${where.origin}/xrpc/com.atproto.space.notifySpaceUpdate`)).status).toBe(405);
    // An unregistered install.
    const ghost = { origin: "https://client-aaaaaaaaaaaa.narwhal.at" };
    expect((await post(ghost, "notifySpaceUpdate", { space: SPACE, token: newToken() })).status).toBe(404);
  });
});

describe("the Durable Object's tokens", () => {
  it("expire, and are bounded", async () => {
    const where = await install();
    const socket = await connect(where);
    const tokens = Array.from({ length: MAX_TOKENS + 2 }, newToken);
    for (const token of tokens) await watch(socket, SPACE, token);
    const stub = env.NOTICES.get(env.NOTICES.idFromName(where.hostname));
    await runInDurableObject(stub, async (_instance, state) => {
      const stored = await state.storage.list({ prefix: "token:" });
      expect(stored.size).toBe(MAX_TOKENS);
      // The oldest went first.
      expect(stored.has(`token:${tokens[0]}`)).toBe(false);
      expect(stored.has(`token:${tokens.at(-1)}`)).toBe(true);
      // Age one past its lifetime.
      const key = `token:${tokens.at(-1)}`;
      const entry = stored.get(key);
      await state.storage.put(key, { ...entry, expires: Date.now() - 1 });
    });
    const update = { $type: "com.atproto.space.defs#repoWrite", spaceRev: "3mabc25" };
    expect((await post(where, "notifySpaceUpdate", { space: SPACE, token: tokens.at(-1), update })).status).toBe(401);
    expect(TOKEN_LIFETIME_MS).toBeGreaterThan(60 * 60 * 1000);
    socket.ws.close(1000);
  });
});
