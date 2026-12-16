//! Projects our tokens onto gpui-component's theme, so the stock widgets we
//! still use (tooltips, scrollbars, resize handles, popovers, `TextView`
//! markdown) match our own components. The title band, status bar, sidebar,
//! list rows and reader are our own and read the tokens directly. gpui-component then pushes its theme down to
//! gpui-base's semantic tokens.
//!
//! The projection is written as gpui-component's own theme config (its JSON
//! keys) and applied with `apply_config`, which derives every colour we
//! don't name from its defaults for that mode. That keeps this list short
//! and the mapping readable: one line per stock role we take over.

use std::rc::Rc;

use gpui_kit::component::{Theme, ThemeConfig};
use gpui_kit::*;
use serde_json::{Map, Value, json};

use super::color::hex as hex_string;
use super::tokens::{Appearance, TextStyle, Tokens};

fn hex(color: Hsla) -> Value {
    Value::String(hex_string(color))
}

pub fn config(t: &Tokens) -> ThemeConfig {
    let c = &t.colors;
    let k = &t.components;
    let mut colors = Map::new();
    let mut set = |key: &str, color: Hsla| {
        colors.insert(key.into(), hex(color));
    };

    set("background", c.surface.app);
    set("foreground", c.text.primary);
    set("caret", c.text.primary);
    set("border", c.border.default);
    set("input.border", c.border.default);
    set("ring", c.border.focus);
    set("link", c.text.link);

    set("muted.background", c.surface.muted);
    set("muted.foreground", c.text.secondary);
    // Ghost button and menu item hover, and the palette's highlighted row:
    // the selection tint, as the message list's selected row. The hover wash
    // (4% ink) was too faint to find the palette's row on some screens.
    set("accent.background", c.state.selected);
    set("accent.foreground", c.text.primary);
    set("primary.background", t.palette.accent);
    set("primary.foreground", c.text.on_accent);
    set("popover.background", c.surface.raised);
    set("popover.foreground", c.text.primary);
    set("overlay", c.surface.scrim);
    set("selection.background", c.state.text_selection);

    set("title_bar.background", k.title_bar.background);
    set("title_bar.border", k.title_bar.border);
    set("sidebar.background", k.sidebar.background);
    set("sidebar.foreground", k.sidebar.text);
    set("sidebar.accent.background", k.sidebar.selected);
    set("sidebar.accent.foreground", k.sidebar.selected_text);
    set("sidebar.border", k.sidebar.border);
    set("list.background", k.message_list.background);
    set("list.hover.background", k.message_list.hover);
    set("list.active.background", k.message_list.selected);

    set("danger.background", c.status.critical);
    set("warning.background", c.status.caution);
    set("success.background", c.status.positive);

    let fonts = &t.typography.fonts;
    let mut config = json!({
        "name": t.name,
        "mode": match t.appearance {
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        },
        // `font.size` is left at gpui-component's 16px: it is the rem base,
        // and our text sizes come from roles, not rems.
        "font.family": fonts.ui,
        "radius": f32::from(t.shape.radius_md).round() as usize,
        "radius.lg": f32::from(t.shape.radius_lg).round() as usize,
        "colors": colors,
    });
    if let Some(mono) = &fonts.mono {
        config["mono_font.family"] = json!(mono);
    }
    serde_json::from_value(config).expect("gpui-component accepts the theme config")
}

/// Makes `active` the current theme for the stock widgets and installs
/// `other` as the theme for the opposite mode.
pub fn apply(active: &Tokens, other: &Tokens, cx: &mut App) {
    let (active_config, other_config) = (Rc::new(config(active)), Rc::new(config(other)));
    Theme::update(cx, |theme| {
        theme.apply_config(&other_config);
        theme.apply_config(&active_config);
    });

    // gpui-component projects only fonts and the base size onto gpui-base's
    // type scale; give it ours. `Theme::update` above rebuilt it, so this
    // has to come after.
    let base = gpui_kit::base::Theme::global_mut(cx);
    let typo = &mut base.tokens.typography;
    let ty = &active.typography;
    typo.sans = ty.fonts.ui.clone();
    if let Some(mono) = &ty.fonts.mono {
        typo.mono = mono.clone();
    }
    let assign = |token: &mut gpui_kit::base::TextStyleToken, role: &TextStyle| {
        token.size = role.size;
        token.line_height = role.line_height;
        token.weight = role.weight;
    };
    assign(&mut typo.xs, &ty.ui.caption);
    assign(&mut typo.sm, &ty.ui.body);
    assign(&mut typo.md, &ty.reader.body);
    assign(&mut typo.xl, &ty.reader.subject);
}
