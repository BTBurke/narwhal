# Product

<!-- impeccable:product-schema 1 -->

## Platform

desktop (native, Rust + gpui via gpui-kit; Linux on Wayland and X11, and macOS)

## Users

- People who use email heavily every day: high volume, triage-driven, keyboard-first, with the client open all day.
- Atmosphere / ATproto people (Bluesky and other ATproto users) who want mail tied to their handle, with settings and themes synced through their PDS.

## Product Purpose

A native desktop mail client for the Atmosphere. You sign in with your ATproto identity, your settings and themes sync as records on your PDS, and it reads JMAP (Stalwart) and comail mailboxes. Design quality is the main way it stands out.

## Positioning

Identity, settings and themes come from the user's ATproto account, not from a mail provider. A theme is a portable record that people (and agents working for them) can edit, share and sync.

## Operating Context

- Three-pane desktop layout: folder sidebar, message list, reading pane. Used for long sessions at a desk, in light and dark OS appearances.
- Users and their agents are expected to modify and extend themes. A theme should scale from changing a few palette colours up to customising every part of the interface.

## Capabilities and Constraints

- Current state is a design spike on deterministic synthetic mail (~50k messages). No real mail, JMAP or ATproto code yet.
- Themes are JSON data files today and will become ATproto records. Lexicons have no float type, so stored values need integer-friendly encodings.
- Beta composer is Markdown / plain text only. HTML email rendering is out of scope for now.
- Undecided: the theme lexicon itself, and the bridge endpoint that turns an ATproto session into a Stalwart app password.

## Evidence on Hand

- Synthetic mailbox generator in `crates/fixtures` (names, subjects, bodies and threads are generated, not real).
- No real users, testimonials or benchmarks exist; do not invent them.

## Product Principles

1. The inbox is a working tool: scanning and triage speed beat decoration.
2. Familiar to anyone who has used a desktop mail client; modern in precision, not in novelty.
3. Everything visual is a token a user or agent can change, with sensible fallbacks so small themes stay small.
4. ATproto identity is a first-class part of the interface, not a badge bolted on.

## Accessibility & Inclusion

- WCAG 2.2 AA contrast for text in every built-in theme; 3:1 for UI boundaries and focus indicators.
- Respect the OS reduce-motion setting for every transition.
- A text-scaling setting that scales all text and keeps row heights in proportion.
