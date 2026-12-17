---
title: Where your mail lives
description: What Narwhal keeps on your computer, what stays on your PDS, and what our server sees.
---

Your mail is in two places: on your PDS, which holds the original, and on your computer, where Narwhal
keeps a copy. We don't keep one.

## On your PDS

Your PDS (personal data server) is where your Atmosphere account keeps its data.
[comail](https://comail.at) receives your email and stores it there, in a private space that belongs to
your account. It isn't public like your posts are. It also isn't end-to-end encrypted: comail, whoever
runs your PDS, and any app you give access to can read it.

Because the mail is in your account, Narwhal and comail's webmail show the same mailbox. What you read,
star or move in one changes in the other.

## On your computer

Narwhal downloads your whole mailbox, so it opens at once, searches everything, and works offline.
Changes you make offline are sent when you're back online.

| | Where the mail is |
|---|---|
| macOS | `~/Library/Application Support/narwhal/accounts/` |
| Linux | `~/.local/share/narwhal/accounts/` |
| Windows | `%APPDATA%\narwhal\accounts\` |

Each account has its own folder there. On macOS and Linux, only your user can open it. Narwhal doesn't
encrypt the files itself, so turn on your computer's disk encryption if it isn't already.

**Signing out deletes the account's folder**, including changes that haven't been sent yet. The mail on
your PDS stays. Signing in with a different account deletes nothing.

## What our server sees

Narwhal signs in through a small server we run, `mail.narwhal.at`
([why](/docs/atmosphere/#why-theres-a-server)). It never stores your mail.

| | Goes through our server? |
|---|---|
| Reading and downloading mail | No. It comes straight from your PDS |
| Search | No. It happens on your computer |
| Notices of new mail | Yes: only that something changed, not what |
| Moving, starring, marking read, deleting | Yes: which message and what changed, not its content |
| Mail you send | Yes: passed on to your PDS, not stored or logged |
| Your sign-in | Yes: the server keeps the access your PDS granted, encrypted |

Its log has the kind of each request, when it came and whether it worked, never what was in it.

## Deleting mail

**Move to Trash** moves a message to the Trash folder, and you can move it back. **Delete permanently**
and **Empty Trash** remove it from your mailbox, in Narwhal and in comail's webmail, and can't be undone.

They don't erase it from your PDS. comail's mailbox format keeps a record of every message, so the
original stays in your private space, marked as deleted. To have mail erased, ask comail.

## Images in mail

Pictures that a message loads from the web can tell the sender that you opened it. Narwhal doesn't load
them until you choose to.

## Logs and reports

Narwhal keeps a log in the `logs` folder beside `accounts`. It has your account ID, but no addresses,
subjects or message text.

When something goes wrong, Narwhal may ask you to send a report, which includes the recent log. Nothing
is sent unless you agree, and **Show report** lets you read it first.
