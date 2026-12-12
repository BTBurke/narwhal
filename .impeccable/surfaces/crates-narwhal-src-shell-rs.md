---
version: 1
slug: "crates-narwhal-src-shell-rs"
primary_target: "crates/narwhal/src/shell.rs"
related_targets: ["crates/narwhal/src/sidebar.rs","crates/narwhal/src/message_list/mod.rs","crates/narwhal/src/reader.rs","crates/narwhal/src/theme/mod.rs"]
---

# Mail window: three-pane shell, light and dark themes

Mode: operate. Scope: the main window (title band, folder sidebar, message list, reader) and the theme system behind it, in light and dark appearances.

Audience and job: heavy daily email users and Atmosphere/ATproto people triaging a busy inbox all day; scan, select, read, move on. Content is the synthetic fixture mailbox.

Constraints: native gpui app on Linux and macOS; WCAG AA text contrast in every built-in theme; reduce-motion respected; text scaling setting; themes are JSON records with layered fallbacks (palette → semantic roles → component tokens) so a theme can be three colours or a full override.

Approved comp: .impeccable/mocks/comp-2.png (light). Dark companion generated from it at the user's request: .impeccable/mocks/comp-2-dark.png. User's words: "I like #2 with a matching dark layout".

## Direction contract

THESIS: The account's sky sits over the mail: one committed deep-sky band carries identity, search and status across the whole window, and everything under it is a calm cloud-white working surface. Refuses the category default of a grey sidebar, white list and blue selection with no point of view.

OWN-WORLD: Aviation weather chart under an open sky. Deep-sky navy header band with white type; pale sky-tinted sidebar with a navy pill for the current folder; cloud-white list and reader with fine chart-blue hairlines between rows; dawn coral only for unread; one clean sans, hierarchy by weight. Dark: night-sky navy band, night-slate sidebar, dark blue-grey working ground, steel-blue selection, the same coral.

STORY: The user sees who they are signed in as (handle at the band's far right), which folder they are in and how much is unread, scans a dense day-grouped list where unread rows are heavier and coral-marked, selects one, and reads it at a comfortable measure.

FIRST VIEWPORT: Full-width navy band (mark and name at left, search field, folder title and unread count, density switch, avatar and handle at far right). Below: sidebar ~240 px with role folders then grouped user folders; message list ~660 px, single-line rows (sender, subject, snippet, time) under small "Today" / "Yesterday" labels, one row selected; reader fills the rest with subject, sender with handle, To/Cc, body.

FORM: Atmosphere (IMPECCABLE'S PICK, my first-ranked grounded candidate; the roll assigned candidate 4, Braun Office, which the user passed over). seed:778f1c48ab2e31a8

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
