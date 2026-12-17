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

The server is a small Rust service on a VPS ([Hosting](#hosting)). For each user it:

- holds the user's OAuth session with their PDS (one per device, see below), and keeps it fresh
  whether or not the app is running;
- registers for the space's webhooks and passes them on to the user's connected devices;
- makes every write (moves, deletes, folder events, settings), since space writes go through the
  user's PDS with OAuth only;
- hands the app delegation tokens so it reads the space directly (below).

## Mail stays on the device

The server handles as little of the user's mail as the protocol allows:

- **The app opens every connection.** The server never calls the app; it answers requests and
  sends notices down a websocket the app opened.
- **Mail is cached only on the device.** The server keeps no copy of messages, mailbox state or
  projections, and logs no content.
- **Reads bypass it.** The app reads the space from the repo host with its own credential.

What does pass through:

| Path | What the server sees |
|---|---|
| Sign-in, token refresh | tokens |
| Delegation tokens | one 60 s token per device every 10-60 minutes (when the space credential expires) |
| Webhook notices | "space X changed at revision R", no content |
| Writes | move/delete/folder events; blob uploads for whatever the app writes (drafts, sent copies) |

Writes can't avoid it: they need the OAuth session, and the session is bound to the server's DPoP
key. Event records are small metadata. Bodies pass through only if the app writes them into the
space, and the server relays them without storing or logging them.

Trust: the app sees all mail anyway, so a server we also run changes little in practice. What it
does change is the cost of a breach (every user's tokens in one place, not one laptop), so the
server is built to be hardened: tokens it issues are kept only as hashes, upstream refresh tokens
are encrypted at rest.

## Two OAuth flows

The pattern comes from the [Atmosphere groups spec](https://www.atmospheregroups.org/spec)
("Writing as the Group Account") and its reference host
([bluesky-social/group-host](https://github.com/bluesky-social/group-host), Rust,
`docs/design/signing-in.md`), where a group host stands between apps and a group account in the same
way.

### 1. App → our server

Our server is an atproto-profile OAuth authorization server: pushed authorization requests, PKCE,
DPoP-bound tokens, nonces. The app signs in to it as a public native client with a loopback
redirect (`http://127.0.0.1:<port>/callback`). Its DPoP key lives in the OS keyring
(on a Linux desktop without a Secret Service, in a `0600` file: `default_storage` in
`crates/narwhal/src/account.rs`; `MAIL_SIGNIN_STORE` overrides).

So the app talks to our server the way any atproto app talks to a PDS, with the same OAuth client
code. The server answers the XRPC methods the app needs under their usual names
(`com.atproto.space.getDelegationToken`, `com.atproto.repo.applyWrites`, ...), which keeps the app's
code free of our server's details.

Our server sets its own grant lifetimes. Devices are listed and can be revoked, so a long idle
lapse (6-12 months unrefreshed) is reasonable. That is what makes "never sign in again" true, not
the PDS's limits.

Built (issue 3, `crates/server/src/authz.rs`):

- Endpoints: `/.well-known/oauth-authorization-server`, `/oauth/par` (required), `/oauth/authorize`,
  `/oauth/token`, `/oauth/revoke`. Client id `atmosphere-mail-desktop`, the only one accepted; redirect
  must be `http://127.0.0.1:PORT/callback` or `http://[::1]:PORT/callback`.
- The app must send the account's handle as `login_hint`: `/oauth/authorize` goes straight to that
  PDS (no page of our own). When that can't start (a mistyped handle that doesn't resolve, a PDS
  that refuses the PAR), the browser goes back to the app's loopback with `error=invalid_request`,
  an `error_description` and the app's `state` (RFC 6749 4.1.2.1), so the app stops waiting at once.
- DPoP nonces are keyed hashes of the 5-minute window (current and previous accepted), sent on every
  response; proof `jti`s are remembered for their acceptance window.
- Access tokens 15 minutes; refresh tokens rotate and lapse after 180 days unused. A rotated refresh
  token presented again ends the grant (it leaked). Tokens are stored as SHA-256 hashes.
- One grant per device sign-in, tied to its own PDS session; revoking a token ends its grant.
- `GET /xrpc/com.atproto.server.getSession` (DPoP-authenticated) answers the signed-in DID.
- `POST /xrpc/com.atproto.space.applyWrites` (DPoP-authenticated, 1 MiB cap) proxies a batch to the
  user's PDS for their own mailbox space and repo, relaying the PDS's status and body
  ([Writing](#writing)).
- `POST /xrpc/com.atproto.repo.uploadBlob` (DPoP-authenticated, `message/rfc822` only, 10 MiB cap)
  passes an outgoing message's bytes to the user's PDS ([Writing](#writing)).
- `POST /reports` (DPoP-authenticated with the device's grant, 1 MiB cap) stores a bug report the
  app made, under the grant's DID, idempotent by `report_id`, at most 50 per grant a day; answers
  `{ "id": <report_id> }`. Nothing from the body is logged. The files and how to read them are in
  `docs/reports.md`.

### 2. Our server → user's PDS

Our server is a confidential client of the user's PDS (`private_key_jwt`, ES256, keys in its
published metadata, rotated). It asks for the scopes the app needs: `atproto` plus `space:` scopes
for the mail and settings spaces. Unlike the group host, which asks for identity only and keeps
nothing, it keeps this session; that is the reason the server exists.

One upstream session per device, all kept on our server under the user's DID. Revoking a device ends its session at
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

## Adding an account

All of it happens on one screen that takes the whole window (`crates/narwhal/src/sign_in_screen.rs`,
drawn by `sign_in_scene.rs`): the handle, the wait for the browser, the lookup, the question and
what went wrong. Nothing of the mailbox shows until an account opens, or the user picks "Not now".
Debug builds open at a given step with `NARWHAL_SIGN_IN_PREVIEW=looking|found|missing|failed|error`;
the buttons are real, so give it a throwaway `XDG_DATA_HOME` and `MAIL_SIGNIN_STORE=file`.

Signing in proves who the user is; it doesn't add a mailbox. Narwhal is meant to read more than
comail (JMAP, IMAP later), so a sign-in with no comail mailbox is a normal state, not an error.

1. **Sign in** (above).
2. **Look**: the app asks our server for a delegation token and calls `authorizeSpaceSync` once for
   `at:space/<did>/email.atmos.mailbox/primary` (`mailsync::probe_mailbox`), opening no store. Found
   means the space is there and this app may read it; `SpaceNotFound`, `SpaceDeleted`,
   `RepoDeactivated`, `RepoTakendown`, `RegistrationNotConfirmed` and the not-authorized errors
   mean no usable mailbox. This is
   also where the app will read its own settings record, once there is one.
3. **Ask**: a mailbox not yet added is offered ("Add your comail mailbox?") with an optional email
   address; left empty, the address is guessed from the mail as before. With no mailbox the screen
   says why and shows "Add another account…" (not built yet). Cancel or Sign out forgets the
   sign-in.
4. **Add**: the account is recorded, then the import starts. Today the record is
   `accounts/<did>/account.json` (`{kind, space, address?}`) next to the store; it becomes our
   settings record in a space we control, so a second device doesn't ask again. A restored sign-in
   with a record opens straight away; one without goes through steps 2-3.

**Losing a mailbox.** When an added mailbox answers one of those errors during sync (the space was
deleted, the account moved PDS or was deactivated), the worker stops instead of retrying, the status
reads "Mailbox unavailable", and a dialog offers **Remove account**: sign out, which forgets the
stored sign-in and deletes the local store, so the next sign-in starts from scratch. It is never
automatic, because removing discards changes not yet sent (the dialog counts them).

## Writing

Space writes need the user's OAuth session, so they go through our server. The app POSTs a comail
batch to `POST /xrpc/com.atproto.space.applyWrites` on our server, authenticated like the delegation
token (its device access token plus a DPoP proof). The server checks that the batch names the
signed-in account's own mailbox space and repo and refuses anything else (`403`, XRPC error body),
then forwards the JSON body unchanged to the user's PDS with that device's upstream session and
relays the PDS's status and body back. The route caps the body at 1 MiB (`Bytes` / a batch of small
records, never a message body) and logs neither the batch nor the answer: only the usual line with
method, path, status and time. It is `Upstream::xrpc_post` next to `xrpc_get`, with the same DPoP
nonce retry.

An outgoing message's bytes go to `POST /xrpc/com.atproto.repo.uploadBlob`, the one route that
carries mail through our server: the upload needs the user's OAuth session too. The device is
authenticated before the body is read; the bytes are held in memory while they are passed on, at most
10 MiB (comail's own limit), and neither stored nor logged (only their size is). Both hops make a
small `getSession` request first, so the upload carries a current DPoP nonce and is sent once.

The device keeps its changes as pending intents and pushes them with this route
(`docs/local-store.md`, "Writing"); a confirmation comes back through `listRepoOps` as the claim
written with the revision.

## Live updates

comail only writes the mail records (RFC 5322 blob, pointer record, then move/delete/folder events)
into the space. Everything after that is the standard spaces protocol, and spaces have no firehose
or websocket. A reader registers a webhook in `authorizeSpaceSync` (`notify`: endpoint and token),
and the space host calls `notifySpaceUpdate` on it.

A desktop app that is often closed and behind NAT can't receive those, so our server does: it makes
its own `authorizeSpaceSync` call to register, separate from the app's read credentials. The app
keeps a websocket open to the server while it runs; on a notification the server sends that user's
connected devices a notice ("space X is at revision R") and they fetch the change themselves with
`listRepoOps`. With no device connected the notice is dropped: the app catches up from its cursor
when it next connects.

How the registration works (lexicons via `atproto-space` 0.15; checked live against pds.rip on
2026-12-12, `crates/server/src/register.rs`):

- `notify.endpoint` is our **base URL**; the host appends `/xrpc/<method>`.
- Before storing a new registration the host calls our `confirmRegistration` with
  `{space, token, challenge}`; we echo the challenge for a token we issued for that space.
- A registration lives as long as the credential of the `authorizeSpaceSync` call that made it: 10
  minutes by default, 60 at most. The server renews it before then with the same endpoint and token
  (a fresh delegation token each time), one registration per user and space, not per device.
- When one lapses the host sends `notifySpaceUpdate#registrationExpired`; we renew at once.
- `notifySpaceUpdate#spaceDeleted` has no revision. We answer 200 and send connected devices a
  `spaceDeleted` notice; the app drops its space credential and syncs, so a fresh
  `authorizeSpaceSync` confirms it (as the lexicon asks) before the app says the mailbox is gone.
  An update kind we don't know is answered 200 and ignored.
- There is no unregister call: the server stops renewing when the user's upstream session ends,
  and forgets the token, so late deliveries get 401.
- No client attestation is needed for the user's own mailbox space.

## Hosting

A Rust service on a small VPS, in this workspace (`crates/server`), sharing types with the app. One
language, one toolchain, and the group host's `atproto*` crates and its stack (tokio, axum, SQLite)
work as they are.

Cloudflare (a Durable Object per user) was the alternative. It only pays off if the server also
caches at the edge for speed (images, mailbox snapshots), and keeping mail on the device rules that
out. Nothing the user waits on goes through the server often:

- reads go to the repo host directly;
- a notice a few hundred milliseconds late isn't noticeable;
- writes are applied locally first and sent in the background, which the app does anyway to work
  offline.

So place the VPS near the PDS and space hosts, not near users: every write makes the server→PDS hop.

### Capacity

An idle websocket is a socket and small buffers, roughly 20-50 KB with tokio and rustls, so 20,000
connected devices is about 0.5-1 GB of RAM and almost no CPU. A ping every 30 s keeps NAT routers
from dropping the connection. To plan for:

- **File descriptors:** raise `LimitNOFILE` in the systemd unit; the default 1024 is the first
  ceiling.
- **Reconnect storms:** after a deploy or restart every client reconnects at once, and TLS handshakes
  are the real CPU cost. Clients retry with jittered backoff.
- **More than one machine:** shard users by DID, so a user's webhooks and websockets land on the same
  machine. Not needed for a long time.

### State

SQLite: devices, grants (issued tokens as hashes), upstream sessions (refresh tokens encrypted with a
key from the environment), webhook registrations. Backed up continuously to object storage (e.g.
Litestream). Upstream tokens are refreshed when used, plus a daily sweep for sessions close to
expiry; with 180-day refresh tokens no per-user timer is needed.

### When the server is down

The app degrades, it doesn't stop:

- reads keep working until the current space credential expires (at most 60 minutes);
- writes queue locally;
- live notices stop; the app polls `listRepoOps` while its credential is valid;
- missing upstream refreshes for hours or days is harmless.

So one VPS, a standby and good backups is a fair start.

### Not on this server

The remote image proxy (2ec5d29) would pass image content and tracking URLs through us, against
"mail stays on the device". If it happens, it is a separate opt-in service the sign-in server
doesn't depend on.

## Crates

atproto-crates (ngerakines, MIT, crates.io), the same family the comail model uses for spaces:

- `atproto-oauth`: the confidential-client workflow (`oauth_init` / `oauth_complete` /
  `oauth_refresh`, `private_key_jwt`, PAR, PKCE, DPoP, issuer and subject binding), and DPoP proof
  validation for our own authorization server.
- `atproto-identity`: handle and DID resolution, keys.
- `atproto-space` / `atproto-space-client`: delegation tokens, space credentials, HTTP message
  signatures, STAR and LtHash.

Not chosen: group-host's `atproto*` crates (a separate registry) and `umbrae-core` (MPL-2.0, little
use).

## Development

`just server` runs `crates/server` on `127.0.0.1:$MAIL_SERVER_PORT` (8787 in the main checkout; devkit
gives each jj workspace its own port). Data lives in `.server-data/` (gitignored): `server.sqlite3`
and `secret`, 32 random bytes made on first start from which the server's keys are derived.

| Variable | Meaning |
|---|---|
| `MAIL_SERVER_PUBLIC_URL` | `https://` origin the server is reached at; names the OAuth client. Unset: OAuth routes off. |
| `MAIL_SERVER_BIND` | listen address, overriding the port |
| `MAIL_SERVER_DATA_DIR` | data directory (default `.server-data`) |
| `MAIL_SERVER_LOG` | log filter (default `info`) |
| `MAIL_SERVER_DEV` | `1` turns on the `/dev` routes (below) |
| `MAIL_SERVER_DNS` | comma-separated DNS servers for handle lookups; default the system's. On a systemd-resolved desktop the DNS library timed out through the 127.0.0.53 stub (30 s per sign-in before the HTTPS method succeeded); point it at the upstream resolver there |

Requests are logged as method, path, status and time: never query strings or headers, which carry
codes and tokens.

For OAuth the server needs a public HTTPS hostname that stays the same between runs: it is part of the
client id (`{public_url}/oauth-client-metadata.json`), which the PDS fetches, and a new hostname is a
new client. `just tunnel NAME` runs a `cloudflared` named tunnel (in the devenv shell) to the dev port. Set it up
once: `cloudflared tunnel login` (a browser sign-in that picks the domain; it writes
`~/.cloudflared/cert.pem`), `cloudflared tunnel create NAME` (writes the tunnel's credentials to
`~/.cloudflared/`), and `cloudflared tunnel route dns NAME HOST`. No API key is needed. The PDS fetches
the client metadata and JWKS from that hostname, so no Cloudflare bot protection, challenge or Access
rule may apply to it.

### Trying the PDS sign-in

Until the app signs in through the server (issue 3), development routes start the server's own
sign-in with a PDS from a browser:

1. Give the tunnel a stable hostname, then run `MAIL_SERVER_PUBLIC_URL=https://HOST MAIL_SERVER_DEV=1
   just server` and `just tunnel NAME`.
2. Check `https://HOST/oauth-client-metadata.json` and `https://HOST/oauth/jwks.json` load from
   outside: the PDS fetches both.
3. Open `https://HOST/dev/login?handle=YOUR.HANDLE`, approve at the PDS, and the callback page shows
   the session id.
4. `https://HOST/dev/sessions/ID/delegation` asks the PDS for a delegation token for that account's
   mailbox and shows its header and claims: a token means the access token, DPoP and scope all work.
   (`listSpaces` is not a test: it needs `space:*?authority=*&action=read_self`, which we don't ask for.)

The `/dev` routes exist only with `MAIL_SERVER_DEV=1` and are unauthenticated (the session id is the
only secret): never enable them on a deployed server.

## Open questions

- **App side:** `atproto-oauth` is written for confidential clients; the app is a public loopback
  client of our server, so it uses that crate's `pkce`/`dpop`/`jwt` pieces with its own small flow.
- **Space policy:** answered for comail's mailbox: its policy (`com.atproto.memberspace.policy`, all
  flags false) restricts no apps, so no client attestation is needed. pds.rip issues the delegation
  token as the proposal says (ES256K JWT, `typ` `atproto-space-delegation+jwt`, `aud`
  `{authority}#atproto_pds`, 60 s).
- **The Stalwart bridge:** the planned endpoint that turns an atproto session into a Stalwart app
  password fits here as one more method on our server.
- **Spaces are in beta.** The proposal's method names and fields above were read from its text on
  2026-12-08 and may move. Audited 2026-12-16 against the beta lexicons (bluesky-social/atproto
  `lexicons/com/atproto/space`, #6031, 2026-11-30) and the reference `packages/space`: wire formats,
  headers, token types and the commit MAC match (issue 885d5c2 lists what was checked and the gaps).
