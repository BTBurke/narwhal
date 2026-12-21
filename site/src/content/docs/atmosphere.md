---
title: Narwhal and the Atmosphere
description: How your handle, your PDS, comail and Narwhal fit together.
---

The Atmosphere is the network of apps built on the [AT Protocol](https://atproto.com). Bluesky is the
best known, but there are many others all doing different things using the same protocol. Your Atmosphere account works in all of them, and your data stays with your account host, not with each app.

## Who does what

| | What it does |
|---|---|
| **Your handle** | your name in the Atmosphere, such as `alice.bsky.social` |
| **Your PDS** | holds your account and its data, your mail included |
| **[comail](https://comail.at)** | gives you an email address, puts the mail you receive on your PDS, and delivers the mail you send |
| **Narwhal** | the app you read and write that mail in |

Your handle isn't your email address. Comail gives you the address, and Narwhal shows the two
separately: the email address above the folders, and your Atmosphere handle at the bottom right.

Narwhal is a separate project from Comail. You can use both, or stop using Narwhal, and your mailbox
stays where it is.

## Signing in

You sign in on your account host's own page in your browser, and Narwhal never sees your password. When you sign in, you approve what Narwhal may do: sync your mailbox to your computer and make changes to it.

That page names the computer you're signing in on with a random name such as `client-k7f2x9qdm3ha.narwhal.at`.
Each computer you use Narwhal on gets its own, and your account host's list of apps shows each one as
**Narwhal · Bob's MacBook Pro (macOS)**, so you can see where you're signed in and remove one on its own, for
example because you lost that computer.

Narwhal keeps your sign-in in your system's keychain or keyring, or in a private file on Linux without a
keyring. It renews itself while you use Narwhal. If you don't open Narwhal for three months, or remove it on
your account host's page, Narwhal asks you to sign in again: it already knows your account, so it's one click
in the browser. Even in steady use, you sign in again every two years.

**Sign out** removes the sign-in, and your downloaded mail, from the computer. After signing out, **Forget this
computer** also removes the computer's name from our service, so nothing can sign in with it again.

## What we run

Each copy of Narwhal is its own app as far as your account host is concerned. Our service, at `narwhal.at`,
publishes the name and public key of each one, which is what your account host checks when Narwhal signs in or
renews its sign-in. That's what lets you stay signed in for months instead of two weeks, and lets you remove
one computer without the others. It never handles your mail or holds your sign-in
([what it sees](/docs/where-mail-lives/#what-our-service-sees)).

It also passes on notices of new mail: your account host tells it that your mailbox changed, and it tells
Narwhal, which fetches the change itself.

If our service is down, the mail you've downloaded is still there, and reading, searching and writing keep
working for a while. New mail shows up a minute or so later than usual, since Narwhal checks for it itself. Narwhal renews its sign-in every hour, and that needs the service, so in a longer outage
syncing pauses and your changes wait on your computer until it's back. Signing in needs it too.

## Private data

Some Atmosphere data is public, like posts on Bluesky. Mail uses a newer part of the protocol called **spaces**,
where the data in your account is open only to the people and apps you allow.

## What's next

Narwhal only reads comail mailboxes today. Support for other mail accounts, such as Gmail, Fastmail, and Outlook is coming soon.
