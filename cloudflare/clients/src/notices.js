// Live updates (docs/signing-in.md, "Live updates"): one Durable Object per
// install, named by its hostname. It holds the app's websocket, hibernating
// while idle, and the webhook tokens the app registered with the space host,
// in its storage so they outlive hibernation. The Worker in front checks the
// install and routes to it by Host: the app's socket (GET /notices, signed by
// the install key) and the space host's webhooks (confirmRegistration,
// notifySpaceUpdate).
//
// It knows tokens, space ids and revisions: no content, no credentials. A
// space id names its owner's DID. Nothing here logs a token or a space.
//
// The socket's protocol, JSON text frames:
//   app → DO  {"type":"watch","space":S,"token":T}   remember T for S (renews it)
//   DO → app  {"type":"watching","space":S}          the webhook may now be registered
//   DO → app  {"type":"space","space":S,"rev":R}     S is at revision R
//   DO → app  {"type":"spaceDeleted","space":S}      confirm with authorizeSpaceSync
//   DO → app  {"type":"registrationExpired","space":S,"rev":R}  register again
// and the plain text "ping", answered "pong" by the runtime without waking the
// object, which is what keeps NAT routers and Cloudflare's idle timer from
// closing the socket.

import { DurableObject } from "cloudflare:workers";

// How long a token is kept after the app last said it was watching. The
// app says so before every authorizeSpaceSync, and a registration lives at
// most as long as its credential (60 minutes), so this outlasts any live one.
export const TOKEN_LIFETIME_MS = 2 * 60 * 60 * 1000;
// An install watches one space per account; this bounds what one can store.
export const MAX_TOKENS = 16;
export const TOKEN = /^[A-Za-z0-9_-]{32,128}$/;
export const SPACE = /^at:space\/[\x21-\x7e]{1,500}$/;
const REV = /^[A-Za-z0-9._:~-]{1,128}$/;
const CHALLENGE_MAX = 512;

const REPO_WRITE = "com.atproto.space.defs#repoWrite";
const REPO_REMOVED = "com.atproto.space.defs#repoRemoved";
const SPACE_DELETED = "com.atproto.space.notifySpaceUpdate#spaceDeleted";
const REGISTRATION_EXPIRED = "com.atproto.space.notifySpaceUpdate#registrationExpired";

/** An XRPC answer for the space host: {status, body}. */
function xrpc(status, error, message) {
  return { status, body: error ? { error, message } : {} };
}

export class Notices extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    // Answered by the runtime, even while hibernating.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  // The app's socket, already checked by the Worker.
  async fetch(request) {
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
      return new Response("Expected a websocket\n", { status: 426 });
    }
    const { 0: client, 1: server } = new WebSocketPair();
    this.ctx.acceptWebSocket(server);
    return new Response(null, { status: 101, webSocket: client });
  }

  async webSocketMessage(ws, message) {
    if (typeof message !== "string" || message.length > 2048) return;
    let value;
    try {
      value = JSON.parse(message);
    } catch {
      return;
    }
    if (value?.type !== "watch") return;
    const { space, token } = value;
    if (typeof space !== "string" || !SPACE.test(space) || typeof token !== "string" || !TOKEN.test(token)) {
      ws.send(JSON.stringify({ type: "refused", reason: "bad watch" }));
      return;
    }
    await this.remember(token, space);
    ws.send(JSON.stringify({ type: "watching", space }));
  }

  async webSocketClose(ws, code) {
    // Answer the close; the tokens stay for the next connection.
    try {
      ws.close(code === 1005 || code === 1006 ? 1000 : code, "bye");
    } catch {
      // already closed
    }
  }

  async webSocketError() {}

  async remember(token, space) {
    const now = Date.now();
    await this.ctx.storage.put(`token:${token}`, { space, expires: now + TOKEN_LIFETIME_MS, at: now });
    const all = [...(await this.ctx.storage.list({ prefix: "token:" })).entries()];
    const stale = all.filter(([, entry]) => entry.expires <= now).map(([key]) => key);
    const live = all.filter(([, entry]) => entry.expires > now).sort((a, b) => a[1].at - b[1].at);
    while (live.length > MAX_TOKENS) stale.push(live.shift()[0]);
    if (stale.length) await this.ctx.storage.delete(stale);
  }

  // The token's space, if it is ours and current.
  async spaceOf(token) {
    if (typeof token !== "string" || !TOKEN.test(token)) return null;
    const entry = await this.ctx.storage.get(`token:${token}`);
    if (!entry) return null;
    if (entry.expires <= Date.now()) {
      await this.ctx.storage.delete(`token:${token}`);
      return null;
    }
    return entry.space;
  }

  /** confirmRegistration: echo the challenge for a token this install gave for
   * that space. */
  async confirm({ space, token, challenge }) {
    if (typeof space !== "string" || typeof challenge !== "string" || challenge.length > CHALLENGE_MAX) {
      return xrpc(400, "InvalidRequest", "space, token and challenge are required");
    }
    const ours = await this.spaceOf(token);
    if (ours === null) return xrpc(401, "InvalidToken", "unknown notify token");
    if (ours !== space) return xrpc(400, "InvalidRequest", "the token is for another space");
    return { status: 200, body: { challenge } };
  }

  /** notifySpaceUpdate: pass it to the app's socket. Nobody listening is a
   * 401: the app catches up from its cursor when it next connects. */
  async notify({ space, token, update }) {
    const ours = await this.spaceOf(token);
    if (ours === null) return xrpc(401, "InvalidToken", "unknown notify token");
    if (typeof space !== "string" || ours !== space) {
      return xrpc(400, "InvalidRequest", "the token is for another space");
    }
    const kind = update?.$type;
    const rev = typeof update?.spaceRev === "string" && REV.test(update.spaceRev) ? update.spaceRev : null;
    let notice;
    if (kind === SPACE_DELETED) {
      // No revision: the app confirms with authorizeSpaceSync before dropping anything.
      notice = { type: "spaceDeleted", space };
    } else if (kind === REGISTRATION_EXPIRED) {
      notice = { type: "registrationExpired", space, ...(rev ? { rev } : {}) };
    } else if (kind === REPO_WRITE || kind === REPO_REMOVED || rev) {
      if (!rev) return xrpc(400, "InvalidRequest", "the update has no space revision");
      notice = { type: "space", space, rev };
    } else {
      // The union is open: a kind this build doesn't know is accepted and
      // ignored, so the host doesn't count it as a failed delivery.
      return xrpc(200);
    }
    const sockets = this.ctx.getWebSockets();
    if (sockets.length === 0) return xrpc(401, "InvalidToken", "nobody is listening for this token");
    const text = JSON.stringify(notice);
    let sent = 0;
    for (const ws of sockets) {
      try {
        ws.send(text);
        sent++;
      } catch {
        // a socket on its way out
      }
    }
    return sent ? xrpc(200) : xrpc(401, "InvalidToken", "nobody is listening for this token");
  }
}
