Narwhal alpha for Linux (x86_64)

Run ./install.sh to put Narwhal in ~/.local/bin and your app menu, or run
./narwhal from here. ./install.sh --uninstall removes it.

Needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 or later), a
Vulkan driver (Mesa is fine), Wayland or X11, and a Secret Service keyring
(GNOME Keyring or KWallet) to keep your sign-in. Without a keyring, start it
with MAIL_SIGNIN_STORE=file to keep the sign-in in a private file instead.

It signs in through https://mail.narwhal.at. Logs: ~/.local/share/narwhal/logs.
