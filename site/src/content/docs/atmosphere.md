---
title: Narwhal and the Atmosphere
description: How your handle, your PDS, comail and Narwhal fit together.
---

The Atmosphere is the network of apps built on the [AT Protocol](https://atproto.com). Bluesky is the
best known. One account works in all of them, and your data stays with your account, not with each app.
Narwhal brings email to that account.

## Who does what

| | What it does |
|---|---|
| **Your handle** | your name in the Atmosphere, such as `alice.bsky.social` |
| **Your PDS** | holds your account and its data, your mail included |
| **[comail](https://comail.at)** | gives you an email address, puts the mail you receive on your PDS, and delivers the mail you send |
| **Narwhal** | the app you read and write that mail in |

Your handle isn't your email address. comail gives you the address, and Narwhal shows the two
separately: the address above the folders, and your handle at the bottom right.

Narwhal is a separate project from comail. You can use both, or stop using Narwhal, and your mailbox
stays where it is.

## Signing in

You sign in on your PDS's own page in your browser, so Narwhal never sees your password. Your PDS asks
you to approve what Narwhal may do: read your mailbox, and make changes to it.

Narwhal keeps your sign-in in your system's keychain or keyring, or in a private file on Linux without a
keyring. **Sign out** removes it, and your
downloaded mail, from the computer. To end Narwhal's access altogether, for example because you lost the
computer, remove Narwhal on your PDS's account page.

## Why there's a server

With a desktop app on its own, the AT Protocol makes you sign in again at least every two weeks. An app
that has a server can stay signed in, so Narwhal has a small one. It also listens for new mail while
Narwhal is open, so messages appear without waiting for the next check.

If our server is down, the mail you've downloaded is still there, and changes wait on your computer until
it's back. [Where your mail lives](/docs/where-mail-lives/#what-our-server-sees) lists what goes
through it.

## Private data

Posts in the Atmosphere are public. Mail uses a newer part of the protocol called
[permissioned spaces](https://github.com/bluesky-social/proposals/blob/main/0016-permissioned-data/README.md),
where data in your account is open only to the people and apps you allow. Spaces are in beta and
comail's format is an alpha, so either can change in a way that needs a new version of Narwhal. Your PDS
has to support spaces for comail to work.

## What's next

Narwhal only reads comail mailboxes today. Support for other mail accounts, through JMAP (which Fastmail
uses) and IMAP, is planned.
