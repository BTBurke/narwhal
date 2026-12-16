An unsigned alpha of Narwhal for Comail developers. Install it from https://narwhal.at/download/
(this mirror only builds it; the project lives at https://tangled.org/rtw.run/narwhal). Expect rough edges, and please send a report
when Narwhal offers one: it goes to our server with the log's tail, never your mail.

| Platform | Download | First launch |
|---|---|---|
| macOS (Apple Silicon) | `narwhal-…-macos-arm64.dmg` | Drag to Applications. Blocked once: System Settings → Privacy & Security → Open Anyway |
| Linux (x86_64, glibc 2.35+) | `narwhal-…-linux-x86_64.tar.gz` | Unpack, run `./install.sh` (into `~/.local`) |
| Windows (x86_64) | `narwhal-…-windows-x86_64.zip`, if built | "Windows protected your PC" → More info → Run anyway |

On Linux and macOS, `curl -fsSL https://narwhal.at/install.sh | bash` installs or updates
the newest release (and skips the macOS Open Anyway step). Each package has a README with details. Check downloads against `SHA256SUMS`.
