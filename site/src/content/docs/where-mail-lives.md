---
title: Where your mail lives
description: What Narwhal keeps on your computer, what stays on your PDS, and what our server sees.
---

Narwhal is an Atmosphere app, which means it uses your Atmosphere account to store your settings, and for Atmosphere-native email services like comail.at, to receive and send your email.

Your mail lives in two places: on your personal data server (PDS), which holds the original, and on your computer, where Narwhal
keeps a copy. We (the friendly operators of the Narwhal service) don't keep a copy and don't want to see your mail.

## On your PDS

Your PDS is where your Atmosphere account keeps its data.
[Comail](https://comail.at) receives your email and stores it there, in a private space that belongs to
your account. It isn't public like your posts are.  Only the apps you authorize are able to access it.

Because the mail is in your Atmosphere account, Narwhal and Comail's webmail show the same mailbox. Whatever you do in one also changes in the other.

## On your computer

Narwhal downloads your whole mailbox, so it opens at once, searches everything, and works offline.
Changes you make offline are sent when you're back online.

| | Where the mail lives |
|---|---|
| macOS | `~/Library/Application Support/narwhal/accounts/` |
| Linux | `~/.local/share/narwhal/accounts/` |
| Windows | `%APPDATA%\narwhal\accounts\` |

Each account has its own folder. On macOS and Linux, only your user can open it. Narwhal doesn't
encrypt the files itself, so turn on your computer's disk encryption if it isn't already.

**Signing out deletes the account's folder**, including changes that haven't been sent yet. The mail on
your PDS doesn't change. Signing in with a different account doesn't delete other account data on your computer.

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

Its log has the kind of each request, when it came through, and whether it worked, but nothing about the content of your emails or who they are going to.

## Deleting mail

**Move to Trash** moves a message to the Trash folder, and you can move it back. **Delete permanently**
and **Empty Trash** remove it from your mailbox, in Narwhal and in comail's webmail, and can't be undone.

They don't erase it from your PDS. Comail's mailbox format keeps a record of every message, so the
original stays in your private space, marked as deleted. To have mail erased, ask comail.

## Images in mail

Pictures that a message loads from the web can tell the sender that you opened it. Narwhal doesn't load
them until you choose to.

## HTML emails

Narwhal supports a **reader view** of rich text emails, similar to using the reader view in Safari.  It strips out a lot of the formatting marketing emails use, but keeps all the important information.  If it doesn't look right, we show you a link where you can view the original email in a browser.

## Logs and reports

Narwhal keeps a log in the `logs` folder beside `accounts` on your computer. It has your account ID, but no addresses,
subjects, or message text.

When something goes wrong, Narwhal may ask you to send an error report. You can add a note on what you were
doing, and it includes the recent log unless you uncheck **Include Narwhal's log**. Nothing is sent unless you
agree, and **Preview report** lets you read it first. Any time, **Send an error report…** and **Send feedback…** in
the command palette do the same: feedback is for what you'd like Narwhal to do, and leaves the log out unless you
check it. Both go to Narwhal's developers with your handle, so we can reply.
