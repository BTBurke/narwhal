//! Themes: semantic tokens loaded from data files.
//!
//! A theme is one JSON file (see [`tokens`] for the format). The app ships a
//! light and a dark one in `crates/app/themes/`, embedded at build time.
//! With `MAIL_THEME_DIR` set (`just theme-dev`), both are read from that
//! directory instead and re-applied whenever a file changes, so a palette
//! can be tuned while the app runs.
//!
//! Our own components read the active tokens with [`ActiveTokens::tokens`];
//! `component.rs` hands the same tokens to the stock widgets.

mod component;
pub mod tokens;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use gpui_kit::*;

pub use tokens::{Appearance, TextRole, Tokens};

const LIGHT: &str = include_str!("../../themes/light.json");
const DARK: &str = include_str!("../../themes/dark.json");
const FILES: [&str; 2] = ["light.json", "dark.json"];

pub struct AppTheme {
    light: Rc<Tokens>,
    dark: Rc<Tokens>,
    appearance: Appearance,
}

impl Global for AppTheme {}

impl AppTheme {
    pub fn active(&self) -> &Rc<Tokens> {
        match self.appearance {
            Appearance::Light => &self.light,
            Appearance::Dark => &self.dark,
        }
    }

    fn inactive(&self) -> &Rc<Tokens> {
        match self.appearance {
            Appearance::Light => &self.dark,
            Appearance::Dark => &self.light,
        }
    }
}

pub trait ActiveTokens {
    fn tokens(&self) -> &Tokens;
}

impl ActiveTokens for App {
    fn tokens(&self) -> &Tokens {
        self.global::<AppTheme>().active()
    }
}

fn parse(source: &str, expect: Appearance) -> Result<Tokens> {
    let tokens: Tokens = serde_json::from_str(source)?;
    anyhow::ensure!(
        tokens.appearance == expect,
        "theme \"{}\" is {:?}, expected {expect:?}",
        tokens.name,
        tokens.appearance
    );
    Ok(tokens)
}

pub(crate) fn builtin() -> (Tokens, Tokens) {
    (
        parse(LIGHT, Appearance::Light).expect("built-in light theme"),
        parse(DARK, Appearance::Dark).expect("built-in dark theme"),
    )
}

fn load_dir(dir: &Path) -> Result<(Tokens, Tokens)> {
    let read = |name: &str, expect| -> Result<Tokens> {
        let path = dir.join(name);
        let source = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        parse(&source, expect).with_context(|| format!("in {}", path.display()))
    };
    Ok((
        read(FILES[0], Appearance::Light)?,
        read(FILES[1], Appearance::Dark)?,
    ))
}

/// Loads the themes and applies the one matching the OS appearance. Call
/// after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    let dir = std::env::var_os("MAIL_THEME_DIR").map(PathBuf::from);
    let (light, dark) = match dir.as_deref().map(load_dir) {
        Some(Ok(pair)) => pair,
        Some(Err(err)) => {
            eprintln!("theme: {err:#}; using the built-in themes");
            builtin()
        }
        None => builtin(),
    };
    let appearance = match cx.window_appearance() {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
    };
    cx.set_global(AppTheme {
        light: Rc::new(light),
        dark: Rc::new(dark),
        appearance,
    });
    apply(cx);
    if let Some(dir) = dir {
        watch(dir, cx);
    }
}

fn apply(cx: &mut App) {
    let theme = cx.global::<AppTheme>();
    let (active, inactive) = (theme.active().clone(), theme.inactive().clone());
    component::apply(&active, &inactive, cx);
    cx.refresh_windows();
}

fn modified(dir: &Path) -> Vec<Option<SystemTime>> {
    FILES
        .iter()
        .map(|name| {
            std::fs::metadata(dir.join(name))
                .and_then(|m| m.modified())
                .ok()
        })
        .collect()
}

/// Polls the theme files and re-applies them when one changes. A file that
/// doesn't parse is reported and the running theme kept.
fn watch(dir: PathBuf, cx: &mut App) {
    eprintln!("theme: watching {}", dir.display());
    cx.spawn(async move |cx| {
        let mut seen = modified(&dir);
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let now = modified(&dir);
            if now == seen {
                continue;
            }
            seen = now;
            match load_dir(&dir) {
                Ok((light, dark)) => cx.update(|cx| {
                    let theme = cx.global_mut::<AppTheme>();
                    theme.light = Rc::new(light);
                    theme.dark = Rc::new(dark);
                    apply(cx);
                    eprintln!("theme: reloaded");
                }),
                Err(err) => eprintln!("theme: {err:#}"),
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{builtin, component};

    #[test]
    fn built_in_themes_parse_and_project() {
        let (light, dark) = builtin();
        for tokens in [&light, &dark] {
            component::config(tokens);
        }
    }
}
