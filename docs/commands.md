# Commands

Every built-in command, by the id you use in `config.toml`: as a key binding's value, as a step in a
`[commands.<name>]` list, or typed in the palette's search (it matches ids as well as names). The
palette shows each command's name and its key, not its id. Default keys are in
`crates/narwhal/config.toml`.

A command with an argument takes it after a space: `"g p" = "go-to-folder Projects/Atmosphere"`.
Without one, the palette asks for it.

## Messages

| Id | Name | Argument |
|---|---|---|
| `reply` | Reply |  |
| `reply-all` | Reply all |  |
| `forward` | Forward |  |
| `mark-read` | Mark as read |  |
| `mark-unread` | Mark as unread |  |
| `toggle-read` | Toggle read |  |
| `star` | Star |  |
| `unstar` | Remove star |  |
| `toggle-star` | Toggle star |  |
| `move-to-archive` | Archive |  |
| `move-to-inbox` | Move to Inbox |  |
| `move-to-trash` | Move to Trash |  |
| `report-spam` | Report spam |  |
| `not-spam` | Not spam (move to Inbox) |  |
| `move-to-folder` | Move to folder… | a folder path |
| `permanent-delete` | Delete permanently |  |
| `empty-trash` | Empty Trash… |  |

`reply`, `reply-all` and `forward` (`r`, `a` and `f`) take one selected message and open a compose window.

## Compose

`send-message` and `attach-file` work in a compose window only. Tab moves from the
message text to the buttons rather than typing a tab. `send-message` asks first when the subject is
missing, or the text with no file attached.

| Id | Name | Argument |
|---|---|---|
| `compose` | New message |  |
| `send-message` | Send message |  |
| `attach-file` | Attach files… |  |

## Selection

| Id | Name | Argument |
|---|---|---|
| `next-message` | Next message |  |
| `previous-message` | Previous message |  |
| `first-message` | First message |  |
| `last-message` | Last message |  |
| `extend-down` | Extend selection down |  |
| `extend-up` | Extend selection up |  |
| `toggle-selected` | Select or deselect message |  |
| `select-all` | Select all in folder |  |
| `clear-selection` | Clear selection |  |

## Folders

| Id | Name | Argument |
|---|---|---|
| `go-to-inbox` | Go to Inbox |  |
| `go-to-archive` | Go to Archive |  |
| `go-to-sent` | Go to Sent |  |
| `go-to-drafts` | Go to Drafts |  |
| `go-to-spam` | Go to Spam |  |
| `go-to-trash` | Go to Trash |  |
| `go-to-folder` | Go to folder… | a folder path |
| `next-folder` | Next folder |  |
| `previous-folder` | Previous folder |  |
| `collapse-folder` | Collapse folder |  |
| `expand-folder` | Expand folder |  |
| `toggle-folder` | Collapse or expand folder |  |

## Focus

| Id | Name | Argument |
|---|---|---|
| `focus-folders` | Focus folders |  |
| `focus-list` | Focus message list |  |
| `focus-reader` | Focus reading pane |  |
| `focus-next-pane` | Focus next pane |  |
| `focus-previous-pane` | Focus previous pane |  |
| `focus-search` | Search mail |  |

## Reading

| Id | Name | Argument |
|---|---|---|
| `open-message` | Open in a new window |  |
| `scroll-down` | Scroll down |  |
| `scroll-up` | Scroll up |  |
| `page-down` | Page down |  |
| `page-up` | Page up |  |
| `scroll-to-top` | Scroll to top |  |
| `scroll-to-bottom` | Scroll to bottom |  |

## View

| Id | Name | Argument |
|---|---|---|
| `toggle-sidebar` | Show or hide folders |  |
| `toggle-density` | Toggle compact rows |  |
| `text-larger` | Larger text |  |
| `text-smaller` | Smaller text |  |
| `text-reset` | Reset text size |  |
| `cycle-theme` | Cycle theme |  |
| `set-theme` | Switch theme… | a theme name |
| `view-settings` | View settings |  |
| `connection-details` | Connection details… |  |

## Account

| Id | Name | Argument |
|---|---|---|
| `sign-in` | Sign in… | a handle |
| `sign-out` | Sign out |  |
| `switch-account` | Switch mail account… | a mail account's address |
| `send-report` | Send a report… |  |

## App

| Id | Name | Argument |
|---|---|---|
| `command-palette` | Command palette |  |
| `dismiss` | Close menu or palette |  |
| `reload-config` | Reload settings |  |
| `check-for-updates` | Check for updates… |  |
| `quit` | Quit |  |
