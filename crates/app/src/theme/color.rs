//! Colour arithmetic for deriving tokens: mixing, WCAG contrast, and the
//! small expression language theme files may use instead of a hex value.
//!
//! A colour in a theme file is one of:
//!
//! - `"#rrggbb"` or `"#rrggbbaa"`
//! - `"$name"`: another token, by name. Palette keys are bare (`$accent`);
//!   semantic colours use their group (`$text.secondary`).
//! - `"$name/NN"`: that token at NN percent opacity (`$ink/8`).
//!
//! Opacities are whole percentages so a theme stays integer-only, which an
//! ATproto lexicon needs.

use std::collections::HashMap;

use anyhow::{Context as _, Result, bail};
use gpui_kit::component::Colorize as _;
use gpui_kit::*;

/// `amount` of `b` over `a`, mixed in OKLab.
pub fn mix(a: Hsla, b: Hsla, amount: f32) -> Hsla {
    a.mix_oklab(b, 1. - amount.clamp(0., 1.))
}

pub fn alpha(c: Hsla, a: f32) -> Hsla {
    Hsla { a, ..c }
}

/// `fg` painted over an opaque `bg`.
pub fn over(fg: Hsla, bg: Hsla) -> Hsla {
    if fg.a >= 1. {
        return fg;
    }
    let (f, b) = (Rgba::from(fg), Rgba::from(bg));
    let blend = |x: f32, y: f32| x * fg.a + y * (1. - fg.a);
    Rgba {
        r: blend(f.r, b.r),
        g: blend(f.g, b.g),
        b: blend(f.b, b.b),
        a: 1.,
    }
    .into()
}

fn luminance(c: Hsla) -> f32 {
    let c = Rgba::from(c);
    let channel = |v: f32| {
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

/// WCAG 2 contrast ratio of `fg` (composited) on an opaque `bg`.
pub fn contrast(fg: Hsla, bg: Hsla) -> f32 {
    let (a, b) = (luminance(over(fg, bg)), luminance(bg));
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}

/// `fg`, moved away from `bg` in lightness until it reaches `min` contrast
/// on every one of `bgs`. Keeps hue and saturation, so an accent stays
/// recognisably itself.
pub fn ensure(fg: Hsla, bgs: &[Hsla], min: f32) -> Hsla {
    let ok = |c: Hsla| bgs.iter().all(|bg| contrast(c, *bg) >= min);
    if ok(fg) {
        return fg;
    }
    // Darken on light grounds, lighten on dark ones.
    let step = if luminance(bgs[0]) > 0.18 {
        -0.01
    } else {
        0.01
    };
    let mut c = Hsla {
        a: 1.,
        ..over(fg, bgs[0])
    };
    for _ in 0..100 {
        c.l = (c.l + step).clamp(0., 1.);
        if ok(c) || c.l <= 0. || c.l >= 1. {
            break;
        }
    }
    c
}

/// Black-ish or white-ish, whichever reads better on `bg`.
pub fn on(bg: Hsla, dark: Hsla, light: Hsla) -> Hsla {
    if contrast(dark, bg) >= contrast(light, bg) {
        dark
    } else {
        light
    }
}

pub fn hex(c: Hsla) -> String {
    let r = Rgba::from(c);
    let b = |v: f32| (v * 255.).round() as u8;
    if r.a >= 1. {
        format!("#{:02x}{:02x}{:02x}", b(r.r), b(r.g), b(r.b))
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", b(r.r), b(r.g), b(r.b), b(r.a))
    }
}

/// Named colours an expression may refer to.
pub type Scope = HashMap<String, Hsla>;

pub fn parse(expr: &str, scope: &Scope) -> Result<Hsla> {
    let expr = expr.trim();
    if let Some(reference) = expr.strip_prefix('$') {
        let (name, opacity) = match reference.split_once('/') {
            Some((name, pct)) => {
                let pct: u8 = pct
                    .trim()
                    .parse()
                    .with_context(|| format!("opacity in \"{expr}\" must be 0-100"))?;
                (name.trim(), Some(f32::from(pct.min(100)) / 100.))
            }
            None => (reference, None),
        };
        let Some(color) = scope.get(name) else {
            bail!("\"{expr}\" names no colour; known: {}", known(scope));
        };
        return Ok(match opacity {
            Some(a) => alpha(*color, color.a * a),
            None => *color,
        });
    }
    Ok(Rgba::try_from(expr)
        .with_context(|| format!("\"{expr}\" is not a colour"))?
        .into())
}

fn known(scope: &Scope) -> String {
    let mut names: Vec<_> = scope.keys().map(String::as_str).collect();
    names.sort_unstable();
    names.join(", ")
}

#[cfg(test)]
mod tests {
    use super::{Scope, contrast, ensure, hex, parse};
    use gpui_kit::{Hsla, Rgba};

    fn c(s: &str) -> Hsla {
        Rgba::try_from(s).unwrap().into()
    }

    #[test]
    fn contrast_matches_wcag() {
        assert!((contrast(c("#000000"), c("#ffffff")) - 21.).abs() < 0.01);
        assert!((contrast(c("#767676"), c("#ffffff")) - 4.54).abs() < 0.02);
    }

    #[test]
    fn ensure_reaches_the_target() {
        let fixed = ensure(c("#aaaaaa"), &[c("#ffffff")], 4.5);
        assert!(contrast(fixed, c("#ffffff")) >= 4.5);
        let fixed = ensure(c("#555555"), &[c("#111111")], 4.5);
        assert!(contrast(fixed, c("#111111")) >= 4.5);
    }

    #[test]
    fn expressions_resolve_names_and_opacity() {
        let mut scope = Scope::new();
        scope.insert("accent".into(), c("#2f6fb3"));
        assert_eq!(hex(parse("$accent", &scope).unwrap()), "#2f6fb3");
        assert_eq!(hex(parse("$accent/50", &scope).unwrap()), "#2f6fb380");
        assert_eq!(hex(parse("#123456", &scope).unwrap()), "#123456");
        assert!(parse("$nope", &scope).is_err());
    }
}
