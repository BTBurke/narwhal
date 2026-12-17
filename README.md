# Narwhal

A fast, native, and extensible email client for the [Atmosphere](https://narwhal.at/docs/atmosphere/).

![Narwhal's main window: folders on the left, the message list in the middle, and an open newsletter on the right](docs/images/screenshot.png)

Narwhal is an email client for macOS, Linux and Windows, written in Rust and designed for speed and extensibility. You sign in with your Atmosphere handle.  It currently supports [comail.at](https://comail.at) accounts, an atproto-native email service.  Support for traditional email providers like Fastmail, Gmail, and Outlook is coming soon.

This is **alpha software**: expect rough edges, and please [file issues](https://tangled.org/rtw.run/narwhal/issues).

The [roadmap](https://narwhal.at/docs/roadmap/) gives an overview of what
works today and what's coming.

## Install

<!-- The same steps are in site/src/content/docs/install.mdx: change both. -->

You need an Atmosphere account with a [comail.at](https://comail.at) mailbox.

### macOS

For Macs with Apple silicon. In Terminal:

```sh
curl -fsSL https://narwhal.at/install.sh | bash
```

This puts Narwhal in Applications. The first time you sign in, macOS may ask whether Narwhal can use
your keychain: choose **Always Allow**.

You can also download the `.dmg` from [narwhal.at/download](https://narwhal.at/download/latest/).
Apple hasn't notarized the alpha, so macOS blocks its first launch: open **System Settings**, go to
**Privacy & Security**, and choose **Open Anyway**. The command above avoids this.

### Linux

For x86_64. In a terminal:

```sh
curl -fsSL https://narwhal.at/install.sh | bash
```

This puts `narwhal` in `~/.local/bin` and adds it to your app menu. It needs glibc 2.35 or newer
(Ubuntu 22.04, Debian 12, Fedora 36 or later), a Vulkan driver, and Wayland or X11. The installer
checks, and tells you
[what to do](https://narwhal.at/docs/install/#if-narwhal-doesnt-start-on-linux) if something is missing.

Narwhal keeps your sign-in in your keyring, such as GNOME Keyring or KWallet. If you don't have one,
it uses a file that only your user can read.

### Nix

For x86_64 Linux, with [flakes](https://wiki.nixos.org/wiki/Flakes) turned on. To try Narwhal:

```sh
nix run git+https://tangled.org/rtw.run/narwhal
```

To install it, with its app menu entry:

```sh
nix profile add git+https://tangled.org/rtw.run/narwhal
```

Or add it to a NixOS or Home Manager flake, as the input
`narwhal.url = "git+https://tangled.org/rtw.run/narwhal"` and the package
`narwhal.packages.x86_64-linux.default`.

Nix compiles Narwhal on your computer, so the first time takes a while. You get the newest code, which can
be ahead of the latest release.

It works on other distributions too, but there it only has drivers for AMD and Intel graphics. With
NVIDIA's own driver, use the install script instead, except on NixOS.

Narwhal doesn't update itself when Nix installed it:
[update it with Nix](https://narwhal.at/docs/install/#update).

### Windows

Download the `.zip` from [narwhal.at/download](https://narwhal.at/download/latest/) and put
`narwhal.exe` anywhere you like. The alpha isn't signed, so when Windows says it protected your PC,
choose **More info**, then **Run anyway**.

Windows is the least tested platform. Please
[report](https://tangled.org/rtw.run/narwhal/issues) what goes wrong.

### About the install script

It checks our signature on the release before it installs anything. You should
[read it](https://narwhal.at/install.sh) first.

## Documentation

Everything else is at [narwhal.at/docs](https://narwhal.at/docs/):

- [Install](https://narwhal.at/docs/install/): also signing in, updating, uninstalling, and fixing
  launch problems on Linux.
- [Commands](https://narwhal.at/docs/commands/): the command palette, and everything Narwhal can do.
- [Keyboard shortcuts](https://narwhal.at/docs/keyboard/): every default key, by where it works.
- [Configuration](https://narwhal.at/docs/configuration/): change the keys and add your own commands.
- [Where your mail lives](https://narwhal.at/docs/where-mail-lives/): what is on your computer, what is
  on your PDS, and what our server sees.
- [Narwhal and the Atmosphere](https://narwhal.at/docs/atmosphere/): how your handle, your PDS and comail
  fit together.
- [Roadmap](https://narwhal.at/docs/roadmap/): what works, and what we plan to add.

## Report an issue

Found a bug, or missing something? Please
[open an issue](https://tangled.org/rtw.run/narwhal/issues). Reports from testers are the best way to
help right now, and small annoyances count.

For a bug, tell us:

- what you did, what you expected, and what happened instead
- your operating system and its version
- your Narwhal version (`narwhal --version` in a terminal on Linux)

Issues are public, so leave out anything private from your mail. You can also run **Send a report…** from
the command palette, which sends us Narwhal's recent log. You can read the report before you send it.

## Build from source

With [devenv](https://devenv.sh) installed:

```sh
devenv shell -- just dev
```

This opens Narwhal with synthetic mail, so you don't need an account. The first build takes a while.
`devenv shell -- just` lists the other recipes, and the design docs are in [`docs/`](docs/).

## License

Narwhal is free software under the [GNU General Public License](LICENSE), version 3 or later.
