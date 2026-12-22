Narwhal alpha for Linux (x86_64)

Run ./install.sh to put Narwhal in ~/.local/bin and your app menu, or run
./narwhal from here. ./install.sh --uninstall removes it.

Needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 or later), a
Vulkan driver (Mesa is fine), and Wayland or X11. ./install.sh checks for
them and says what is missing.

Your sign-in is kept in your keyring (GNOME Keyring, KWallet or another
Secret Service), or, if there is none, in a file only you can read.

Your mail stays in your Atmosphere account; narwhal.at only registers this
computer for signing in. Logs: ~/.local/share/narwhal/logs.
