//! Turns a theme file into a full [`Tokens`]: each layer is derived from the
//! one before it, then whatever the file sets in that layer is laid over
//! the derived values. A file can therefore be as small as
//!
//! ```json
//! { "name": "Moss", "appearance": "dark", "palette": { "accent": "#7fb069" } }
//! ```
//!
//! and every other token follows from the defaults and that one colour.
//!
//! Derived text colours are pushed to WCAG AA against the surfaces they sit
//! on. Values a file sets are used as written; [`check`] reports any that
//! fall short.

use anyhow::{Context as _, Result, bail};
use gpui_kit::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::color::{Scope, alpha, contrast, ensure, hex, mix, on, over, parse};
use super::tokens::TextStyle;
use super::tokens::*;
use super::units;

/// User settings that shape the resolved tokens but aren't part of a theme.
#[derive(Clone, Copy, Debug)]
pub struct Adjust {
    /// 1.0 is the theme's own sizes.
    pub text_scale: f32,
}

impl Default for Adjust {
    fn default() -> Self {
        Self { text_scale: 1. }
    }
}

fn rgb(hex: &str) -> Hsla {
    Rgba::try_from(hex).expect("built-in colour").into()
}

const PALETTE_KEYS: [&str; 12] = [
    "ground",
    "ink",
    "chrome",
    "chromeInk",
    "band",
    "bandInk",
    "accent",
    "signal",
    "identity",
    "critical",
    "caution",
    "positive",
];

/// The palette, in dependency order: a key's default may use any key before
/// it, so `band` falls back to `chrome` and `signal` to `accent`.
fn palette(user: Option<&Value>, dark: bool) -> Result<(Palette, Scope)> {
    let user = match user {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => bail!("palette must be an object"),
    };
    if let Some(unknown) = user.keys().find(|k| !PALETTE_KEYS.contains(&k.as_str())) {
        bail!(
            "palette has no key \"{unknown}\"; known: {}",
            PALETTE_KEYS.join(", ")
        );
    }
    let mut scope = Scope::new();
    for key in PALETTE_KEYS {
        let color = match user.get(key) {
            Some(Value::String(expr)) => {
                parse(expr, &scope).with_context(|| format!("palette.{key}"))?
            }
            Some(_) => bail!("palette.{key} must be a colour string"),
            None => default_palette(key, &scope, dark),
        };
        scope.insert(key.to_owned(), color);
    }
    let p = |k: &str| scope[k];
    Ok((
        Palette {
            ground: p("ground"),
            ink: p("ink"),
            chrome: p("chrome"),
            chrome_ink: p("chromeInk"),
            band: p("band"),
            band_ink: p("bandInk"),
            accent: p("accent"),
            signal: p("signal"),
            identity: p("identity"),
            critical: p("critical"),
            caution: p("caution"),
            positive: p("positive"),
        },
        scope,
    ))
}

fn default_palette(key: &str, s: &Scope, dark: bool) -> Hsla {
    let (black, white) = (rgb("#0b0f14"), rgb("#ffffff"));
    match (key, dark) {
        ("ground", false) => rgb("#ffffff"),
        ("ground", true) => rgb("#16191e"),
        ("ink", false) => rgb("#1a2029"),
        ("ink", true) => rgb("#e7eaee"),
        ("chrome", false) => mix(s["ground"], s["ink"], 0.05),
        ("chrome", true) => mix(s["ground"], black, 0.3),
        ("chromeInk", _) => on(s["chrome"], s["ink"], white),
        ("band", _) => s["chrome"],
        ("bandInk", _) => on(s["band"], s["chromeInk"], white),
        ("accent", false) => rgb("#2563c9"),
        ("accent", true) => rgb("#6aa2f0"),
        ("signal", _) | ("identity", _) => s["accent"],
        ("critical", false) => rgb("#c8372d"),
        ("critical", true) => rgb("#f0786b"),
        ("caution", false) => rgb("#a86b00"),
        ("caution", true) => rgb("#e0a640"),
        ("positive", false) => rgb("#2f7d4f"),
        ("positive", true) => rgb("#5cc28a"),
        _ => unreachable!("every palette key has a default"),
    }
}

trait MaxContrast {
    /// `self` unless `other` reads better on `bg`.
    fn max_contrast(self, bg: Hsla, other: Hsla) -> Hsla;
}

impl MaxContrast for Hsla {
    fn max_contrast(self, bg: Hsla, other: Hsla) -> Hsla {
        if contrast(other, bg) > contrast(self, bg) {
            other
        } else {
            self
        }
    }
}

/// The first of `candidates` that reaches AA on `bg`, else whichever reads
/// best.
fn readable(bg: Hsla, candidates: &[Hsla]) -> Hsla {
    candidates
        .iter()
        .copied()
        .find(|c| contrast(*c, bg) >= 4.5)
        .unwrap_or_else(|| {
            candidates
                .iter()
                .copied()
                .fold(candidates[0], |best, c| best.max_contrast(bg, c))
        })
}

fn derive_colors(p: &Palette, dark: bool) -> Colors {
    let (g, ink) = (p.ground, p.ink);
    let muted = mix(g, ink, if dark { 0.10 } else { 0.06 });
    let selected = alpha(p.accent, if dark { 0.28 } else { 0.14 });
    let hover = alpha(ink, if dark { 0.06 } else { 0.04 });
    let secondary = ensure(
        mix(ink, g, 0.38),
        &[g, muted, over(selected, g), over(hover, g)],
        4.5,
    );
    Colors {
        surface: Surfaces {
            app: g,
            chrome: p.chrome,
            title_bar: p.band,
            raised: if dark { mix(g, ink, 0.06) } else { g },
            muted,
            scrim: alpha(rgb("#000000"), if dark { 0.5 } else { 0.25 }),
        },
        text: TextColors {
            primary: ink,
            secondary,
            tertiary: ensure(mix(ink, g, 0.55), &[g], 3.0),
            on_accent: on(p.accent, rgb("#0b0f14"), rgb("#ffffff")),
            on_chrome: p.chrome_ink,
            on_chrome_secondary: ensure(mix(p.chrome_ink, p.chrome, 0.35), &[p.chrome], 4.5),
            link: ensure(p.accent, &[g], 4.5),
        },
        border: Borders {
            default: mix(g, ink, if dark { 0.16 } else { 0.12 }),
            subtle: mix(g, ink, if dark { 0.10 } else { 0.07 }),
            chrome: mix(p.chrome, p.chrome_ink, 0.12),
            focus: ensure(p.accent, &[g, p.chrome], 3.0),
        },
        state: States {
            hover,
            selected,
            selected_edge: p.accent,
            chrome_hover: alpha(p.chrome_ink, 0.07),
            chrome_selected: alpha(p.accent, if dark { 0.30 } else { 0.16 }),
            text_selection: alpha(p.accent, 0.30),
        },
        mail: MailColors {
            unread: ensure(p.signal, &[g], 3.0),
            flag: ensure(p.caution, &[g], 3.0),
            identity: ensure(p.identity, &[g], 4.5),
        },
        status: StatusColors {
            critical: p.critical,
            caution: p.caution,
            positive: p.positive,
        },
    }
}

/// The brand's sea and sky (`brand/`), by day and by night.
fn derive_sign_in(c: &Colors, dark: bool) -> SignInTokens {
    let (navy, ice, ivory) = (rgb("#0b3a66"), rgb("#e6f0f7"), rgb("#fbf4e8"));
    let pick = |day: &str, night: &str| rgb(if dark { night } else { day });
    let sky = pick("#dff0fb", "#12314f");
    let (button, button_text) = if dark {
        (ivory, navy)
    } else {
        (navy, rgb("#ffffff"))
    };
    SignInTokens {
        sky,
        cloud: pick("#f6fbff", "#1a3f63"),
        sky_text: if dark { ice } else { navy },
        sky_secondary_text: pick("#2c5a85", "#b4cbe0"),
        error: ensure(c.status.critical, &[sky], 4.5),
        sea: pick("#1a5f9e", "#0f4c84"),
        sea_deep: pick("#0b3a66", "#061c33"),
        sea_text: ice,
        foam: pick("#ffffff", "#b9d3e8"),
        drift: pick("#b9d9f2", "#84a2c0"),
        field: c.surface.app,
        field_border: if dark { rgb("#84a2c0") } else { navy },
        button,
        button_text,
        button_hover: mix(button, button_text, 0.14),
        focus: if dark { ivory } else { rgb("#4aa3e8") },
    }
}

fn derive_components(c: &Colors, p: &Palette, dark: bool) -> Components {
    let white = rgb("#ffffff");
    let band = c.surface.title_bar;
    let band_text = readable(band, &[p.band_ink, c.text.primary, white, p.ink]);
    let band_secondary = ensure(mix(band_text, band, 0.25), &[band], 4.5);

    let chrome = c.surface.chrome;
    let chrome_text = readable(chrome, &[c.text.on_chrome, c.text.primary, white]);
    let chrome_selected = c.state.chrome_selected;
    let chrome_selected_text = readable(
        over(chrome_selected, chrome),
        &[chrome_text, white, c.text.primary],
    );

    let app = c.surface.app;
    // Day headers sit on a strip halfway between the list and the chrome,
    // so groups read as sections without heavier type.
    let day_strip = mix(app, chrome, 0.55);
    Components {
        sign_in: derive_sign_in(c, dark),
        title_bar: TitleBarTokens {
            background: band,
            text: band_text,
            secondary_text: band_secondary,
            icon: band_text,
            border: if contrast(band, app) < 1.2 {
                c.border.default
            } else {
                band
            },
            control_hover: alpha(band_text, 0.12),
            close_hover: mix(band, c.status.critical, 0.85),
            control_border: alpha(band_text, 0.30),
            search_background: alpha(band_text, 0.10),
            search_text: band_text,
            search_placeholder: band_secondary,
            // Bright yellow: it pops on the band, and stays clear of the
            // coral that means unread. Shown only in keyboard mode.
            pane_focus: ensure(rgb("#ffdd00"), &[band], 3.0),
        },
        sidebar: SidebarTokens {
            background: chrome,
            text: chrome_text,
            icon: chrome_text,
            count: ensure(c.text.on_chrome_secondary, &[chrome], 4.5),
            hover: c.state.chrome_hover,
            selected: chrome_selected,
            selected_text: chrome_selected_text,
            border: c.border.default,
        },
        message_list: MessageListTokens {
            background: app,
            divider: c.border.subtle,
            hover: c.state.hover,
            selected: c.state.selected,
            selected_edge: c.state.selected_edge,
            day_label: c.text.primary,
            day_detail: ensure(c.text.secondary, &[day_strip], 4.5),
            day_background: day_strip,
            day_border: c.border.subtle,
            read_dot: c.border.default,
            sender: c.text.primary,
            subject: c.text.primary,
            snippet: c.text.secondary,
            date: c.text.secondary,
            unread_date: c.text.primary,
            unread_dot: c.mail.unread,
            flag: c.mail.flag,
            identity: c.mail.identity,
            indicator: c.text.tertiary,
            count_background: c.surface.muted,
            count_text: ensure(c.text.secondary, &[c.surface.muted], 4.5),
        },
        reader: ReaderTokens {
            background: app,
            subject: c.text.primary,
            sender: c.text.primary,
            meta: c.text.secondary,
            body: c.text.primary,
            link: c.text.link,
            identity: c.mail.identity,
            rule: c.border.default,
            quote_text: c.text.primary,
            quote_rule: mix(app, p.accent, 0.45),
            attachment_border: c.border.default,
            border: c.border.default,
        },
        status_bar: StatusBarTokens {
            background: chrome,
            text: chrome_text,
            secondary_text: ensure(c.text.on_chrome_secondary, &[chrome], 4.5),
            icon: chrome_text,
            border: c.border.default,
            control_hover: c.state.chrome_hover,
            ok: ensure(c.status.positive, &[chrome], 4.5),
            busy: ensure(p.accent, &[chrome], 4.5),
            warning: ensure(c.status.caution, &[chrome], 4.5),
            error: ensure(c.status.critical, &[chrome], 4.5),
        },
        menu: MenuTokens {
            background: c.surface.raised,
            border: c.border.default,
            text: c.text.primary,
            heading: ensure(c.text.secondary, &[c.surface.raised], 4.5),
            hover: c.state.hover,
            check: ensure(c.text.link, &[c.surface.raised], 3.0),
            shortcut: ensure(c.text.secondary, &[c.surface.raised], 4.5),
        },
    }
}

/// Line height on a 4 px grid.
fn line(size: f32, ratio: f32) -> Pixels {
    px(((size * ratio) / 4.).round() * 4.)
}

fn text(size: f32, weight: f32, strong: f32) -> TextStyle {
    TextStyle {
        size: px(size),
        line_height: line(size, 1.4),
        weight: FontWeight(weight),
        strong_weight: FontWeight(strong),
    }
}

fn derive_typography(fonts: Fonts, base: f32, reading: f32) -> Typography {
    let b = base;
    Typography {
        fonts,
        base_size: px(base),
        reading_size: px(reading),
        ui: UiText {
            caption: text(b - 1., 400., 600.),
            body: text(b, 400., 600.),
            heading: text(b + 1., 600., 700.),
            label: text(b, 500., 600.),
            nav: text(b + 2., 400., 500.),
        },
        list: ListText {
            sender: text(b + 1., 400., 500.),
            subject: text(b, 400., 500.),
            snippet: text(b, 400., 400.),
            meta: text(b - 1., 400., 500.),
            compact: text(b, 400., 500.),
            count: TextStyle {
                line_height: px(16.),
                ..text(b - 2., 600., 600.)
            },
            initials: text(b, 600., 600.),
            initials_compact: TextStyle {
                line_height: px(12.),
                ..text(b - 4., 600., 600.)
            },
        },
        reader: ReaderText {
            subject: TextStyle {
                line_height: line(reading + 7., 1.3),
                ..text(reading + 7., 700., 700.)
            },
            sender: text(b + 1., 600., 700.),
            meta: text(b, 400., 600.),
            body: TextStyle {
                line_height: line(reading, 1.6),
                ..text(reading, 400., 600.)
            },
        },
    }
}

fn derive_density() -> Densities {
    Densities {
        comfortable: RowDensity {
            padding_x: px(14.),
            padding_y: px(10.),
            gutter: px(14.),
            dot: px(8.),
            avatar: px(32.),
            avatar_gap: px(12.),
            line_gap: px(0.),
            icon: px(14.),
            sender_column: px(0.),
        },
        compact: RowDensity {
            padding_x: px(12.),
            padding_y: px(8.),
            gutter: px(14.),
            dot: px(8.),
            avatar: px(0.),
            avatar_gap: px(8.),
            line_gap: px(0.),
            icon: px(13.),
            sender_column: px(156.),
        },
        sidebar_item_height: px(32.),
        title_bar_height: px(64.),
        status_bar_height: px(28.),
    }
}

fn derive_shape() -> Shape {
    Shape {
        radius_sm: px(4.),
        radius_md: px(8.),
        radius_lg: px(12.),
        hairline: px(1.),
        selected_edge: px(0.),
    }
}

fn derive_avatar(dark: bool) -> AvatarTone {
    if dark {
        AvatarTone {
            saturation: 35,
            lightness: 32,
            text: rgb("#e7edf6"),
        }
    } else {
        AvatarTone {
            saturation: 55,
            lightness: 87,
            text: rgb("#1b2a44"),
        }
    }
}

/// Every colour token under `value`, as `prefix.key` names.
fn flatten(value: &Value, prefix: &str, scope: &mut Scope) {
    if let Value::Object(map) = value {
        for (key, v) in map {
            let name = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            match v {
                Value::String(s) => {
                    if let Ok(c) = Rgba::try_from(s.as_str()) {
                        scope.insert(name, c.into());
                    }
                }
                Value::Object(_) => flatten(v, &name, scope),
                _ => {}
            }
        }
    }
}

/// Replaces `$token` references in a user layer with hex colours.
fn resolve_refs(value: &mut Value, scope: &Scope, path: &str) -> Result<()> {
    match value {
        Value::String(s) if s.starts_with('$') => {
            *s = hex(parse(s, scope).with_context(|| path.to_owned())?);
        }
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                resolve_refs(v, scope, &format!("{path}.{key}"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (key, v) in over {
                match base.get_mut(&key) {
                    Some(slot) => merge(slot, v),
                    // Unknown keys stay, so deserialising names them.
                    None => {
                        base.insert(key, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
}

/// `derived`, with the file's `section` laid over it.
fn layer<T: Serialize + DeserializeOwned>(
    derived: T,
    file: &Value,
    section: &str,
    scope: &Scope,
) -> Result<T> {
    layer_with(derived, file, section, scope, None)
}

/// [`layer`] for a section of sizes, written as CSS-style strings (see
/// `units.rs`); `rem` is the theme's base size.
fn layer_sized<T: Serialize + DeserializeOwned>(
    derived: T,
    file: &Value,
    section: &str,
    scope: &Scope,
    rem: f32,
) -> Result<T> {
    layer_with(derived, file, section, scope, Some(rem))
}

fn layer_with<T: Serialize + DeserializeOwned>(
    derived: T,
    file: &Value,
    section: &str,
    scope: &Scope,
    rem: Option<f32>,
) -> Result<T> {
    let Some(user) = file.get(section) else {
        return Ok(derived);
    };
    let mut user = user.clone();
    resolve_refs(&mut user, scope, section)?;
    if rem.is_some() {
        units::check_strings(&user, section, section)?;
    }
    let mut value = serde_json::to_value(derived)?;
    merge(&mut value, user);
    if let Some(rem) = rem {
        units::to_pixels(&mut value, section, rem, section)?;
    }
    serde_json::from_value(value).with_context(|| format!("in \"{section}\""))
}

pub fn resolve(source: &str, adjust: Adjust) -> Result<Tokens> {
    let file: Value = serde_json::from_str(source)?;
    let Value::Object(top) = &file else {
        bail!("a theme is a JSON object")
    };
    const SECTIONS: [&str; 10] = [
        "name",
        "appearance",
        "palette",
        "colors",
        "components",
        "typography",
        "density",
        "shape",
        "avatar",
        "$schema",
    ];
    if let Some(unknown) = top.keys().find(|k| !SECTIONS.contains(&k.as_str())) {
        bail!(
            "unknown section \"{unknown}\"; known: {}",
            SECTIONS[..9].join(", ")
        );
    }
    let name: SharedString = match file.get("name") {
        Some(Value::String(s)) => s.clone().into(),
        _ => bail!("a theme needs a \"name\""),
    };
    let appearance: Appearance = serde_json::from_value(
        file.get("appearance")
            .cloned()
            .context("a theme needs an \"appearance\": \"light\" or \"dark\"")?,
    )?;
    let dark = appearance == Appearance::Dark;

    let (palette, mut scope) = palette(file.get("palette"), dark)?;

    let derived = derive_colors(&palette, dark);
    flatten(&serde_json::to_value(&derived)?, "", &mut scope);
    let colors = layer(derived, &file, "colors", &scope)?;
    flatten(&serde_json::to_value(&colors)?, "", &mut scope);

    let derived = derive_components(&colors, &palette, dark);
    let components = layer(derived, &file, "components", &scope)?;

    let typo = file.get("typography");
    let size = |key: &str, default: f32, read: &dyn Fn(&str) -> Result<f32>| -> Result<f32> {
        match typo.and_then(|t| t.get(key)) {
            None => Ok(default),
            Some(Value::String(s)) => read(s).with_context(|| format!("typography.{key}")),
            Some(v) => {
                bail!("typography.{key}: write sizes as strings with a unit, like \"{v}px\"")
            }
        }
    };
    let base = size("baseSize", 14., &units::absolute)?;
    let reading = size("readingSize", 15., &|s| units::length(s, base))?;
    let fonts = Fonts {
        // Bundled with the app (assets/fonts), so both platforms match.
        ui: "Inter".into(),
        reading: "Inter".into(),
        display: "Fredoka".into(),
        mono: None,
    };
    let fonts = layer(fonts, typo.unwrap_or(&Value::Null), "fonts", &scope)?;
    let mut typography = layer_sized(
        derive_typography(fonts, base, reading),
        &file,
        "typography",
        &scope,
        base,
    )?;
    let mut density = layer_sized(derive_density(), &file, "density", &scope, base)?;
    let shape = layer_sized(derive_shape(), &file, "shape", &scope, base)?;
    let avatar = layer(derive_avatar(dark), &file, "avatar", &scope)?;

    scale(&mut typography, &mut density, adjust.text_scale);

    Ok(Tokens {
        name,
        appearance,
        palette,
        colors,
        components,
        typography,
        density,
        shape,
        avatar,
    })
}

/// Scales text and the spacing around it. Line heights and row spacing are
/// rounded to whole pixels so rows stay crisp.
fn scale(t: &mut Typography, d: &mut Densities, s: f32) {
    if (s - 1.).abs() < f32::EPSILON {
        return;
    }
    let round = |p: Pixels| px((f32::from(p) * s).round());
    for role in [
        &mut t.ui.caption,
        &mut t.ui.body,
        &mut t.ui.heading,
        &mut t.ui.label,
        &mut t.ui.nav,
        &mut t.list.sender,
        &mut t.list.subject,
        &mut t.list.snippet,
        &mut t.list.meta,
        &mut t.list.compact,
        &mut t.list.count,
        &mut t.list.initials,
        &mut t.list.initials_compact,
        &mut t.reader.subject,
        &mut t.reader.sender,
        &mut t.reader.meta,
        &mut t.reader.body,
    ] {
        role.size = px(f32::from(role.size) * s);
        role.line_height = round(role.line_height);
    }
    for row in [&mut d.comfortable, &mut d.compact] {
        row.padding_x = round(row.padding_x);
        row.padding_y = round(row.padding_y);
        row.gutter = round(row.gutter);
        row.dot = round(row.dot);
        row.avatar = round(row.avatar);
        row.avatar_gap = round(row.avatar_gap);
        row.line_gap = round(row.line_gap);
        row.icon = round(row.icon);
        row.sender_column = round(row.sender_column);
    }
    d.sidebar_item_height = round(d.sidebar_item_height);
    d.title_bar_height = round(d.title_bar_height);
    d.status_bar_height = round(d.status_bar_height);
}

/// Text and indicator pairs below WCAG AA (4.5:1 for text, 3:1 for marks
/// and focus), each as "role on surface: ratio".
pub fn check(t: &Tokens) -> Vec<String> {
    let c = &t.components;
    let (tb, sb, ml, rd) = (&c.title_bar, &c.sidebar, &c.message_list, &c.reader);
    let selected_row = over(ml.selected, ml.background);
    let hover_row = over(ml.hover, ml.background);
    let selected_folder = over(sb.selected, sb.background);
    let si = &c.sign_in;
    let pairs: [(&str, Hsla, Hsla, f32); 36] = [
        ("signIn.skyText", si.sky_text, si.sky, 4.5),
        (
            "signIn.skySecondaryText",
            si.sky_secondary_text,
            si.sky,
            4.5,
        ),
        ("signIn.error", si.error, si.sky, 4.5),
        ("signIn.seaText", si.sea_text, si.sea, 4.5),
        ("signIn.buttonText", si.button_text, si.button, 4.5),
        ("signIn.fieldBorder", si.field_border, si.sky, 3.0),
        ("titleBar.text", tb.text, tb.background, 4.5),
        (
            "titleBar.secondaryText",
            tb.secondary_text,
            tb.background,
            4.5,
        ),
        (
            "titleBar.searchPlaceholder",
            tb.search_placeholder,
            over(tb.search_background, tb.background),
            4.5,
        ),
        ("sidebar.text", sb.text, sb.background, 4.5),
        ("sidebar.count", sb.count, sb.background, 4.5),
        (
            "sidebar.selectedText",
            sb.selected_text,
            selected_folder,
            4.5,
        ),
        ("messageList.sender", ml.sender, ml.background, 4.5),
        ("messageList.snippet", ml.snippet, ml.background, 4.5),
        (
            "messageList.snippet (selected)",
            ml.snippet,
            selected_row,
            4.5,
        ),
        ("messageList.snippet (hover)", ml.snippet, hover_row, 4.5),
        ("messageList.date", ml.date, ml.background, 4.5),
        ("messageList.dayLabel", ml.day_label, ml.day_background, 4.5),
        (
            "messageList.dayDetail",
            ml.day_detail,
            ml.day_background,
            4.5,
        ),
        ("messageList.identity", ml.identity, ml.background, 3.0),
        ("messageList.unreadDot", ml.unread_dot, ml.background, 3.0),
        ("messageList.flag", ml.flag, ml.background, 3.0),
        ("messageList.indicator", ml.indicator, ml.background, 3.0),
        (
            "messageList.countText",
            ml.count_text,
            ml.count_background,
            4.5,
        ),
        ("reader.body", rd.body, rd.background, 4.5),
        ("reader.meta", rd.meta, rd.background, 4.5),
        ("reader.identity", rd.identity, rd.background, 4.5),
        ("menu.heading", c.menu.heading, c.menu.background, 4.5),
        ("menu.shortcut", c.menu.shortcut, c.menu.background, 4.5),
        (
            "statusBar.secondaryText",
            t.components.status_bar.secondary_text,
            t.components.status_bar.background,
            4.5,
        ),
        (
            "statusBar.ok",
            t.components.status_bar.ok,
            t.components.status_bar.background,
            4.5,
        ),
        (
            "statusBar.busy",
            t.components.status_bar.busy,
            t.components.status_bar.background,
            4.5,
        ),
        (
            "statusBar.warning",
            t.components.status_bar.warning,
            t.components.status_bar.background,
            4.5,
        ),
        (
            "statusBar.error",
            t.components.status_bar.error,
            t.components.status_bar.background,
            4.5,
        ),
        (
            "border.focus",
            t.colors.border.focus,
            t.colors.surface.app,
            3.0,
        ),
        (
            "titleBar.paneFocus",
            t.components.title_bar.pane_focus,
            t.components.title_bar.background,
            3.0,
        ),
    ];
    pairs
        .iter()
        .filter_map(|(name, fg, bg, min)| {
            let ratio = contrast(*fg, *bg);
            (ratio + 0.005 < *min).then(|| format!("{name}: {ratio:.2}:1 (needs {min}:1)"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Adjust, check, resolve};

    #[test]
    fn a_minimal_theme_resolves_and_reads() {
        for appearance in ["light", "dark"] {
            let source = format!(
                r##"{{ "name": "Moss", "appearance": "{appearance}", "palette": {{ "accent": "#7fb069" }} }}"##
            );
            let t = resolve(&source, Adjust::default()).unwrap();
            assert!(check(&t).is_empty(), "{appearance}: {:?}", check(&t));
        }
    }

    #[test]
    fn references_and_overrides_cascade() {
        let t = resolve(
            r##"{ "name": "T", "appearance": "light",
                 "palette": { "accent": "#aa0000" },
                 "colors": { "state": { "selected": "$accent/20" } },
                 "components": { "messageList": { "dayLabel": "$text.secondary" } } }"##,
            Adjust::default(),
        )
        .unwrap();
        let sel = t.components.message_list.selected;
        assert!((sel.a - 0.2).abs() < 0.01);
        assert_eq!(t.components.message_list.day_label, t.colors.text.secondary);
    }

    #[test]
    fn typos_are_reported() {
        let err = resolve(
            r##"{ "name": "T", "appearance": "light", "colors": { "text": { "primery": "#000000" } } }"##,
            Adjust::default(),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("primery"), "{err:#}");
        assert!(
            resolve(
                r#"{ "name": "T", "appearance": "light", "pallete": {} }"#,
                Adjust::default()
            )
            .is_err()
        );
    }

    #[test]
    fn sizes_are_css_strings() {
        let t = resolve(
            r#"{ "name": "T", "appearance": "light",
                 "typography": { "baseSize": "16px", "readingSize": "1.0625rem",
                   "list": { "sender": { "size": "13.5px", "lineHeight": "1.5" },
                             "subject": { "lineHeight": "1.25rem" } } },
                 "density": { "comfortable": { "paddingY": "0.5rem" } },
                 "shape": { "radiusMd": "0" } }"#,
            Adjust::default(),
        )
        .unwrap();
        let px = |p| f32::from(p);
        assert_eq!(px(t.typography.reading_size), 17.);
        assert_eq!(px(t.typography.list.sender.size), 13.5);
        assert_eq!(px(t.typography.list.sender.line_height), 20.25);
        assert_eq!(px(t.typography.list.subject.line_height), 20.);
        assert_eq!(px(t.density.comfortable.padding_y), 8.);
        assert_eq!(px(t.shape.radius_md), 0.);
    }

    #[test]
    fn bad_sizes_are_reported() {
        for (body, needle) in [
            (r#""shape": { "radiusMd": 8 }"#, "shape.radiusMd"),
            (r#""typography": { "baseSize": 14 }"#, "typography.baseSize"),
            (r#""typography": { "baseSize": "1rem" }"#, "must be in px"),
            (
                r#""density": { "compact": { "gutter": "14" } }"#,
                "needs a unit",
            ),
            (
                r#""typography": { "ui": { "body": { "size": "1em" } } }"#,
                "typography.ui.body.size",
            ),
        ] {
            let src = format!(r#"{{ "name": "T", "appearance": "light", {body} }}"#);
            let err = format!("{:#}", resolve(&src, Adjust::default()).unwrap_err());
            assert!(err.contains(needle), "{body}: {err}");
        }
    }

    #[test]
    fn text_scale_grows_rows() {
        let src = r#"{ "name": "T", "appearance": "light" }"#;
        let a = resolve(src, Adjust::default()).unwrap();
        let b = resolve(src, Adjust { text_scale: 1.25 }).unwrap();
        assert!(b.typography.list.sender.line_height > a.typography.list.sender.line_height);
        assert!(b.density.comfortable.padding_y > a.density.comfortable.padding_y);
    }
}
