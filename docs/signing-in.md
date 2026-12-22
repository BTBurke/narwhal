# Signing in

Status: agreed 2026-12-20 after a spike against the reference PDS. The install service is built
(`cloudflare/clients`, 2026-12-21), and so is the app's side of signing in (`crates/signin`,
2026-12-21: registration, sign-in, refresh, sign-out, "Forget this computer"); reads and writes
already go to the PDS with that session. Reports go to the install service too (2026-12-21,
`docs/reports.md`), and so do live updates (2026-12-21, [Live updates](#live-updates)). It replaces the earlier design,
in which our server held each user's OAuth session and made their writes; `crates/server` still
holds that and goes in issue 3303055 ([Moving from the current
server](#moving-from-the-current-server)). Spaces are in beta, so details below may
change with them.

The goal: with a comail account, open the app and your mail shows up. You sign in again on that
machine only if you sign out, revoke it, or don't open the app for three months. Nothing we run holds
a user's session or sees their records.

## Each install is its own OAuth client

atproto OAuth has two kinds of client ([spec](https://atproto.com/specs/oauth)). Lifetimes are the
reference PDS's (`@atproto/oauth-provider`, `oauth-constants.ts`):

| | Public client | Confidential client |
|---|---|---|
| Proves who it is | doesn't | signs a JWT with a key listed in its client metadata |
| Refresh token | 2 weeks | 3 months, replaced at every refresh |
| Whole session | 2 weeks, however often it refreshes | 2 years |

A key shipped in the binary can be pulled out of it, so a desktop app sharing one client key is a
public client and signs in again every two weeks. The earlier design solved this with a backend that
held the key and the session.

Instead, **each install makes its own key** on first run and keeps it in the OS keyring (the same
store as today's DPoP key: `default_storage` in `crates/narwhal/src/account.rs`). The key never
leaves the device, so the install is a real confidential client: RFC 8252 §8.4 names per-instance
secrets as the exception that makes a native app confidential. Each install has its own client id,
`https://<install-host>/oauth-client-metadata.json`, served by a small service of ours
([The install service](#the-install-service)) that knows only the install's public key and name.

The device holds everything that grants access: the client key, the DPoP key, the refresh token.
It talks to the user's PDS itself for reads, delegation tokens and writes.

## What the reference PDS requires

Read from `@atproto/oauth-provider` (main, 2026-12-18) and checked live against selfhosted.social
(0.4.7001) on 2026-12-20:

- **`application_type` must be `web`.** The provider refuses a `native` client with any
  `token_endpoint_auth_method` but `none` ("Native clients must authenticate using 'none' method";
  a comment says this may change with proposal 0010, client assertion backend).
- **So the redirect must be `https`.** Loopback and private-use-scheme redirects are refused for
  `web` clients. Nothing ties the redirect URI to the client id's host. The app still receives the
  code on its loopback port, through a forwarding page ([Signing in](#the-sign-in-flow)).
- **The consent page names the client by its hostname.** `client_name` shows there only for clients
  the PDS operator marks trusted, which we can't count on (bsky.social won't, and self-hosted PDSes
  number in the thousands). The client id's path must be exactly `/oauth-client-metadata.json`, or the
  page shows the whole URL instead of the host.
- **The PDS's Apps page lists each install** by `client_name`, with its hostname beside it and when it
  was last used. Revoking one there ended that install's session at once (`401 invalid_token`);
  the other install was unaffected.
- **Each install asks for consent once.** Consent given to one install doesn't carry to another.
- **Metadata is cached for 10 minutes.** Every client authentication (each token refresh) re-reads
  the metadata and JWKS once the cache is stale. If our service can't serve them, refreshes fail.
  The spec says a grace period for failed fetches is under consideration.

## Install identity

### The key

On its first sign-in the app makes an ES256 (P-256) key pair, stores the private key in the keyring,
and registers the public key with the install service ([The keyring](#the-keyring) says why not at
first run). One key per install, used for every account
signed in on it. The metadata lists it inline (`jwks`, not `jwks_uri`: one fetch, not two). Sessions
are bound to the key's `kid` for their whole life, and the PDS ends every session whose key is no
longer listed. That makes removing the key the way to end all of an install's sessions at once.

### The keyring

The install key and every account's session (DPoP key, access and refresh tokens) are one item in the
OS keyring (service `narwhal`, entry `install`), so the OS asks about it at most once. A keyring
prompt must never be the first thing a new user sees (user, 2026-12-21: alpha.1 showed one before its
window), so the app reads the keyring only when the user has done something that needs it:

- **Nothing before Sign in.** The key is made, and registered, when the user first presses Sign in.
  A prompt right after that press needs no explaining.
- **A marker file** (`keyring.json` in the data directory, `places::home()`) says what the keyring
  holds, with nothing secret in it: the install's hostname and each account's DID and PDS. No
  marker, no keyring read: a first run opens straight to the sign-in screen. It is written after the
  keyring took the item, removed after the item is deleted.
- **At launch the marker is enough**: the DID opens the local store, so the window shows the cached
  mail before anything asks for the keyring. The item is read when the sync worker first needs a
  token, so any unlock prompt comes over a window that already shows mail.
- **Sign in reads the keyring even without a marker**, so an install key the marker lost is found
  rather than replaced (a new key would be a new install, and a new consent).

A home of its own (a debug build, `NARWHAL_HOME`; `docs/local-store.md`, "Development builds") keeps
the same item in a private file, `secrets.json`, and so does a Linux desktop with no Secret Service.

### Logging

The app logs, so a report can be matched with the install service's log lines: the install's
hostname when it registers and when each sign-in begins, and the `cf-ray` of each answer from the
service (registration and removal; the browser's requests aren't the app's). For the PDS's parts
(PAR, the token exchange, refresh, revoke) it logs the step, the status and the OAuth error name,
never a code, a token, the `request_uri` or a description (which can quote what was sent).

Each step before the browser opens (resolving the handle, finding the authorization server, the
pushed request, opening the browser) logs the milliseconds since Sign in was pressed, and the
sign-in screen names the step in plain words ("Looking up your account…", "Sending you to
selfhosted.social to sign in…"), so the few seconds of network before the browser opens don't
look like a hang. A handle must be claimed back by its DID document (`alsoKnownAs`).

### The hostname

The hostname is opaque (user, 2026-12-21):

```
client-<suffix>.narwhal.at        client-k7f2x9qdm3ha.narwhal.at
```

- `suffix`: twelve random base-32 characters (60 bits), chosen by the service.
- **Nothing of the machine, its OS or its user is in it.** The hostname goes out in the clear (TLS
  SNI), into DNS logs and passive-DNS datasets and into browser history, so a machine name there
  ("bobs-macbook-pro") is a needless leak. The OS adds nothing to anyone's trust. The handle was
  considered and refused: it names the person to anyone on the network path; every entry on a
  user's own Apps page would carry the same handle, so devices couldn't be told apart; and one
  install serves several accounts, so account A's handle would reach account B's PDS.
- **The machine name lives in the metadata only**, as `client_name` ("Narwhal · Bob's MacBook Pro
  (macOS)"). That is what the PDS's Apps page shows, and it is what tells devices apart and lets the
  user revoke the right one. Whoever has the hostname can read it (the PDS, Cloudflare, us); 60 bits
  keep it from being found by guessing hostnames.
- The consent page shows the opaque name. That's fine: it comes up right after the user pressed Sign
  in, so it's clear what it is.

Installs have the subdomains of `narwhal.at` to themselves (user, 2026-12-20). Everything of ours
lives on the apex: the landing page, `narwhal.at/docs/`, `narwhal.at/install.sh`,
`narwhal.at/download/...`. Nothing we publish needs a subdomain. What keeps installs and the apex
apart:

- **The service makes the hostname** and picks the suffix. It only ever serves labels shaped
  `client-<12 base-32>`, so if we ever need a subdomain of our own, any name not of that shape is
  free for it.
- **Registration has its own host**, `clients.narwhal.at` (an explicit record, not install-shaped),
  so the apex carries no install-service route at all.
- **Two Workers, two routes.** The site (static assets, with `/download/` read from R2) is routed on
  `narwhal.at/*` only; the install service on `*.narwhal.at/*` only, which doesn't match the apex. The
  install service's code can't answer for `install.sh` because it is never given the apex. A deploy
  check fetches `install.sh` and `release.json` from the apex and compares them with what was published.
- **DNS:** a proxied wildcard record for installs; the apex and `_`-prefixed records (`_atproto`,
  `_lexicon`, DKIM if we ever send mail) are explicit and can't collide with an install label.
  CAA records limit certificates for the zone to Cloudflare's CAs.
- **Cookies are host-only** (`__Host-` prefix, no `Domain`), so the sign-in cookie never leaves the
  install's host; the apex sets none.
- **The machine name is escaped** wherever a page shows it; it is the one string a registrant chooses.

A registrant can pick a misleading machine name ("bluesky-support"), and the PDS will show it as the
app's name. A separate subdomain wouldn't change that; the PDS shows its own name above ours,
and the rate limit and our ability to delete an install are the answer. If abuse ever put
`narwhal.at`'s reputation at risk (a blocklist entry), the fix that isolates it is a separate
registrable domain for installs, not a subdomain.

It is chosen once, at registration. Renaming the computer doesn't change it, since a new hostname is a
new client and needs a new consent. The PDS sees it, and so does our service; a wildcard certificate
keeps install names out of Certificate Transparency logs.

### The metadata

Every field but the names and the key is fixed by the service, so registering an install can add a
key and nothing else:

```json
{
  "client_id": "https://client-k7f2x9qdm3ha.narwhal.at/oauth-client-metadata.json",
  "client_name": "Narwhal · bobs-macbook-pro (macOS)",
  "client_uri": "https://client-k7f2x9qdm3ha.narwhal.at",
  "application_type": "web",
  "grant_types": ["authorization_code", "refresh_token"],
  "response_types": ["code"],
  "redirect_uris": ["https://client-k7f2x9qdm3ha.narwhal.at/oauth/callback"],
  "scope": "atproto space:...",
  "token_endpoint_auth_method": "private_key_jwt",
  "token_endpoint_auth_signing_alg": "ES256",
  "dpop_bound_access_tokens": true,
  "jwks": { "keys": [ { "kid": "...", "kty": "EC", "crv": "P-256", "x": "...", "y": "..." } ] }
}
```

`client_name` keeps the machine's name as the user typed it (before cleaning), so the Apps page reads
naturally, less control and format characters (a bidi override could make it read as something
else) and cut to 64 characters. A name with nothing left is `Narwhal (macOS)`. `client_uri` must share the client id's origin (the provider checks).

## The install service

A small service answering on `*.narwhal.at`. It holds, per install: the hostname, the public key,
the display name, when it registered. No DIDs, no tokens, no mail.

| Route | What |
|---|---|
| `POST https://clients.narwhal.at/` | register: public key and machine name; answers the hostname. Rate-limited per IP |
| `GET /oauth-client-metadata.json` | the metadata above, for the install named by the `Host` header |
| `GET /oauth/start` | begins a sign-in in the browser ([Signing in](#the-sign-in-flow)) |
| `GET /oauth/callback` | the PDS's redirect; forwards the code to the app's loopback port |
| `DELETE /installs/self` | removes the install (signed by its key); every session it holds ends |

Built in `cloudflare/clients` (Worker, D1, tests: `just clients-test`). Every request that names an
install is a compact JWS signed by the install key, ES256, so only the device can start its sign-ins
or remove its entry. Each carries `aud` (the full URL it is for), `iat` and `exp`; it may live 10
minutes at most (`exp - iat`) and both times may be off from the service's clock by 5 minutes,
since the app runs on people's computers. No nonce: each request is harmless to repeat in that
window.

| Request | How the JWS is sent | Its header | Its payload besides `aud`, `iat`, `exp` |
|---|---|---|---|
| register | the POST body (`application/jwt`), `aud` `https://clients.narwhal.at/` | `jwk`: the public key | `machine` (≤ 256 characters, may be empty), `os` (`linux`, `macos`, `windows`) |
| start | `?request=` | `kid` (optional) | `authorization_url`, `state` (16-128 of `[A-Za-z0-9_-]`), `port` (1024-65535) |
| remove | `Authorization: Bearer` | `kid` (optional) | `htm`: `DELETE` |

- **Registering** answers `{hostname, client_id}`: 201 for a new install, 200 with the existing one
  when the key is already registered (so an app that lost the answer can ask again). Signing the
  request proves the device holds the key; without it anyone could claim a public key (they are
  public, in the metadata) under a name of their choosing. A JWK with any private member is refused.
- **The `kid`** in the metadata is the key's `did:key`, because that is what `atproto-oauth` puts in
  the client assertions it signs, and the PDS looks the key up by it.
- **A removed install keeps its row** with the key cleared, so its hostname is never given out again:
  the PDS may remember consent for a client id.
- **`authorization_url` must be exactly** `https://<PDS's endpoint>?client_id=<this install's client
  id>&request_uri=urn:ietf:params:oauth:request_uri:...`, as the app builds it. Anyone can register an
  install and sign a start URL, so the signature alone doesn't stop `/oauth/start` from being an open
  redirect; this shape, and the URL's ten-minute life, keep it to an authorization request for that
  install's own client.
- The callback forwards only `code`, `state`, `iss`, `error`, `error_description` and `error_uri`,
  and an `error` (the user refused at the PDS) goes to the app like a code does. A callback whose
  `state` doesn't match the cookie leaves the cookie alone, so a stray link can't cancel a sign-in the
  browser began.

Anyone can register. What they get is a client named after a machine on a narwhal.at hostname whose
code goes to the loopback port of whoever opened the sign-in, which is no more than they could get by
running the app.

## The sign-in flow

1. The app, holding its install key, resolves the handle to a PDS and its authorization server, and
   pushes an authorization request there (PAR) as its own client: PKCE challenge, DPoP proof, client
   assertion signed with the install key, `login_hint`, `redirect_uri` = the install's
   `/oauth/callback`.
2. It opens `https://<install-host>/oauth/start` in the system browser with the PDS's authorization
   URL, the request's `state` and its loopback port, all in a JWT signed by the install key. The
   service checks the signature (so the page can't be used as an open redirect), sets a cookie on the
   install's host holding the port and the state, and redirects to the PDS.
3. The user approves at the PDS, which redirects the browser to `https://<install-host>/oauth/callback`
   with `code`, `state` and `iss`.
4. The service checks the cookie names that `state`, then redirects to
   `http://127.0.0.1:<port>/callback` with the same parameters, and clears the cookie.
5. The app checks `state` and `iss`, and redeems the code at the PDS with its PKCE verifier, DPoP
   proof and client assertion.

The client assertions are `atproto-oauth`'s, stamped with this computer's clock, and the reference
PDS refuses one whose `iat` is a fraction of a second in its future (issue 08f6d83). The app tries
once more a second later when the authorization server answers `invalid_client`; a clock off by more
than that still fails.

The service sees the code in step 4. It can't use it: redeeming needs the PKCE verifier, the DPoP key
and the install key, which never leave the device.

### Phishing a sign-in link

The attack: someone starts a sign-in on their own install and sends the victim the authorization URL
("re-authorize your mail"). The victim sees a real consent page naming the attacker's install.

- **The cookie.** The victim's browser didn't go through `/oauth/start`, so it has no cookie for that
  host and step 4 refuses.
- **The redirect goes to loopback.** Even past the cookie, the code would land on `127.0.0.1` on the
  victim's machine, where the attacker's app isn't listening.
- **PKCE and the install key.** The code is useless without the verifier and the key, both on the
  attacker's own machine but bound to a code the attacker never receives.

The service fetches nothing a request names: it serves its own records and builds every redirect
from the install's own data or a URL the install signed.

## Signing out and revoking

- **Sign out** in the app revokes the session at the PDS (`/oauth/revoke`) and forgets it. The
  install stays registered, since other accounts on the machine may still use its key.
- **Removing the install** ("Forget this computer" in the palette, `mailsync forget-computer`)
  revokes each session, calls `DELETE /installs/self` (the key leaves the metadata, and the PDS ends
  any session left using it within its 10-minute cache), and deletes the keyring item and marker. The
  app offers it only when signed out, so it never deletes mail by itself. The next sign-in registers
  a new install.
- **From the PDS:** each install is its own line on the user's Apps page, named after the machine,
  and revoking it there ends that install's session only.
- **Lost or stolen device:** revoke it from the PDS's Apps page. We can also remove an install's key
  on request, which ends its sessions on every PDS.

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

The app does all four itself, with its own session.

## Writing

The app sends its comail batches to `com.atproto.space.applyWrites` and outgoing messages to
`com.atproto.repo.uploadBlob` on the user's PDS, with its own session. Pending intents and their
confirmation through `listRepoOps` work as before (`docs/local-store.md`, "Writing"). Bodies stay
capped at comail's 10 MiB.

## Live updates

comail writes the mail records into the space; after that it is the standard spaces protocol, which
has no firehose. A reader registers a webhook in `authorizeSpaceSync` (`notify`: endpoint and token),
and the space host calls `notifySpaceUpdate` on it. A desktop app behind NAT can't receive those, so
a relay of ours does, holding no session.

The relay is the install service again, on the install's own hostname, plus one Durable Object per
install. A Durable Object can't be reached from the internet by itself; the Worker in front of it
receives every request and passes it on, so no third service is needed:

1. The app opens a websocket to `wss://<install-host>/notices`, authenticated by its install key. The
   Worker hands it to the install's Durable Object, which holds the socket (hibernating while idle).
2. The app makes a random token, tells the Durable Object over the socket, and calls
   `authorizeSpaceSync` with `notify.endpoint` = `https://<install-host>` and that token.
3. The space host calls `https://<install-host>/xrpc/com.atproto.space.confirmRegistration`
   (`{space, token, challenge}`). The Worker routes it to the install's Durable Object by the `Host`
   header; the Durable Object echoes the challenge if the token is one its install gave it.
4. On `notifySpaceUpdate`, routed the same way, the Durable Object sends "space X is at revision R"
   down the socket, and the app fetches the change itself from the repo host with `listRepoOps`.
   Seen on selfhosted.social (2026-12-22): one notice per record written (three for a new message),
   all with the same `spaceRev`, which sorts after the commit `listRepoOps` then reports. So the app
   syncs once per notice revision (a sync started after R arrived has everything up to R), not by
   comparing R with its cursor alone.

The relay knows tokens, space ids and revisions: no content, no credentials. A space id names its
owner's DID, so the relay can tell which account an install watches while it is connected. A registration lives as
long as the credential of the call that made it (60 minutes at most), and the app renews it with its
credential, so registrations end by themselves once the app closes. A delivery for an install with no
socket open is answered 401 and dropped; the app catches up from its cursor when it next opens.
`#registrationExpired` and `#spaceDeleted` are passed on to the app, which renews or re-checks.

Built 2026-12-21 (`cloudflare/clients/src/notices.js`, `crates/signin/src/notices.rs`, the worker's
`authorize`):

- **The socket.** `GET /notices` with `Authorization: Bearer <JWT>` signed by the install key (`aud`
  the `https://` URL, `htm` GET), as the install's other requests. The Durable Object takes it with
  the hibernation API (`acceptWebSocket`), so an idle socket costs no duration.
- **Frames.** JSON text: the app sends `{"type":"watch","space","token"}` and the relay answers
  `{"type":"watching","space"}`; the relay sends `{"type":"space","space","rev"}`,
  `{"type":"spaceDeleted","space"}` and `{"type":"registrationExpired","space","rev"}`.
- **Tokens.** One random token per space for as long as the app runs. The app sends `watch` before
  every `authorizeSpaceSync` and waits for `watching` (5 seconds at most) before giving the webhook,
  since the host confirms it with the relay before storing it; after a reconnect it sends its tokens
  again. The Durable Object keeps each in its storage for 2 hours after the last `watch`, at most 16
  per install, so they outlive hibernation and a dropped socket.
- **Keepalive.** The app sends the text `ping` every 30 seconds; the runtime answers `pong` from the
  object's auto-response without waking it. That keeps NAT routers and Cloudflare's 100-second idle
  timer from closing the socket. A socket that says nothing for 95 seconds is taken for dead.
- **Reconnects.** Jittered exponential backoff from 1 second to 60, so a deploy, which closes every
  socket, doesn't bring them all back at the same instant. Each reconnect re-authorizes (with the
  webhook) and syncs from the cursor.
- **Falling back.** No relay, or a host that refuses the webhook (authorize with it fails): the
  worker authorizes again without one (a delegation token is single use) and polls every minute.
  While the webhook is registered and the socket is up it still polls every 10 minutes, for a notice
  lost on the way.

What was learnt about registrations live (pds.rip, 2026-12-12, still in `crates/server/src/register.rs`):
`notify.endpoint` is a base URL (the host appends `/xrpc/<method>`); the host confirms before storing;
an update kind we don't know is answered 200 and ignored; no client attestation is needed for the
user's own mailbox space.

## Adding an account

All of it happens on one screen that takes the whole window (`crates/narwhal/src/sign_in_screen.rs`,
drawn by `sign_in_scene.rs`): the handle, the wait for the browser, the lookup, the question and
what went wrong. Nothing of the mailbox shows until an account opens, or the user picks "Not now".
Debug builds open at a given step with `NARWHAL_SIGN_IN_PREVIEW=looking|found|missing|failed|error`;
the buttons are real, but a debug build keeps everything in its checkout's `.dev-home/` already
(`docs/local-store.md`, "Development builds").

Signing in proves who the user is; it doesn't add a mailbox. Narwhal is meant to read more than
comail (JMAP, IMAP later), so a sign-in with no comail mailbox is a normal state, not an error.

1. **Sign in** (above).
2. **Look**: the app asks its PDS for a delegation token and calls `authorizeSpaceSync` once for
   `at:space/<did>/email.atmos.mailbox/primary` (`mailsync::probe_mailbox`), opening no store. Found
   means the space is there and this app may read it; `SpaceNotFound`, `SpaceDeleted`,
   `RepoDeactivated`, `RepoTakendown`, `RegistrationNotConfirmed` and the not-authorized errors
   mean no usable mailbox. This is also where the app will read its own settings record, once there
   is one.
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

**A lapsed session.** Three months without opening the app, or a revoke at the PDS, and the next
refresh fails. That is the one error that needs the user: the app asks them to sign in again, keeping
the store and the pending changes. An access token the PDS refuses before it expires (a revoke
reaches it first) gets one refresh, so a revoke ends there too. The worker reads with a space
credential the revoke doesn't touch, so a revoke shows when that credential next renews.

The ask is a dialog, **Sign in again**, naming the account; the palette's "Sign in again" opens the
same. It never asks for the handle: it signs in the handle the app already shows (the DID when it
has none). While the dialog is up the app looks the account up in the background (DID document,
PDS, authorization server), so pressing **Sign in** pushes the request and opens the browser at
once. The lookup is used for ten minutes; the pushed request is not made ahead, because a PAR
`request_uri` lasts minutes and the dialog can wait for hours.

## Reports

Reports (`docs/reports.md`) go to `POST https://<hostname>/reports` on the install service, signed
with the install key like the install's other requests, plus a hash of the body (`bh`) so a token
can't carry another report. They need no session, so a user whose sign-in fails can still send one,
and each is tied to its install's hostname, the key into the service's logs. The account they name is
claimed, not proven (decided 2026-12-21): service auth from the PDS would prove the DID, but needs a
session and a DID-document fetch per report, and the alpha's testers are known. It can be added later
without changing the report.

## Hosting

What is left to run: the install service (registrations, metadata, the sign-in pages), the
notification relay, and the reports endpoint. None of it touches mail, and none of it is in the path
of reads or writes. One thing about it is critical: the metadata must be served whenever any user's
app refreshes a token, from wherever their PDS is, or sign-ins and refreshes fail within 10 minutes.

That suits an edge platform better than one VPS. On Cloudflare:

| Piece | Runs on | Why |
|---|---|---|
| metadata, `/oauth/start`, `/oauth/callback`, registration | a Worker on `*.narwhal.at` | stateless reads served near every PDS; no single machine to lose |
| install records | D1 | consistent: the PDS fetches the metadata seconds after registration, too soon for KV's propagation |
| notification relay | the same Worker, routing webhooks and the app's websocket to a Durable Object per install (hibernating websockets) | holds the connection and its tokens; idle sockets cost nothing |
| reports | R2, indexed in D1 | one JSON object each; the index is what `just reports` lists |

- **Certificates:** Universal SSL covers `narwhal.at` and `*.narwhal.at` at no cost, which is why
  installs sit directly under `narwhal.at` ([The hostname](#the-hostname)). A second level such as
  `*.id.narwhal.at` would need Advanced Certificate Manager (paid) and buys no security.
- **Bot protection** must stay off for these hosts: PDSes fetch them from datacenters.
- **What Cloudflare sees:** metadata (public anyway), sign-in codes (useless without the device's
  keys), notification tokens and space ids. Not mail, not credentials.

bunny.net would need the same three things: wildcard TLS on a second-level name, a store that is
consistent right after a write, and long-lived websockets. Not checked here; Cloudflare has all
three and we already use it for narwhal.at.

With the server gone, the VPS goes too (user, 2026-12-20). Everything it serves moves to the site
Worker on the apex: the landing page and docs as static assets (Astro already builds the docs under
`/docs`), `install.sh`, and `/download/` read from an R2 bucket through the Worker's binding, since
binaries outgrow the static-asset size limit and a bucket of its own needs no public `r2.dev` address.
`docs/deploying.md` changes when that is built. The release chain's trust doesn't change: `install.sh`
and the app still check `release.json`'s signature.

## Moving from the current server

Goes:

- `crates/server`'s authorization server (`authz.rs`) and the app's OAuth client of it
  (`crates/signin`);
- the upstream sessions, their encrypted refresh tokens and refresh sweep (`upstream.rs`, `store.rs`);
- the `applyWrites` and `uploadBlob` proxies and the delegation-token route;
- the server's own `authorizeSpaceSync` registrations (`register.rs`), replaced by the app's own with
  the relay as endpoint.

Changes: the notices websocket (`notices.rs`) becomes the relay; `POST /reports` moved to the
install service (`cloudflare/clients`).

Existing sign-ins (the alpha) can't be carried over: their sessions are the server's, bound to its
key. Users sign in once more; the old "Atmosphere Mail" entries on their PDS's Apps page are revoked
when the server is shut down.

## Crates

atproto-crates (ngerakines, MIT, crates.io), the same family the comail model uses for spaces:

- `atproto-oauth`: the confidential-client workflow (`oauth_init` / `oauth_complete` /
  `oauth_refresh`, `private_key_jwt`, PAR, PKCE, DPoP, issuer and subject binding), now used by the
  app itself.
- `atproto-identity`: handle and DID resolution, keys.
- `atproto-space` / `atproto-space-client`: delegation tokens, space credentials, HTTP message
  signatures, STAR and LtHash.

## Development

The PDS fetches the metadata, so trying a sign-in needs the install service on a public HTTPS
hostname. `wrangler dev` can't stand in for it: it rewrites every request's URL and `Host` to the
route's zone (`narwhal.at`), so it can't tell installs apart, behind a tunnel or not. The service's
own behaviour is covered by `just clients-test` (workerd, with D1 and the rate limiter); for a live
sign-in, use the deployed service: `NARWHAL_INSTALLS=narwhal.at just dev` (a debug build has no
install service otherwise), or `mailsync sign-in HANDLE`. That is safe while the app is being built against it: it only
adds hostnames, and a development install is an install like any other, removable with
`DELETE /installs/self`.

The spike (2026-12-20) ran two stand-in installs as `narwhal-server` instances behind one cloudflared
named tunnel, each with its own hostname. `cloudflared tunnel route dns` adds the record in the zone
of the `cert.pem` it finds, whatever domain the hostname names, so log in to the right zone first.

Until it is removed (3303055), the old server still runs, though the app no longer uses it: `just server` on `127.0.0.1:$MAIL_SERVER_PORT`,
data in `.server-data/`, configured by `MAIL_SERVER_PUBLIC_URL`, `MAIL_SERVER_BIND`,
`MAIL_SERVER_DATA_DIR`, `MAIL_SERVER_LOG`, `MAIL_SERVER_DEV` and `MAIL_SERVER_DNS` (`crates/server/src/config.rs`
documents each). Its `/dev` routes (`/dev/login?handle=…`, `/dev/sessions/ID/delegation`) are
unauthenticated: never enable them on a deployed server.

## Open questions

- **Moving an install's key:** a keyring the user restores onto a new machine brings the key and its
  hostname along. Probably fine (it is the same user), but the Apps page would name the old machine.
- **Proposal 0010** (client assertion backend) may let a `native` client authenticate; if it lands,
  the forwarding page could go and the redirect become a loopback or private-use scheme.
- **Spaces are in beta.** Method names and fields were read from the proposal on 2026-12-08 and
  audited against the beta lexicons on 2026-12-16 (issue 885d5c2).
