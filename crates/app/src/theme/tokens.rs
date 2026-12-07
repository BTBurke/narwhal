//! The theme record: semantic design tokens as they are stored in a theme
//! file (`crates/app/themes/*.json`).
//!
//! Field names are camelCase and every value is a hex colour string or a
//! number, because these files will become ATproto records synced through
//! the PDS. Two things to settle before writing the lexicon: lexicons have no
//! float type, so fractional sizes and the avatar tone need another encoding,
//! and colours will want a string format constraint.
//!
//! Tokens name a role ("secondary text", "selected row"), never a widget.
//! Our components read them through [`super::ActiveTokens`]; the stock
//! gpui-component widgets get them through the projection in
//! `component.rs`.

use gpui_kit::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tokens {
    pub name: SharedString,
    pub appearance: Appearance,
    pub colors: Colors,
    pub avatar: AvatarTone,
    pub typography: Typography,
    pub radius: Radius,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Colors {
    pub surface: Surfaces,
    pub text: TextColors,
    /// The one brand colour: primary buttons, focus, links that want it.
    pub accent: Hsla,
    pub border: Borders,
    pub state: States,
    pub mail: MailColors,
    pub status: StatusColors,
}

/// What things sit on, from the window canvas up.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Surfaces {
    /// The window canvas: message list and reading pane.
    pub app: Hsla,
    pub sidebar: Hsla,
    pub title_bar: Hsla,
    /// Popovers, menus, tooltips and the overlay sidebar.
    pub raised: Hsla,
    /// Small filled shapes on a surface: chips, counts.
    pub muted: Hsla,
    /// Dims what's behind a modal or overlay.
    pub scrim: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextColors {
    pub primary: Hsla,
    /// Metadata, snippets, captions.
    pub secondary: Hsla,
    /// Decorative icons and placeholders; not for text that must be read.
    pub tertiary: Hsla,
    /// Text and icons on an `accent` fill.
    pub on_accent: Hsla,
    pub link: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Borders {
    /// Pane dividers and section rules.
    pub default: Hsla,
    /// Row separators and other lines that should barely show.
    pub subtle: Hsla,
    pub focus: Hsla,
}

/// Interaction states, painted over a surface.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct States {
    pub hover: Hsla,
    pub selected: Hsla,
    pub sidebar_hover: Hsla,
    pub sidebar_selected: Hsla,
    /// Behind selected text; translucent, since it is painted under glyphs.
    pub text_selection: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MailColors {
    /// Unread dot and the unread date.
    pub unread: Hsla,
    /// Starred / flagged.
    pub flag: Hsla,
    /// The ATproto handle badge.
    pub atproto: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusColors {
    pub danger: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
}

/// Generated avatars take their hue from the contact and the rest from here.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvatarTone {
    pub saturation: f32,
    pub lightness: f32,
    pub text: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Typography {
    pub fonts: Fonts,
    pub ui: UiText,
    pub list: ListText,
    pub reader: ReaderText,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fonts {
    /// Chrome, sidebar and message list.
    pub ui: SharedString,
    /// The reading pane.
    pub reading: SharedString,
    /// Left out: the platform's monospace font.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mono: Option<SharedString>,
}

/// Chrome: title bar, sidebar, empty states.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UiText {
    pub caption: TextStyle,
    pub body: TextStyle,
    pub heading: TextStyle,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListText {
    pub sender: TextStyle,
    pub subject: TextStyle,
    pub snippet: TextStyle,
    /// The date. It sits on the sender's line, so it takes that line height.
    pub meta: TextStyle,
    /// Compact rows put everything on one line: this sets its size and
    /// height, while weights still come from sender, subject and snippet.
    pub compact: TextStyle,
    /// The thread-count chip.
    pub count: TextStyle,
    pub initials: TextStyle,
    pub initials_compact: TextStyle,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReaderText {
    pub subject: TextStyle,
    pub sender: TextStyle,
    /// Date, address, recipients.
    pub meta: TextStyle,
    pub body: TextStyle,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextStyle {
    pub size: Pixels,
    pub line_height: Pixels,
    pub weight: FontWeight,
    /// The weight for emphasis, such as an unread message. Left out: no
    /// change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strong_weight: Option<FontWeight>,
}

impl TextStyle {
    pub fn strong(&self) -> FontWeight {
        self.strong_weight.unwrap_or(self.weight)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Radius {
    pub sm: Pixels,
    /// Rows, buttons, inputs.
    pub md: Pixels,
    /// Dialogs, popovers, notifications.
    pub lg: Pixels,
}

/// Size, line height and weight from a [`TextStyle`] in one call.
pub trait TextRole: Styled + Sized {
    fn text_role(self, role: &TextStyle) -> Self {
        self.text_size(role.size)
            .line_height(role.line_height)
            .font_weight(role.weight)
    }
}

impl<T: Styled> TextRole for T {}
