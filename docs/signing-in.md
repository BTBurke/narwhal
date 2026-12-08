# Signing in

Status: design, not built. Spaces and the groups spec it borrows from are both in beta, so details
below may change with them.

The goal: with a comail account, open the app and your mail shows up, and you never sign in again
on that machine unless you sign out or revoke it. A local mail client that asks for a password every
couple of weeks is broken.

## Why the app needs a server

atproto OAuth has two kinds of client ([spec](https://atproto.com/specs/oauth)):

| | Public client | Confidential client |
|---|---|---|
| Proves who it is | doesn't | signs a JWT with a key listed in its client metadata |
| Refresh token | at most 2 weeks | at most 180 days, replaced at every refresh |
| Whole session | at most 2 weeks | may be unlimited |

A desktop app on its own is a public client: a signing key shipped in the binary can be pulled out
of it. So on its own the app signs in again every two weeks, however often it's used. The spec's
answer for native apps is to pair them with a backend that holds the key, the two together forming
one confidential client.

Every token is also bound to the session's DPoP key and must not be shared between machines.
Whoever holds the session makes the requests with it. The server can't keep the session and hand
its access tokens to the app.

## The shape

```
 app ──(1) atproto OAuth, app as public loopback client──▶ our server ──(2) atproto OAuth, confidential──▶ user's PDS
  │                                                         │
  │◀───────── delegation token (single use, 60 s) ──────────┤
  │                                                         │◀── space webhooks (notifySpaceUpdate)
  └──(3) authorizeSpaceSync + reads, with the app's own key ──▶ space host / repo host
```

One server-side state per user (a Durable Object, or a row on a VPS; see [Hosting](#hosting)):

- holds the user's OAuth session with their PDS (one per device, see below), and refreshes it before
  it lapses, on a timer, whether or not the app is running;
- registers for the space's webhooks and receives them while the app is closed;
- makes every write (moves, deletes, folder events, settings), since space writes go through the
  user's PDS with OAuth only;
- hands the app delegation tokens so it reads the space directly (below);
- later: push notifications, the Stalwart app-password bridge, edge caching, the image proxy
  ([Hosting](#hosting) on why these matter).

Trust: mail written through the server passes through it. That's accepted: the app itself sees all
mail anyway. What it does change is the cost of a breach (every user's tokens in one place, not one
laptop), so the server is built to be hardened, and keeps tokens only as hashes where it can.

## Two OAuth flows

The pattern comes from the [Atmosphere groups spec](https://www.atmospheregroups.org/spec)
("Writing as the Group Account") and its reference host
([bluesky-social/group-host](https://github.com/bluesky-social/group-host), Rust,
`docs/design/signing-in.md`), where a group host stands between apps and a group account in the same
way.

### 1. App → our server

Our server is an atproto-profile OAuth authorization server: pushed authorization requests, PKCE,
DPoP-bound tokens, nonces. The app signs in to it as a public native client with a loopback
redirect (`http://127.0.0.1:<port>/callback`). Its DPoP key lives in the OS keyring.

So the app talks to our server the way any atproto app talks to a PDS, with the same OAuth client
code. The server answers the XRPC methods the app needs under their usual names
(`com.atproto.space.getDelegationToken`, `com.atproto.repo.applyWrites`, ...), which keeps the app's
code free of our server's details.

Our server sets its own grant lifetimes. Devices are listed and can be revoked, so a long idle
lapse (6-12 months unrefreshed) is reasonable. That is what makes "never sign in again" true, not
the PDS's limits.

### 2. Our server → user's PDS

Our server is a confidential client of the user's PDS (`private_key_jwt`, ES256, keys in its
published metadata, rotated). It asks for the scopes the app needs: `atproto` plus `space:` scopes
for the mail and settings spaces. Unlike the group host, which asks for identity only and keeps
nothing, it keeps this session; that is the reason the server exists.

One upstream session per device, all kept in the user's state. Revoking a device ends its session at
the PDS too, and the PDS's list of sessions matches the user's devices.

### The combined sign-in

1. The app pushes an authorization request to our server (PKCE challenge, DPoP proof, loopback
   redirect URI, the user's handle as `login_hint`).
2. The app opens our authorization URL in the system browser. Our server sets a cookie in that
   browser naming a secret the request carries, then pushes its own request to the user's PDS and
   redirects the browser there.
3. The user approves at their PDS. The PDS redirects the browser back to our server, which
   exchanges the code (client assertion + its own DPoP key for this device's session).
4. Our server checks the cookie matches the request, then redirects the browser to the app's
   loopback URI with its own one-time code.
5. The app redeems that code with its PKCE verifier and DPoP proof, and gets tokens for our server.

### Phishing a sign-in link

The attack: someone starts a sign-in on their own copy of the app and sends the victim the
authorization URL ("re-authorize your mail"). The victim sees a real consent page for our real app.

Three things stop it:

- **The cookie** (from the group host: "a sign-in is answered only in the browser that started it").
  The victim's browser didn't start the request, so it has no cookie and step 4 refuses.
- **Loopback only.** Our server accepts only our own client and only loopback redirect URIs. Even
  past the cookie, the code would go to `127.0.0.1` on the victim's machine, where the attacker's
  app isn't listening.
- **PKCE.** The code is useless without the verifier, which stays with whichever app started the
  sign-in.

Accepting only our own client matters: if any client id were allowed, an attacker could register a
web redirect and collect codes.

Our server also fetches client metadata, DID documents and PDS endpoints only at public addresses,
so a crafted handle or client id can't point it into its own network.

## Reading a space

Spaces ([proposal 0016](https://github.com/bluesky-social/proposals/blob/main/0016-permissioned-data/README.md))
don't take ordinary service-auth tokens for client reads. They have their own:

1. With an OAuth session holding a `space:` read scope, `com.atproto.space.getDelegationToken` on the
   user's PDS returns a delegation token: single use, valid 60 seconds.
2. Whoever holds it calls `com.atproto.space.authorizeSpaceSync` on the space host with a P-256
   `did:key` it generated (`credentialKey`). No OAuth session is needed for this call.
3. The space host returns a space credential: a JWT, 10 minutes by default (60 at most), bound to that
   key. Every request is signed with it (HTTP Message Signatures, `Authorization:
   Atproto-Space-Credential ...`).
4. Reads (`getRepo` for the STAR snapshot, `listRepoOps` from a revision, `getRecord`, blobs) go to
   the repo host with the credential.

So the app asks our server for a delegation token (step 1, which needs the session), then does
steps 2-4 itself with its own key. Neither the key nor the mail reaches our server, and the big
transfers (the first snapshot, attachments) come straight from the repo host.

## Live updates

comail only writes the mail records (RFC 5322 blob, pointer record, then move/delete/folder events)
into the space. Everything after that is the standard spaces protocol, and spaces have no firehose
or websocket. A reader registers a webhook in `authorizeSpaceSync` (`notify`: endpoint and token),
and the space host calls `notifySpaceUpdate` on it.

A desktop app that is often closed and behind NAT can't receive those, so our server does: it makes
its own `authorizeSpaceSync` call to register, separate from the app's read credentials. On a
notification it tells a connected app over its websocket (or, later, sends a push).

## Hosting

The deciding question is what else the server does.

**Only sign-in, delegation tokens, writes and webhooks.** Location barely matters: each is a small
request, and the bulk of reading goes straight to the repo host. This could be Rust (reusing the
group host's OAuth server and DPoP code) on one or more small VPSes, with SQLite.

**Also caching for speed.** The client's goal is to feel fast, and an edge server close to the user
can cache things: remote images (fetched from the edge, kept longer than the local cache; see
2ec5d29), the latest projection of a mailbox for a fast first paint on a new machine, sender avatars
and the like. Then Cloudflare is the better fit: a Durable Object per user, its WebSocket hibernation
API so it sleeps while the app is connected but idle, alarms for the token refresh, and requests
(webhooks, app calls) waking it. Cost stays low because it is asleep nearly all the time.

Leaning towards Cloudflare for that reason, decided once we know what is worth caching.

## Open questions

- **Wasm:** the group host's crates (`atproto`, `atproto-client`, `atproto-server`, from the
  `knotless.dev` registry, MIT/Apache) would give us the OAuth server and DPoP checks. Do they build
  for wasm32 (a Rust Worker)? The host itself runs on tokio, rusqlite and reqwest. The alternative
  on Workers is TypeScript with Bluesky's `@atproto/oauth-provider`, which the group host's checks
  follow.
- **App side:** can the desktop app use `atproto-client` for OAuth against our server and the spaces
  read flow?
- **Space policy:** does the mail space check which app reads it (client attestation)? If so, our
  server, holding the client key, signs a one-time attestation for the app alongside the delegation
  token.
- **The Stalwart bridge:** the planned endpoint that turns an atproto session into a Stalwart app
  password fits here as one more method on our server.
- **Spaces are in beta.** The proposal's method names and fields above were read from its text on
  2026-12-08 and may move.
