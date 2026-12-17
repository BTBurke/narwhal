---
version: 1
slug: "crates-narwhal-src-sign-in-screen-rs"
primary_target: "crates/narwhal/src/sign_in_screen.rs"
related_targets: ["crates/narwhal/src/sign_in_scene.rs"]
---

# Sign-in screen: first run, every step

Mode: persuade. Scope: the whole window while nobody is signed in: handle, browser wait, mailbox lookup, add mailbox, no mailbox, failures; light and dark.

Audience and job: someone opening Narwhal for the first time with an Atmosphere account; type the handle, approve in the browser, add the mailbox. Goal in the user's words: "a first-run login experience that demonstrates good design as a hallmark of the app".

Constraints: brand colours, logo and fonts from brand/; native gpui; WCAG AA; keyboard complete; reduced motion respected.

Approved comp: .impeccable/mocks/decision/waterline.png (local, not committed). The user's copy replaces the comp's: "You've got mail"; "Sign in with your Atmosphere account" (no mention of Bluesky); "Your browser opens to finish signing in. We never see your password."; "Not now" stays. Not literal in the comp: the lockup's second narwhal (the wordmark stands alone).

## Direction contract

THESIS: Signing in happens at the waterline: identity is in the sky, the mail is in the sea. Refuses the login card over a blurred app.

OWN-WORLD: Pale day sky, deep ocean navy, a white foam edge, the flat navy-outlined narwhal with its ivory tusk; Fredoka headlines, Inter for the rest. By night a navy sky and an ivory button.

STORY: The user reads one line, types a handle and goes to the browser; the narwhal dives for the mailbox and comes up with the envelopes.

FIRST VIEWPORT: Waterline at 45% of the height. Narwhal left of centre, half out of the water. Headline, line and the box with its joined "Sign in" button to its right, above the water; small print and "Not now" at the bottom right, in the water; wordmark top left.

FORM: The Waterline, second of the three dealt structures (5 of 7). seed:a7851657d766affe

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
