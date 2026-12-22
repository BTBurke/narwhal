Narwhal alpha for macOS (Apple Silicon)

Drag Narwhal to Applications. This build is not signed by an Apple developer
or notarized, so macOS blocks the first launch:

1. Open Narwhal once; macOS says it can't be opened. Choose Done.
2. System Settings > Privacy & Security, scroll down: "Narwhal was blocked",
   choose Open Anyway and confirm.

Or, in Terminal: xattr -dr com.apple.quarantine /Applications/Narwhal.app

Your sign-in is kept in the login keychain. The first time, macOS may ask
whether Narwhal can use it: choose Always Allow. Updates keep that answer.
Your mail stays in your Atmosphere account; narwhal.at only registers this
computer for signing in. Logs: ~/Library/Application Support/narwhal/logs.
