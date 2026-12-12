//! Sizes in theme files: a small, deliberate subset of CSS.
//!
//! A size is always a string, so a theme maps onto an ATproto record (which
//! has no float type) and reads the way a stylesheet does:
//!
//! - `"13.5px"`: pixels.
//! - `"0.75rem"`: a multiple of the theme's `typography.baseSize`, not of a
//!   fixed 16 px, so a theme stays in proportion when its base size changes.
//! - `"1.4"`: a unitless multiplier, allowed only for `lineHeight`, where it
//!   multiplies that text's own size, as in CSS.
//! - `"0"` needs no unit.
//!
//! There is no `calc()`, `em` or `%`. Percentages belong to layout tokens
//! and resolve against their container at layout time, so they will come
//! with those rather than here.

use anyhow::{Result, bail};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Unit {
    Px,
    Rem,
    /// A bare number.
    None,
}

fn split(s: &str) -> Result<(f32, Unit)> {
    let s = s.trim();
    let (num, unit) = if let Some(n) = s.strip_suffix("px") {
        (n, Unit::Px)
    } else if let Some(n) = s.strip_suffix("rem") {
        (n, Unit::Rem)
    } else {
        (s, Unit::None)
    };
    // Plain decimals only: no sign, exponent, `inf` or `nan`.
    let digits = num.bytes().filter(u8::is_ascii_digit).count();
    let dots = num.bytes().filter(|&b| b == b'.').count();
    if digits == 0 || dots > 1 || digits + dots != num.len() {
        bail!("\"{s}\" is not a size; write it like \"14px\", \"13.5px\" or \"0.875rem\"");
    }
    Ok((num.parse()?, unit))
}

/// A length in pixels. `rem` is the theme's base size.
pub fn length(s: &str, rem: f32) -> Result<f32> {
    match split(s)? {
        (n, Unit::Px) => Ok(n),
        (n, Unit::Rem) => Ok(n * rem),
        (0., Unit::None) => Ok(0.),
        _ => bail!("\"{s}\" needs a unit: px or rem"),
    }
}

/// A length that can't be relative to anything: the base size itself.
pub fn absolute(s: &str) -> Result<f32> {
    match split(s)? {
        (n, Unit::Px) => Ok(n),
        _ => bail!("\"{s}\" must be in px, since rem is measured against it"),
    }
}

/// A line height in pixels; a unitless value multiplies `size`.
pub fn line_height(s: &str, size: f32, rem: f32) -> Result<f32> {
    match split(s)? {
        (n, Unit::None) => Ok(n * size),
        _ => length(s, rem),
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Length,
    LineHeight,
    Other,
}

/// What a key in `section` holds. In `density` and `shape` everything is a
/// length; in `typography`, sizes and line heights are, while weights and
/// font names aren't.
fn slot(section: &str, key: &str) -> Slot {
    match (section, key) {
        ("density" | "shape", _) => Slot::Length,
        (_, "size" | "baseSize" | "readingSize") => Slot::Length,
        (_, "lineHeight") => Slot::LineHeight,
        _ => Slot::Other,
    }
}

/// Rejects bare numbers where the file should have written a size string.
pub fn check_strings(user: &Value, section: &str, path: &str) -> Result<()> {
    if let Value::Object(map) = user {
        for (key, v) in map {
            let here = format!("{path}.{key}");
            match (v, slot(section, key)) {
                (Value::Object(_), _) => check_strings(v, section, &here)?,
                (Value::Number(n), Slot::Length | Slot::LineHeight) => {
                    bail!("{here}: write sizes as strings with a unit, like \"{n}px\"")
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Replaces every size string under `value` with its pixel number. Values
/// that are already numbers came from the derived defaults and are kept.
pub fn to_pixels(value: &mut Value, section: &str, rem: f32, path: &str) -> Result<()> {
    let Value::Object(map) = value else {
        return Ok(());
    };
    let pixels = |n: f32| Value::from(f64::from(n));
    let ctx = |key: &str, e: anyhow::Error| e.context(format!("{path}.{key}"));
    // Lengths first, so a unitless line height can multiply the final size.
    for (key, v) in map.iter_mut() {
        let here = format!("{path}.{key}");
        match (&*v, slot(section, key)) {
            (Value::Object(_), _) => to_pixels(v, section, rem, &here)?,
            (Value::String(s), Slot::Length) => {
                let n = if key == "baseSize" {
                    absolute(s)
                } else {
                    length(s, rem)
                };
                *v = pixels(n.map_err(|e| ctx(key, e))?);
            }
            _ => {}
        }
    }
    let size = map.get("size").and_then(Value::as_f64).map(|n| n as f32);
    if let Some(v @ Value::String(_)) = map.get_mut("lineHeight") {
        let s = v.as_str().unwrap_or_default();
        let Some(size) = size else {
            bail!("{path}.lineHeight: no size to multiply");
        };
        *v = pixels(line_height(s, size, rem).map_err(|e| ctx("lineHeight", e))?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_subset() {
        assert_eq!(length("13.5px", 14.).unwrap(), 13.5);
        assert_eq!(length("0.5rem", 14.).unwrap(), 7.);
        assert_eq!(length(".5rem", 16.).unwrap(), 8.);
        assert_eq!(length("0", 14.).unwrap(), 0.);
        assert_eq!(line_height("1.5", 16., 14.).unwrap(), 24.);
        assert_eq!(line_height("20px", 16., 14.).unwrap(), 20.);
        assert_eq!(absolute("15px").unwrap(), 15.);
    }

    #[test]
    fn rejects_the_rest() {
        for bad in [
            "14",
            "14em",
            "50%",
            "-2px",
            "1e2px",
            "px",
            "1.2.3px",
            "calc(1px)",
            "NaNpx",
        ] {
            assert!(length(bad, 14.).is_err(), "{bad}");
        }
        assert!(absolute("1rem").is_err());
    }
}
