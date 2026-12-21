// The install service (docs/signing-in.md, "The install service"): each
// Narwhal install is its own confidential OAuth client, named by a hostname
// under narwhal.at. This Worker, on *.narwhal.at, registers installs (at
// clients.narwhal.at), serves each one's client metadata by Host, and runs the
// browser half of its sign-in: /oauth/start sets a cookie, /oauth/callback
// checks it and forwards the code to the app's loopback port.
//
// It holds per install only the hostname, the public key, the machine name and
// OS, and when it registered: no DIDs, no tokens, no mail. It fetches nothing a
// request names. It logs method, path, status, time and Cloudflare's ray id
// (the request id Cloudflare assigns, which the app logs too, so a report can
// be matched with this line), never query strings (codes), other headers or
// bodies.
//
// The default export is the only export: workerd takes every named export of
// the main module for an entrypoint and won't start with any other kind.

import { LABEL, MACHINE_MAX, OSES, clientName, displayName, makeLabel, randomSuffix } from "./label.js";
import { Refused, b64urlDecode, b64urlEncode, checkClaims, checkSignature, decodeJws, didKey, publicJwk, verifier } from "./jose.js";
import { COOKIE, SCOPE, authorizationUrl } from "./oauth.js";
import { page } from "./page.js";

// How long a sign-in may take in the browser (logging in at the PDS, maybe
// with a second factor), from /oauth/start to /oauth/callback.
const COOKIE_LIFETIME = 900;
// The longest a signed request may live (iat to exp).
const TOKEN_LIFETIME = 600;
const MAX_BODY = 8192;
// The parameters an authorization response may carry (RFC 6749 4.1.2, 9207).
const CALLBACK_PARAMS = ["code", "state", "iss", "error", "error_description", "error_uri"];

export default {
  async fetch(request, env) {
    const started = Date.now();
    const path = new URL(request.url).pathname;
    // Cloudflare's id for this request: not user data. Bounded, since in
    // tests (and in theory) the header is whatever the client sent.
    const ray = (request.headers.get("cf-ray") ?? "").slice(0, 64) || undefined;
    let response;
    try {
      response = await route(request, env);
    } catch (e) {
      if (e instanceof Refused) {
        response = text(`${e.message}\n`, e.status);
      } else {
        // The name only: a message could quote something a client sent.
        console.error(JSON.stringify({ error: e?.name ?? "Error", method: request.method, path, ray }));
        response = text("Internal error\n", 500);
      }
    }
    console.log(
      JSON.stringify({ method: request.method, path, status: response.status, ms: Date.now() - started, ray }),
    );
    return response;
  },
};

async function route(request, env) {
  const url = new URL(request.url);
  const host = url.hostname.toLowerCase();
  if (host === env.REGISTRATION_HOST) return registration(request, env, url);

  const suffix = `.${env.INSTALL_DOMAIN}`;
  const label = host.endsWith(suffix) ? host.slice(0, -suffix.length) : "";
  if (!LABEL.test(label)) return text("Not found\n", 404);

  switch (url.pathname) {
    case "/":
      // client_uri: the consent page may link here.
      return new Response(null, { status: 302, headers: { location: `https://${env.INSTALL_DOMAIN}/`, ...NO_STORE } });
    case "/oauth-client-metadata.json":
      if (!allow(request, "GET", "HEAD")) return methodNotAllowed("GET, HEAD");
      return metadata(env, host);
    case "/oauth/start":
      if (!allow(request, "GET")) return methodNotAllowed("GET");
      return browser(() => start(request, env, url, host));
    case "/oauth/callback":
      if (!allow(request, "GET")) return methodNotAllowed("GET");
      return browser(() => callback(request, env, url, host));
    case "/installs/self":
      if (!allow(request, "DELETE")) return methodNotAllowed("DELETE");
      return remove(request, env, host);
    default:
      return text("Not found\n", 404);
  }
}

// --- Registration -------------------------------------------------------------

// POST https://clients.narwhal.at/ with a JWT signed by the new install key,
// the public key in its header (`jwk`) and {aud, iat, exp, machine, os} in its
// payload. Answers {hostname, client_id}: 201 for a new install, 200 when this
// key is already registered (the app lost the answer and asked again).
async function registration(request, env, url) {
  if (url.pathname !== "/") return text("Not found\n", 404);
  if (!allow(request, "POST")) return methodNotAllowed("POST");

  const ip = request.headers.get("cf-connecting-ip") ?? "";
  const { success } = await env.REGISTER_LIMIT.limit({ key: ip });
  if (!success) return text("Too many registrations from here; try again in a minute\n", 429, { "retry-after": "60" });

  const jws = decodeJws((await body(request)).trim());
  const jwk = await publicJwk(jws.header.jwk);
  await checkSignature(jws, await verifier(jwk));
  checkClaims(jws.payload, { audience: `https://${env.REGISTRATION_HOST}/`, lifetime: TOKEN_LIFETIME });

  const { machine = "", os } = jws.payload;
  if (typeof machine !== "string" || machine.length > MACHINE_MAX) throw new Refused("bad machine name");
  if (typeof os !== "string" || !Object.hasOwn(OSES, os)) throw new Refused("os must be linux, macos or windows");

  const kid = didKey(jwk);
  const registered = () =>
    env.DB.prepare("SELECT hostname FROM installs WHERE kid = ? AND removed_at IS NULL").bind(kid).first("hostname");

  let hostname = await registered();
  if (hostname) return json(answer(hostname), 200);

  // A hostname is never given out twice, even after its install is removed:
  // the PDS may remember consent for a client id.
  for (let attempt = 0; attempt < 5; attempt++) {
    hostname = `${makeLabel(randomSuffix())}.${env.INSTALL_DOMAIN}`;
    const { meta } = await env.DB.prepare(
      `INSERT INTO installs (hostname, kid, jwk, machine, os, created_at)
       VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING`,
    )
      .bind(hostname, kid, JSON.stringify(jwk), displayName(machine), os, Math.floor(Date.now() / 1000))
      .run();
    if (meta.changes === 1) return json(answer(hostname), 201);
    // Taken: the hostname, or this key by a registration racing ours.
    const raced = await registered();
    if (raced) return json(answer(raced), 200);
  }
  throw new Error("no free hostname");
}

function answer(hostname) {
  return { hostname, client_id: `https://${hostname}/oauth-client-metadata.json` };
}

// --- An install's own routes ---------------------------------------------------

async function find(env, host) {
  return env.DB.prepare("SELECT hostname, kid, jwk, machine, os FROM installs WHERE hostname = ? AND removed_at IS NULL")
    .bind(host)
    .first();
}

async function metadata(env, host) {
  const install = await find(env, host);
  if (!install) return text("Not found\n", 404);
  const origin = `https://${host}`;
  return json(
    {
      client_id: `${origin}/oauth-client-metadata.json`,
      client_name: clientName(install.machine, install.os),
      client_uri: origin,
      application_type: "web",
      grant_types: ["authorization_code", "refresh_token"],
      response_types: ["code"],
      redirect_uris: [`${origin}/oauth/callback`],
      scope: SCOPE,
      token_endpoint_auth_method: "private_key_jwt",
      token_endpoint_auth_signing_alg: "ES256",
      dpop_bound_access_tokens: true,
      jwks: { keys: [{ kid: install.kid, alg: "ES256", use: "sig", ...JSON.parse(install.jwk) }] },
    },
    200,
  );
}

// A JWT signed by this install's key, checked for `audience`.
async function signed(install, token, audience) {
  const jws = decodeJws(token);
  if (jws.header.kid !== undefined && jws.header.kid !== install.kid) throw new Refused("signed by another key", 401);
  await checkSignature(jws, await verifier(JSON.parse(install.jwk)));
  checkClaims(jws.payload, { audience, lifetime: TOKEN_LIFETIME });
  return jws.payload;
}

// GET /oauth/start?request=<JWT signed by the install key> with
// {aud: "https://<host>/oauth/start", iat, exp, authorization_url, state, port}.
// The JWT is what keeps this from being an open redirect, and its short life
// what keeps a sent link from being useful for long.
async function start(request, env, url, host) {
  const install = await find(env, host);
  if (!install) throw new Refused("This computer isn't registered with Narwhal any more.", 404);
  const claims = await signed(install, url.searchParams.get("request") ?? "", `https://${host}/oauth/start`);

  const { state, port } = claims;
  if (typeof state !== "string" || !/^[A-Za-z0-9_-]{16,128}$/.test(state)) throw new Refused("bad state");
  if (!Number.isInteger(port) || port < 1024 || port > 65535) throw new Refused("bad port");
  const target = authorizationUrl(claims.authorization_url, `https://${host}/oauth-client-metadata.json`);

  const cookie = b64urlEncode(new TextEncoder().encode(JSON.stringify({ state, port })));
  return new Response(null, {
    status: 302,
    headers: {
      location: target,
      "set-cookie": `${COOKIE}=${cookie}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=${COOKIE_LIFETIME}`,
      ...NO_STORE,
    },
  });
}

// GET /oauth/callback?code&state&iss (or error&state&iss): the PDS's redirect.
// Forwarded to the app's loopback port only if this browser began this sign-in.
async function callback(request, env, url, host) {
  const install = await find(env, host);
  if (!install) throw new Refused("This computer isn't registered with Narwhal any more.", 404);

  const began = readCookie(request);
  const params = url.searchParams;
  if (!began || began.state !== params.get("state")) {
    // Left in place: a stray link must not cancel a sign-in this browser began.
    throw new Refused(
      `This sign-in didn't start in this browser. If you're signing in to Narwhal on ${install.machine || "this computer"}, go back to the app and start again. If someone sent you this link, close this page.`,
      400,
    );
  }
  if (!params.has("code") && !params.has("error")) throw new Refused("The sign-in came back without an answer.");

  const forward = new URLSearchParams();
  for (const name of CALLBACK_PARAMS) {
    if (params.has(name)) forward.set(name, params.get(name));
  }
  return new Response(null, {
    status: 303,
    headers: {
      location: `http://127.0.0.1:${began.port}/callback?${forward}`,
      "set-cookie": `${COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0`,
      ...NO_STORE,
    },
  });
}

function readCookie(request) {
  for (const part of (request.headers.get("cookie") ?? "").split(";")) {
    const [name, ...rest] = part.trim().split("=");
    if (name !== COOKIE) continue;
    try {
      const { state, port } = JSON.parse(new TextDecoder().decode(b64urlDecode(rest.join("="))));
      if (typeof state === "string" && Number.isInteger(port)) return { state, port };
    } catch {
      return null;
    }
  }
  return null;
}

// DELETE /installs/self with `Authorization: Bearer <JWT>` signed by the
// install key, {aud: "https://<host>/installs/self", htm: "DELETE", iat, exp}.
// The key leaves the metadata, so every session it holds ends at every PDS
// within their metadata cache (10 minutes). The hostname stays taken.
async function remove(request, env, host) {
  const install = await find(env, host);
  if (!install) return text("Not found\n", 404);
  const auth = request.headers.get("authorization") ?? "";
  if (!auth.startsWith("Bearer ")) throw new Refused("signed request required", 401);
  const claims = await signed(install, auth.slice("Bearer ".length), `https://${host}/installs/self`);
  if (claims.htm !== "DELETE") throw new Refused("the token is for another method", 401);
  await env.DB.prepare("UPDATE installs SET kid = NULL, jwk = NULL, removed_at = ? WHERE hostname = ? AND removed_at IS NULL")
    .bind(Math.floor(Date.now() / 1000), host)
    .run();
  return new Response(null, { status: 204, headers: NO_STORE });
}

// --- Responses ---------------------------------------------------------------

const NO_STORE = {
  "cache-control": "no-store",
  "referrer-policy": "no-referrer",
  "x-content-type-options": "nosniff",
};

// Routes a person's browser lands on: a refusal is a page, not plain text.
async function browser(handler) {
  try {
    return await handler();
  } catch (e) {
    if (!(e instanceof Refused)) throw e;
    return page(e.message, e.status);
  }
}

function allow(request, ...methods) {
  return methods.includes(request.method);
}

function methodNotAllowed(allowed) {
  return text("Method not allowed\n", 405, { allow: allowed });
}

function text(body, status, headers = {}) {
  return new Response(body, { status, headers: { "content-type": "text/plain; charset=utf-8", ...NO_STORE, ...headers } });
}

function json(value, status) {
  return new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json", ...NO_STORE },
  });
}

async function body(request) {
  if (Number(request.headers.get("content-length") ?? 0) > MAX_BODY) throw new Refused("too large", 413);
  const bytes = await request.arrayBuffer();
  if (bytes.byteLength > MAX_BODY) throw new Refused("too large", 413);
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    throw new Refused("bad token");
  }
}
