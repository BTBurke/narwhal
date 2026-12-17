---
title: Roadmap
description: What works in Narwhal today, and what we plan to add.
---

Narwhal is alpha software, which means its young, not rigorously tested, and still in active development.  You shouldn't rely on it for anything mission critical.

Here is what works today and where it's going.

✅ works · ⚠️ works, with the limits in the notes · empty: not yet

## Mail accounts

| | Feature | Notes |
|:-:|---|---|
| ✅ | Read/write a comail.at inbox | Basic email operations |
| ⚠️ | Send from your comail.at address | Delivery can be slow |
| | JMAP accounts, such as Fastmail | |
| | IMAP accounts, such as Gmail, Outlook | |
| | Several mail accounts at once | |
| | One unified inbox for all accounts | |

## Reading and organizing

| | Feature | Notes |
|:-:|---|---|
| ✅ | Mail offline | Changes are sent when you're back online |
| ✅ | Search | Sender, subject and text, with filters such as `from:` and `is:unread` |
| ✅ | Open messages in their own windows | |
| ✅ | Remote images only when you ask | |
| ⚠️ | HTML mail | Shown as simplified text with images in "reader view" style, not the sender's layout |
| | Save attachments | |
| | Threaded Conversations | Each message is listed by itself |

## Writing

| | Feature | Notes |
|:-:|---|---|
| ✅ | New messages, replies, and forwards | Plain text or Markdown |
| ✅ | Attach files | 10 MB for the whole message |
| | Drafts | |

## Making it yours

| | Feature | Notes |
|:-:|---|---|
| ✅ | Keyboard shortcuts | In [`config.toml`](/docs/configuration/) |
| ✅ | Define your own commands | |
| ✅ | Light and dark themes | |
| ⚠️ | Your own themes | Built, but not ready for primetime |
| | The same settings on every computer | Synced through your Atmosphere account |

## Contacts

| | Feature | Notes |
|:-:|---|---|
| | Create/edit contacts |  |
| | Define group email lists | |
| | Atmosphere groups | |

## Calendar

| | Feature | Notes |
|:-:|---|---|
| | Daily/Weekly/Monthly calendar view |  |
| | Send/accept invites | |
| | Read/write atproto event lexicons | |
| | Reminders | |

## Platforms

| | Feature | Notes |
|:-:|---|---|
| ⚠️ | macOS | Apple silicon only, not notarized by Apple |
| ✅ | Linux | x86_64 |
| ⚠️ | Windows | Needs testers! |
| ⚠️ | Updates from inside the app | Not tested on macOS and Windows yet |
| ✅ | Nix flake | x86_64 Linux, built from source |
| | iOS/Android | Maybe? |

Have ideas? [Open an issue](https://tangled.org/rtw.run/narwhal/issues).
