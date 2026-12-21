// Telling the developers a report came in (docs/reports.md, "Being told"): a
// Bluesky DM from the project's account (NOTIFY_ACCOUNT, on NOTIFY_PDS) to
// NOTIFY_TO, through the PDS's chat proxy. It logs in with an app password
// that may read and send DMs (the secret NOTIFY_APP_PASSWORD); without the
// secret, nothing is sent.
//
// The DM carries what the index has (type, claimed account, version, OS, the
// first fault's kind, the id), never the user's text or log: those stay in R2.
// Every URL here is configuration, none comes from a request.

const CHAT = "did:web:api.bsky.chat#bsky_chat";
const TIMEOUT = 10_000;

// The session, for as long as this isolate lives: a login per report would
// run into the PDS's limit on logins (30 in 5 minutes).
let session = null;

/** Forget the cached session (tests). */
export function resetSession() {
  session = null;
}

/** The DM's text for `report` (a row of the index, plus the first fault's
 * kind when there is one). */
export function dmText(report) {
  const what = report.type === "feedback" ? "Feedback" : "Error report";
  const who = report.handle ? `@${report.handle}` : report.did ?? "someone not signed in";
  const where = [report.version && `Narwhal ${report.version}`, report.os].filter(Boolean).join(" on ");
  const lines = [`${what} from ${who}${where ? ` (${where})` : ""}`];
  if (report.fault) lines.push(`Fault: ${report.fault}`);
  lines.push(`just report ${report.report_id}`);
  return lines.join("\n");
}

/** Send the DM for `report`. Answers "sent" or "skipped" (no password set),
 * and throws when it couldn't be sent. `fetcher` is for tests. */
export async function notify(env, report, fetcher = fetch) {
  if (!env.NOTIFY_APP_PASSWORD || !env.NOTIFY_PDS || !env.NOTIFY_ACCOUNT || !env.NOTIFY_TO) return "skipped";
  const text = dmText(report);
  // A cached session may have run out: log in again once.
  for (let attempt = 0; attempt < 2; attempt++) {
    const fresh = session === null;
    session ??= await login(env, fetcher);
    try {
      await send(env, session, text, fetcher);
      return "sent";
    } catch (e) {
      session = null;
      if (fresh || !(e instanceof Expired)) throw e;
    }
  }
  throw new Error("notify: the session would not take");
}

class Expired extends Error {}

async function login(env, fetcher) {
  const response = await call(fetcher, `${env.NOTIFY_PDS}/xrpc/com.atproto.server.createSession`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ identifier: env.NOTIFY_ACCOUNT, password: env.NOTIFY_APP_PASSWORD }),
  });
  if (!response.ok) throw new Error(`notify: login refused (${response.status})`);
  const { accessJwt } = await response.json();
  if (typeof accessJwt !== "string") throw new Error("notify: login answered no token");
  return { accessJwt };
}

async function send(env, { accessJwt }, text, fetcher) {
  const headers = { authorization: `Bearer ${accessJwt}`, "atproto-proxy": CHAT };
  const members = new URLSearchParams({ members: env.NOTIFY_TO });
  const convo = await call(fetcher, `${env.NOTIFY_PDS}/xrpc/chat.bsky.convo.getConvoForMembers?${members}`, {
    headers,
  });
  await check(convo, "find the conversation");
  const convoId = (await convo.json())?.convo?.id;
  if (typeof convoId !== "string") throw new Error("notify: no conversation id");
  const sent = await call(fetcher, `${env.NOTIFY_PDS}/xrpc/chat.bsky.convo.sendMessage`, {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ convoId, message: { text } }),
  });
  await check(sent, "send");
}

// The status only, and the XRPC error name, never a body: ours or theirs.
async function check(response, step) {
  if (response.ok) return;
  let name = "";
  try {
    name = (await response.json())?.error ?? "";
  } catch {
    // not JSON
  }
  if (response.status === 401 || name === "ExpiredToken" || name === "InvalidToken") throw new Expired(step);
  throw new Error(`notify: could not ${step} (${response.status}${name ? ` ${String(name).slice(0, 40)}` : ""})`);
}

function call(fetcher, url, init) {
  return fetcher(url, { ...init, signal: AbortSignal.timeout(TIMEOUT) });
}
