//! Themes: semantic tokens loaded from data files.
//!
//! A theme is one JSON file; `tokens.rs` describes the layers and
//! `resolve.rs` how a file that sets only some of them is completed. Sizes
//! are written as CSS-style strings (`"13.5px"`, `"0.875rem"`); `units.rs`
//! has the grammar. The app ships a light and a dark theme in
//! `crates/narwhal/themes/`, embedded at build time. With `MAIL_THEME_DIR` set (`just theme-dev`), both are read
//! from that directory instead and re-applied whenever a file changes, so a
//! palette can be tuned while the app runs.
//!
//! Two user settings sit beside the themes: which appearance to use
//! (follow the OS, or always light or dark) and a text scale.
//!
//! Our own components read the active tokens with [`ActiveTokens::tokens`];
//! `component.rs` hands the same tokens to the stock widgets.

pub mod color;
mod component;
mod resolve;
pub mod tokens;
mod units;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

pub use resolve::Adjust;
pub use tokens::{Appearance, TextRole, Tokens};

const LIGHT: &str = include_str!("../../themes/light.json");
const DARK: &str = include_str!("../../themes/dark.json");
const FILES: [&str; 2] = ["light.json", "dark.json"];

/// Which theme to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceSetting {
    /// Follow the OS, live.
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceSetting {
    /// System → the opposite of what the OS shows now → back to System.
    pub fn next(self, os: Appearance) -> Self {
        match (self, os) {
            (Self::System, Appearance::Light) => Self::Dark,
            (Self::System, Appearance::Dark) => Self::Light,
            _ => Self::System,
        }
    }
}

pub const TEXT_SCALE_MIN: u16 = 80;
pub const TEXT_SCALE_MAX: u16 = 160;
pub const TEXT_SCALE_STEP: u16 = 10;

struct Sources {
    light: String,
    dark: String,
}

pub struct AppTheme {
    sources: Sources,
    light: Rc<Tokens>,
    dark: Rc<Tokens>,
    setting: AppearanceSetting,
    os: Appearance,
    /// Percent.
    text_scale: u16,
}

impl Global for AppTheme {}

impl AppTheme {
    pub fn appearance(&self) -> Appearance {
        match self.setting {
            AppearanceSetting::System => self.os,
            AppearanceSetting::Light => Appearance::Light,
            AppearanceSetting::Dark => Appearance::Dark,
        }
    }

    pub fn setting(&self) -> AppearanceSetting {
        self.setting
    }

    pub fn os(&self) -> Appearance {
        self.os
    }

    pub fn active(&self) -> &Rc<Tokens> {
        match self.appearance() {
            Appearance::Light => &self.light,
            Appearance::Dark => &self.dark,
        }
    }

    fn inactive(&self) -> &Rc<Tokens> {
        match self.appearance() {
            Appearance::Light => &self.dark,
            Appearance::Dark => &self.light,
        }
    }

    fn adjust(&self) -> Adjust {
        Adjust {
            text_scale: f32::from(self.text_scale) / 100.,
        }
    }
}

pub trait ActiveTokens {
    fn tokens(&self) -> &Tokens;
}

/// A theme font as the text system should be asked for it: the platform
/// UI font (`.SystemUIFont`) becomes the installed family gpui-component
/// resolved it to, so every weight of that family is found.
pub fn font(name: &SharedString, cx: &App) -> SharedString {
    if name.as_ref() == ".SystemUIFont" {
        gpui_kit::component::ActiveTheme::theme(cx)
            .font_family
            .clone()
    } else {
        name.clone()
    }
}

impl ActiveTokens for App {
    fn tokens(&self) -> &Tokens {
        self.global::<AppTheme>().active()
    }
}

fn parse(source: &str, expect: Appearance, adjust: Adjust) -> Result<Tokens> {
    let tokens = resolve::resolve(source, adjust)?;
    anyhow::ensure!(
        tokens.appearance == expect,
        "theme \"{}\" is {:?}, expected {expect:?}",
        tokens.name,
        tokens.appearance
    );
    for problem in resolve::check(&tokens) {
        tracing::warn!(theme = %tokens.name, problem = %problem, "low contrast");
    }
    Ok(tokens)
}

fn resolve_pair(sources: &Sources, adjust: Adjust) -> Result<(Tokens, Tokens)> {
    Ok((
        parse(&sources.light, Appearance::Light, adjust).context("light theme")?,
        parse(&sources.dark, Appearance::Dark, adjust).context("dark theme")?,
    ))
}

fn builtin_sources() -> Sources {
    Sources {
        light: LIGHT.to_owned(),
        dark: DARK.to_owned(),
    }
}

#[cfg(test)]
pub(crate) fn builtin() -> (Tokens, Tokens) {
    resolve_pair(&builtin_sources(), Adjust::default()).expect("built-in themes")
}

fn read_dir(dir: &Path) -> Result<Sources> {
    let read = |name: &str| -> Result<String> {
        let path = dir.join(name);
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
    };
    Ok(Sources {
        light: read(FILES[0])?,
        dark: read(FILES[1])?,
    })
}

pub fn os_appearance(appearance: WindowAppearance) -> Appearance {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
    }
}

fn load_builtin(adjust: Adjust) -> (Sources, (Tokens, Tokens)) {
    let s = builtin_sources();
    let pair = resolve_pair(&s, adjust).expect("built-in themes");
    (s, pair)
}

/// Loads the themes and applies the one the setting picks. Call after
/// `gpui_kit::init`.
pub fn init(setting: AppearanceSetting, text_scale: u16, cx: &mut App) {
    let dir = std::env::var_os("MAIL_THEME_DIR").map(PathBuf::from);
    let text_scale = text_scale.clamp(TEXT_SCALE_MIN, TEXT_SCALE_MAX);
    let adjust = Adjust {
        text_scale: f32::from(text_scale) / 100.,
    };
    let (sources, (light, dark)) = match &dir {
        Some(dir) => match read_dir(dir).and_then(|s| resolve_pair(&s, adjust).map(|p| (s, p))) {
            Ok(loaded) => loaded,
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "theme; using the built-in themes");
                load_builtin(adjust)
            }
        },
        None => load_builtin(adjust),
    };
    cx.set_global(AppTheme {
        sources,
        light: Rc::new(light),
        dark: Rc::new(dark),
        setting,
        os: os_appearance(cx.window_appearance()),
        text_scale,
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

/// The OS switched between light and dark.
pub fn set_os_appearance(os: Appearance, cx: &mut App) {
    let theme = cx.global_mut::<AppTheme>();
    if theme.os != os {
        theme.os = os;
        apply(cx);
    }
}

pub fn set_appearance(setting: AppearanceSetting, cx: &mut App) {
    cx.global_mut::<AppTheme>().setting = setting;
    apply(cx);
}

/// Sets the text scale (percent, clamped) and re-resolves both themes.
pub fn set_text_scale(percent: u16, cx: &mut App) -> u16 {
    let percent = percent.clamp(TEXT_SCALE_MIN, TEXT_SCALE_MAX);
    let theme = cx.global_mut::<AppTheme>();
    if theme.text_scale == percent {
        return percent;
    }
    theme.text_scale = percent;
    match resolve_pair(&theme.sources, theme.adjust()) {
        Ok((light, dark)) => {
            theme.light = Rc::new(light);
            theme.dark = Rc::new(dark);
            apply(cx);
        }
        Err(err) => tracing::warn!(error = %format!("{err:#}"), "theme"),
    }
    percent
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
/// doesn't resolve is reported and the running theme kept.
fn watch(dir: PathBuf, cx: &mut App) {
    tracing::info!(dir = %dir.display(), "theme watching");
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
            let sources = match read_dir(&dir) {
                Ok(s) => s,
                Err(err) => {
                    tracing::warn!(error = %format!("{err:#}"), "theme");
                    continue;
                }
            };
            cx.update(|cx| {
                let theme = cx.global_mut::<AppTheme>();
                match resolve_pair(&sources, theme.adjust()) {
                    Ok((light, dark)) => {
                        theme.sources = sources;
                        theme.light = Rc::new(light);
                        theme.dark = Rc::new(dark);
                        apply(cx);
                        tracing::info!("theme reloaded");
                    }
                    Err(err) => tracing::warn!(error = %format!("{err:#}"), "theme"),
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{builtin, component, resolve};

    #[test]
    fn built_in_themes_resolve_project_and_pass_contrast() {
        let (light, dark) = builtin();
        for tokens in [&light, &dark] {
            component::config(tokens);
            let problems = resolve::check(tokens);
            assert!(problems.is_empty(), "{}: {problems:#?}", tokens.name);
        }
    }
}
