---
title: Roadmap
description: What works in Narwhal today, and what we plan to add.
---

Narwhal is an alpha. This is what works today and where it's going. The order isn't a schedule.

✅ works · ⚠️ works, with the limits in the notes · empty: not yet

## Mail accounts

| | Feature | Notes |
|:-:|---|---|
| ✅ | Read/write a comail.at inbox | Read, star, move, delete |
| ⚠️ | Send from your comail.at address | Delivery can be slow |
| | JMAP accounts, such as Fastmail | |
| | IMAP accounts | |
| | Several mail accounts at once | |
| | One inbox for all accounts | |

## Reading and organizing

| | Feature | Notes |
|:-:|---|---|
| ✅ | Mail offline | Changes are sent when you're back online |
| ✅ | Search | Sender, subject and text, with filters such as `from:` and `is:unread` |
| ✅ | Open messages in their own windows | |
| ✅ | Remote images only when you ask | |
| ⚠️ | HTML mail | Shown as simplified text with images, not the sender's layout |
| | Save attachments | You can see what is attached, but not download it |
| | Conversations | Each message is listed by itself |

## Writing

| | Feature | Notes |
|:-:|---|---|
| ✅ | New messages, replies and forwards | Plain text or Markdown |
| ✅ | Attach files | 10 MB for the whole message |
| | Drafts | |

## Making it yours

| | Feature | Notes |
|:-:|---|---|
| ✅ | Change any key | In [`config.toml`](/docs/configuration/) |
| ✅ | Your own commands | |
| ✅ | Light and dark themes | |
| | Your own themes | |
| | The same settings on every computer | Through your Atmosphere account |

## Platforms

| | Feature | Notes |
|:-:|---|---|
| ⚠️ | macOS | Apple silicon only, not notarized by Apple |
| ✅ | Linux | x86_64 |
| ⚠️ | Windows | Hardly tested |
| ⚠️ | Updates from inside the app | Not tested on macOS and Windows yet |
| | Nix flake | |

Is something missing? [Open an issue](https://tangled.org/rtw.run/narwhal/issues).
