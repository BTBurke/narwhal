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

Narwhal keeps your sign-in in your system's keychain or keyring, or in a private file on Linux without a
keyring. **Sign out** removes it, and your
downloaded mail, from the computer. To end Narwhal's access altogether, for example because you lost the
computer, remove Narwhal on your PDS's account page.

## Why there's a server

The server exists to maintain the connection with your personal data server which hosts your email data.  Without it, you'd have to sign in often and wouldn't be able to get notifications of new mail.

If our server is down, the mail you've downloaded is still there, and changes wait on your computer until
it's back. [Where your mail lives](/docs/where-mail-lives/#what-our-server-sees) lists what goes
through it.

## Private data

Some Atmosphere data is public, like posts on Bluesky. Mail uses a newer part of the protocol called **spaces**,
where the data in your account is open only to the people and apps you allow.

## What's next

Narwhal only reads comail mailboxes today. Support for other mail accounts, such as Gmail, Fastmail, and Outlook is coming soon.
