---
name: Atmosphere Mail
description: A native desktop mail client for the Atmosphere; the account's sky over a calm working surface.
colors:
  deep-sky-band: "#0a3a8a"
  band-ink: "#ffffff"
  sky-chrome: "#e8f1fc"
  chrome-ink: "#0e2a5c"
  cloud-ground: "#fcfdff"
  ink: "#0e2148"
  chart-blue: "#1f5fc4"
  dawn-coral: "#e9584a"
  secondary-text: "#4a6a9a"
  hairline: "#e3eaf4"
  selected-row: "#dcebfb"
  border: "@@L_border_default@@"
  muted-surface: "@@L_surface_muted@@"
  quote-rule: "@@L_quote_rule@@"
  night-band: "#04183a"
  night-band-ink: "#f1f5fb"
  night-chrome: "#0a1a31"
  night-chrome-ink: "#dce7f6"
  night-ground: "#0b1d35"
  night-ink: "#e4ecf7"
  steel-blue: "#5b9cf0"
  night-coral: "#ff7a6b"
  night-identity: "#8cbaf0"
  night-secondary-text: "#9db4d3"
  night-border: "#1d3658"
  night-hairline: "#152c4b"
  night-selected-row: "#19406f"
  night-folder-pill: "#22548f"
typography:
  brand:
    fontFamily: "Inter"
    fontSize: "24px"
    fontWeight: 700
    lineHeight: "28px"
  reader-subject:
    fontFamily: "Inter"
    fontSize: "23px"
    fontWeight: 700
    lineHeight: "28px"
  reader-body:
    fontFamily: "Inter"
    fontSize: "16px"
    fontWeight: 400
    lineHeight: "24px"
  nav:
    fontFamily: "Inter"
    fontSize: "16px"
    fontWeight: 400
    lineHeight: "24px"
  heading:
    fontFamily: "Inter"
    fontSize: "15px"
    fontWeight: 600
    lineHeight: "20px"
  list-sender:
    fontFamily: "Inter"
    fontSize: "15px"
    fontWeight: 400
    lineHeight: "20px"
  body:
    fontFamily: "Inter"
    fontSize: "14px"
    fontWeight: 400
    lineHeight: "20px"
  label:
    fontFamily: "Inter"
    fontSize: "14px"
    fontWeight: 500
    lineHeight: "20px"
  caption:
    fontFamily: "Inter"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: "20px"
  count:
    fontFamily: "Inter"
    fontSize: "12px"
    fontWeight: 600
    lineHeight: "16px"
rounded:
  sm: "4px"
  md: "8px"
  lg: "12px"
spacing:
  hairline: "1px"
  row-compact-y: "8px"
  row-comfortable-y: "10px"
  row-compact-x: "12px"
  row-comfortable-x: "14px"
  gutter: "14px"
  sidebar-item: "40px"
  band: "64px"
components:
  band:
    backgroundColor: "{colors.deep-sky-band}"
    textColor: "{colors.band-ink}"
    height: "{spacing.band}"
  band-button:
    textColor: "{colors.band-ink}"
    rounded: "{rounded.md}"
    height: "32px"
  sidebar-folder:
    backgroundColor: "{colors.sky-chrome}"
    textColor: "{colors.chrome-ink}"
    typography: "{typography.nav}"
    rounded: "{rounded.md}"
    height: "{spacing.sidebar-item}"
  sidebar-folder-selected:
    backgroundColor: "{colors.deep-sky-band}"
    textColor: "{colors.band-ink}"
    rounded: "{rounded.md}"
  message-row:
    backgroundColor: "{colors.cloud-ground}"
    textColor: "{colors.ink}"
    typography: "{typography.body}"
    padding: "8px 12px"
    height: "37px"
  message-row-selected:
    backgroundColor: "{colors.selected-row}"
  thread-count:
    backgroundColor: "{colors.muted-surface}"
    textColor: "{colors.secondary-text}"
    typography: "{typography.count}"
    rounded: "8px"
    padding: "0 6px"
  attachment-card:
    backgroundColor: "{colors.cloud-ground}"
    textColor: "{colors.ink}"
    rounded: "{rounded.md}"
    padding: "12px 16px"
---

# Design System: Atmosphere Mail

## Overview

**Creative North Star: "The Weather Chart Under an Open Sky"**

The account's sky sits over the mail. One committed deep-sky band runs the full width of the window and carries identity, search, the current folder and its unread count, and the signed-in ATproto handle. Everything under it is a calm working surface: a pale sky-tinted folder sidebar, then a cloud-white list and reader ruled with fine chart-blue hairlines, the way an aviation weather chart is ruled. Dawn coral is the only warm colour and it means one thing: unread.

The system is dense and quiet. It is a working tool open all day, so hierarchy comes from weight and position, not from size jumps, colour blocks or ornament. One sans (Inter) does everything. Surfaces are flat; depth is tonal (band, chrome, ground) and every division is a 1px line.

The system is also data. Every visual value is a token in a theme file that a user or an agent can edit, and the files are designed to become ATproto records synced through the user's PDS. A theme can be eight palette colours and a name, or it can restyle each part of each component; whatever it leaves out is derived, and derived text is pushed to WCAG AA. Dark mode is a second theme with the same structure, not an inversion: night-sky band, night-slate sidebar, dark blue-grey ground, steel-blue selection, the same coral.

**Key Characteristics:**
- One full-width band in the account's colour; the only saturated block in the window.
- Calm, near-white working ground with blue-tinted hairlines between rows.
- Coral reserved for unread marks; blue for interaction and identity.
- One family (Inter 400–700, bundled), hierarchy by weight.
- Flat surfaces, tonal layering, 1px rules, 8px corners.
- Everything a token, with derivation and contrast enforcement behind small themes.

## Colors

A blue world: navy band, sky-tinted chrome, cloud-white ground, one coral accent for attention. Values below are the resolved built-in themes (`crates/app/themes/light.json`, `dark.json`); the frontmatter lists the light theme first and the dark theme under `night-` names.

### Primary
- **Deep Sky Band** (palette `band`): the title band behind the brand, search, folder title and handle; also the selected-folder pill in the light sidebar (`chromeSelected: "$band"`), so the current folder reads as a piece of the sky. Text on it is white (`bandInk`).
- **Chart Blue** (palette `accent`): interaction. Focus rings, links, selected-row tint when derived, primary buttons in projected stock widgets, and the reader's quote rule (mixed 45% into the ground). In dark it lifts to **Steel Blue**.

### Secondary
- **Dawn Coral** (palette `signal`): unread dots in the list. Nothing else. Night Coral in dark.
- **Identity Blue** (palette `identity`): ATproto handles and the `@` badge on rows. Light derives it from Chart Blue; dark sets a softer `#8cbaf0` so handles stay calm on the night ground.

### Neutral
- **Cloud Ground** (palette `ground`): the list and reader surface; the window canvas.
- **Chart Ink** (palette `ink`): primary text, a navy rather than black, so the whole page stays in one hue.
- **Sky Chrome** / **Chrome Ink** (palette `chrome`, `chromeInk`): the folder sidebar and its text.
- **Chart Secondary** (`colors.text.secondary`): snippets, dates, meta, quoted text, the folder's unread count in the band.
- **Hairline** (`colors.border.subtle`): row separators. **Border** (`colors.border.default`): pane dividers, header rule, attachment-card stroke, read dots.
- **Selected Row** (`colors.state.selected`): the selected message, a pale sky fill with no edge (`shape.selectedEdge` is 0).
- **Muted Surface** (`colors.surface.muted`): the thread-count chip.

### Named Rules
**The One Warm Colour Rule.** Coral marks unread and nothing else. Flags take `caution`, errors take `critical`; neither borrows the signal colour.

**The Sky Belongs to the Band Rule.** The band is the only full-strength fill in the window. Sidebar, list and reader stay pale (or, in dark, low-contrast slate) so the band reads as the account's sky, not as one of several coloured panels.

## Typography

**UI and Reading Font:** Inter (bundled, 400/500/600/700, OFL), for both `fonts.ui` and `fonts.reading`.
**Mono:** the platform monospace (`fonts.mono` unset).

**Character:** One clean sans at small, tightly stepped sizes. Weight carries hierarchy: unread is heavier, not bigger; group headers are heavier than their folders.

### Hierarchy
Sizes derive from `typography.baseSize` (default 14) and `typography.readingSize` (16 in both built-in themes). Line heights are `size × ratio` rounded to a 4px grid. Each role has a `weight` and a `strongWeight` for emphasis (unread, headers).
- **Brand** (700, 24px/28px): the "Mail" wordmark in the band; heading × 1.6.
- **Reader subject** (700, readingSize + 7 = 23px/28px): the open message's subject.
- **Reader body** (400, 16px/24px): message text, max measure 38em plus padding (about 65–70 characters, 672px at the default size).
- **Nav** (400, strong 500, 16px/24px): sidebar folders, a step above body because they are read at a glance.
- **Heading** (600, 15px/20px): band folder title; the unread count beside it takes the same size at 400 in secondary text.
- **List sender** (400, unread 500, 15px/20px); **subject** (400, unread 500, 14px/20px); **snippet** (400, 14px/20px); **date** (400, unread 500, 13px/20px).
- **Body** (400, 14px/20px): band controls, search placeholder, reader meta.
- **Label** (500, 14px/20px): "Today" / "Yesterday" day groups.
- **Caption** (400, 13px/20px): empty-state hints, avatar initials in the band.
- **Count** (600, 12px/16px): the thread-count chip.

A text-scale setting (80–160% in 10% steps) multiplies every role and the row spacing around it, rounding line heights and spacing to whole pixels so rows stay crisp.

### Named Rules
**The Weight, Not Size Rule.** Unread rows change weight (400 to 500) and date colour, never size. Uniform row height is what lets the list lay out 50k rows without measuring.

## Layout

Three panes under the band, separated by 1px borders and resizable via gpui-component's resizable panels: sidebar (default 232px, 180–360), message list (default 380px, 280–640), reader (min 320px, fills the rest). Widths persist per user. On narrow windows the sidebar undocks into an overlay. The band's brand block is as wide as the sidebar so search lines up with the list.

Rows are uniform per density:
- **Compact** (one line: sender column 156px, subject and snippet, indicators, time): 8px vertical, 12px horizontal padding, no avatar; 37px tall.
- **Comfortable** (avatar 32px beside sender, subject and snippet lines): 10px / 14px padding, 12px avatar gap; 81px tall with all three lines.
Both keep a 14px leading gutter for the unread dot, so text starts at the same x whether a row is read or not. Day labels sit above their rows, bottom-aligned.

Band: 64px tall. Sidebar items: 40px, 12px side inset, 20px indent per depth, one hairline between role folders and the user's folders. Reader: 32px side and 24px top padding; 24px between header, body and attachments.

## Elevation & Depth

Flat. No shadows on any of our own components. Depth is tonal: the saturated band on top, the tinted chrome beside, the ground beneath, each divided by a 1px line. Hover and selection are translucent fills painted over the surface. Only stock popovers and tooltips (from gpui-component) carry their library shadow, on `surface.raised`.

### Named Rules
**The Hairline Not Shadow Rule.** Separate with a 1px border or a tonal step. Do not add drop shadows to rows, panes, cards or the band.

## Shapes

Gently rounded and small. `shape.radiusSm` 4px for small hit targets (the sidebar's collapse chevron), `radiusMd` 8px for rows of the sidebar, band buttons, the search field, attachment cards and reader actions, `radiusLg` 12px for dialogs and popovers (via projection). Message rows are square-edged full-bleed bands. Person avatars are circles; organisation avatars are rounded squares (28% of their size). The thread-count chip is a full pill. Unread dots are 8px circles; read dots shrink to 4px in the border colour, holding the column's rhythm.

## Components

Our own components read tokens directly from `components.*`; stock gpui-component widgets are restyled by projecting the same tokens onto its theme config (`crates/app/src/theme/component.rs`).

**Replaced with our own:** the title bar (`band.rs` replaces gpui-component `TitleBar`, which painted window controls in the main text colour and had a fixed height; ours keeps drag, double-click to maximise, the Linux window menu and draws themed window controls under client-side decorations), band buttons, sidebar folders, message rows and their parts, the reader header, reader actions, attachment cards and empty states.

**Restyled via projection:** tooltips, scrollbars, resizable pane handles, `TextView` markdown in the reader body, popovers and menus, inputs, and any stock button. Projection sets background, foreground, border, ring, link, muted, accent (hover), primary, popover, overlay, selection, title_bar, sidebar, list and status colours, the UI font, and radii from `shape`; it also maps caption, body, reader body and reader subject onto gpui-base's xs/sm/md/xl type scale.

### Band (signature)
- **Surface:** `titleBar.background` (the band colour), 64px, a 1px bottom border that falls back to `border.default` only when the band is too close to the ground (contrast under 1.2).
- **Contents, left to right:** sidebar toggle, mark and "Mail", search field, folder title with "· N unread", density switch, appearance switch, avatar and handle.
- **Search field:** 38px tall, 8px radius, band text at 10% opacity as its fill, placeholder in `titleBar.secondaryText`.
- **Buttons:** 32px square, 8px radius, no fill at rest, band text at 12% on hover. The density switch adds a 1px border at band text 30%.

### Sidebar folders
- **Style:** nav type on the chrome surface, 18px line icons, unread count right-aligned in `sidebar.count`.
- **Hover:** `chromeInk` at 8% (light, set in the theme) or 7% (derived).
- **Selected:** a filled 8px pill; light uses the band navy with white text, dark uses `#22548f`. Its text colour is chosen in code for AA on whatever the pill is set to.
- **Groups:** top-level user folders with children are headers at strong weight with a collapse chevron.

### Message rows
- **Rest:** ground with a 1px `messageList.divider` below. Unread rows: coral dot, sender/subject/date at strong weight, date in primary text.
- **Hover:** ink at 4% (light) / 6% (dark). **Selected:** `messageList.selected`, no leading edge.
- **Parts:** every part (sender, subject, snippet, date, dot, avatar, `@` badge, thread count, attachment/answered indicators, star) has its own style, so a theme can restyle one without the others. `@` badge in identity colour with the handle as tooltip; indicators in tertiary text; star in `mail.flag`.

### Reader
- **Header:** subject at reader-subject size with reply/reply-all/forward/more actions (32px, 8px radius); a 1px rule; 48px avatar, sender at strong weight, handle in identity colour (or address in meta), To/Cc, date right-aligned in meta.
- **Quotes:** the "On … wrote:" attribution in meta type after a 1px rule; quoted text in secondary with a 2px `reader.quoteRule` on its left.
- **Attachment cards:** 1px `reader.attachmentBorder`, 8px radius, 12/16px padding, file icon, name and size, a download action.

## Do's and Don'ts

### Do:
- **Do** put a new visual value in the theme as a role token with a derived default before using it in a component.
- **Do** read colours and text from `cx.tokens()` roles (`components.*`, `typography.*`), never from a literal, so a palette-only theme still reaches the new part.
- **Do** separate with 1px hairlines and tonal steps; keep corners at the `shape` radii (4/8/12px).
- **Do** mark unread with weight and the coral dot, keeping row height unchanged.
- **Do** keep stock widgets in line by adding to the projection in `component.rs`, and replace a stock widget only when its look cannot be reached by projection (as the title bar was).
- **Do** keep theme values integer: whole pixels, whole percentages.

### Don't:
- **Don't** use coral (`signal`) for anything but unread.
- **Don't** add a second saturated block beside the band; sidebar, list and reader stay pale or slate.
- **Don't** add drop shadows to our own components.
- **Don't** change size to show state; change weight or colour.
- **Don't** name tokens after library widgets; tokens name roles.

## Theme Authoring

A theme is one JSON file with `name`, `appearance` (`"light"` or `"dark"`) and any of `palette`, `colors`, `components`, `typography`, `density`, `shape`, `avatar`. Each layer is derived from the one before it, then the file's values are laid over. Unknown keys are errors that name the known keys, so typos surface. Run `just theme-dev` to reload `crates/app/themes/*.json` live while the app runs.

1. **Palette only.** Twelve seeds: `ground`, `ink`, `chrome`, `chromeInk`, `band`, `bandInk`, `accent`, `signal`, `identity`, `critical`, `caution`, `positive`. Each defaults from earlier keys (`band` from `chrome`, `signal` and `identity` from `accent`, inks picked for contrast). `{ "name": "Moss", "appearance": "dark", "palette": { "accent": "#7fb069" } }` is a complete, AA-passing theme.
2. **Semantic overrides.** `colors.surface|text|border|state|mail|status.*` name roles (secondary text, subtle border, selected row, chrome selected). Atmosphere Light sets five: `text.secondary`, `border.subtle`, `state.selected`, `state.chromeHover`, `state.chromeSelected`.
3. **Component overrides.** `components.titleBar|sidebar|messageList|reader.*` set one part of one component (`messageList.dayLabel`, `reader.quoteRule`). Neither built-in theme needs this layer.

`typography` takes `baseSize` and `readingSize` and any role (`ui.caption`, `list.sender`, `reader.body`, each `size`, `lineHeight`, `weight`, `strongWeight`) plus `fonts.ui|reading|mono`; `density`, `shape` and `avatar` (saturation and lightness percentages plus initials colour; hue comes from the contact) work the same way.

**References.** A colour is `"#rrggbb"`, `"#rrggbbaa"`, `"$name"` or `"$name/NN"` (NN percent opacity). Palette keys are bare (`$accent`, `$chromeInk/8`); semantic colours carry their group (`$text.secondary`). Palette entries may reference earlier palette keys; `colors` may reference the palette; `components` may reference both.

**Contrast.** Derived text is pushed to AA: secondary text on the ground, muted, hover and selected fills (4.5:1); text on chrome and its counts (4.5:1); links and handles (4.5:1); band text and band secondary (4.5:1); the selected folder's text; the thread-count text on its chip. Unread marks, flags and focus rings are pushed to 3:1 and tertiary icons sit at 3:1. Values a file sets are used as written; a check reports any of 22 text and mark pairs below AA at load, and the built-in themes are tested to pass all of them.

**Integer encoding.** Themes will become ATproto records and lexicons have no float type. Opacity is already a whole percentage, avatar tone is percent, and sizes are whole pixels in both built-in themes. The resolver still accepts JSON numbers for sizes, so a fractional size in a file would not survive as a record; encode any future fractional value as an integer (hundredths, percent or per-mille) rather than a float. The lexicon itself is undecided.
