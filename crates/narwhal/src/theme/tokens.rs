//! The resolved theme: every token with a value. A theme file only has to
//! name what differs from what `resolve.rs` derives, layer by layer:
//!
//! 1. `palette`: a handful of seed colours. A theme can be this and a name.
//! 2. `colors`: semantic roles (text, surfaces, borders, states). Each one
//!    is derived from the palette unless the file sets it.
//! 3. `components`: one block per part of the interface (title bar,
//!    sidebar, message list, reader). Each is derived from the semantic
//!    roles unless the file sets it.
//!
//! `typography`, `density`, `shape` and `avatar` work the same way: derived
//! from a few inputs (`typography.baseSize`, ...) unless set.
//!
//! Field names are camelCase and values are hex strings, `$token`
//! references or whole numbers, so a file can become an ATproto record.
//!
//! Tokens name a role ("secondary text", "selected row"), never a widget
//! from a library. Our components read them through
//! [`super::ActiveTokens`]; `component.rs` hands the same values to the
//! stock gpui-component widgets.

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
    pub palette: Palette,
    pub colors: Colors,
    pub components: Components,
    pub typography: Typography,
    pub density: Densities,
    pub shape: Shape,
    pub avatar: AvatarTone,
}

/// The seed colours everything else is derived from.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Palette {
    /// The working surface: message list and reader.
    pub ground: Hsla,
    /// Text on `ground`.
    pub ink: Hsla,
    /// Navigation: the folder sidebar.
    pub chrome: Hsla,
    /// Text on `chrome`.
    pub chrome_ink: Hsla,
    /// The band across the top of the window (title bar). Defaults to
    /// `chrome`, so a theme that doesn't set it has one navigation colour.
    pub band: Hsla,
    /// Text on `band`.
    pub band_ink: Hsla,
    /// Interaction: selection, focus, primary buttons.
    pub accent: Hsla,
    /// Attention: unread.
    pub signal: Hsla,
    /// ATproto identities (handles, the account).
    pub identity: Hsla,
    pub critical: Hsla,
    pub caution: Hsla,
    pub positive: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Colors {
    pub surface: Surfaces,
    pub text: TextColors,
    pub border: Borders,
    pub state: States,
    pub mail: MailColors,
    pub status: StatusColors,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Surfaces {
    /// The window canvas: message list and reading pane.
    pub app: Hsla,
    /// Navigation surface.
    pub chrome: Hsla,
    pub title_bar: Hsla,
    /// Popovers, menus, tooltips.
    pub raised: Hsla,
    /// Small filled shapes on `app`: chips, counts, inputs.
    pub muted: Hsla,
    /// Dims what's behind a modal or overlay.
    pub scrim: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextColors {
    pub primary: Hsla,
    /// Metadata, snippets, captions. AA on `app`.
    pub secondary: Hsla,
    /// Decorative icons and placeholders; 3:1, never for text that must be
    /// read.
    pub tertiary: Hsla,
    pub on_accent: Hsla,
    pub on_chrome: Hsla,
    /// Counts and captions on `chrome`. AA on `chrome`.
    pub on_chrome_secondary: Hsla,
    pub link: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Borders {
    /// Pane dividers and section rules.
    pub default: Hsla,
    /// Row separators and other lines that should barely show.
    pub subtle: Hsla,
    /// Rules on `chrome`.
    pub chrome: Hsla,
    /// Focus rings; 3:1 on what they surround.
    pub focus: Hsla,
}

/// Interaction states, painted over a surface.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct States {
    pub hover: Hsla,
    pub selected: Hsla,
    /// The line that marks the selected row's leading edge.
    pub selected_edge: Hsla,
    pub chrome_hover: Hsla,
    /// The current folder. Its text colour is picked in the sidebar
    /// component so it always reads on whatever this is set to.
    pub chrome_selected: Hsla,
    /// Behind selected text; translucent, since it is painted under glyphs.
    pub text_selection: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MailColors {
    /// Unread marks. 3:1 on `app`.
    pub unread: Hsla,
    /// Starred / flagged.
    pub flag: Hsla,
    /// ATproto handles. AA on `app`.
    pub identity: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusColors {
    pub critical: Hsla,
    pub caution: Hsla,
    pub positive: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Components {
    pub title_bar: TitleBarTokens,
    pub sidebar: SidebarTokens,
    pub message_list: MessageListTokens,
    pub reader: ReaderTokens,
    pub status_bar: StatusBarTokens,
    pub menu: MenuTokens,
    pub sign_in: SignInTokens,
}

/// The sign-in screen: sky above, sea below. The brand's own colours in
/// both appearances, not the palette's: it shows before anyone's theme does.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignInTokens {
    pub sky: Hsla,
    pub cloud: Hsla,
    pub sky_text: Hsla,
    pub sky_secondary_text: Hsla,
    /// What went wrong, on the sky.
    pub error: Hsla,
    /// The water at the surface, and at the bottom of the window.
    pub sea: Hsla,
    pub sea_deep: Hsla,
    pub sea_text: Hsla,
    pub foam: Hsla,
    /// Envelopes and bubbles in the water.
    pub drift: Hsla,
    /// The text box; its text is the stock input's.
    pub field: Hsla,
    pub field_border: Hsla,
    pub button: Hsla,
    pub button_text: Hsla,
    pub button_hover: Hsla,
    /// The ring around a focused button, on sky and water.
    pub focus: Hsla,
}

/// Menus that open over the window, such as the view settings.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MenuTokens {
    pub background: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    /// Group headings ("Spacing", "Theme").
    pub heading: Hsla,
    pub hover: Hsla,
    /// The check beside the option in effect.
    pub check: Hsla,
    pub shortcut: Hsla,
}

/// The line along the bottom of the window: folder status on the left,
/// view controls on the right.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusBarTokens {
    pub background: Hsla,
    pub text: Hsla,
    pub secondary_text: Hsla,
    pub icon: Hsla,
    pub border: Hsla,
    pub control_hover: Hsla,
    /// Connection status: live and synced.
    pub ok: Hsla,
    /// Connection status: signing in, syncing or pending writes.
    pub busy: Hsla,
    /// Connection status: polling, a refused write or a fault.
    pub warning: Hsla,
    /// Connection status: offline or sign-in needed.
    pub error: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TitleBarTokens {
    pub background: Hsla,
    pub text: Hsla,
    pub secondary_text: Hsla,
    pub icon: Hsla,
    pub border: Hsla,
    /// Buttons on the band.
    pub control_hover: Hsla,
    /// The window's close button under the pointer.
    pub close_hover: Hsla,
    pub control_border: Hsla,
    pub search_background: Hsla,
    pub search_text: Hsla,
    pub search_placeholder: Hsla,
    /// The strip under the band over the focused pane, in keyboard mode.
    /// Otherwise the strip is the band's own colour, so the band reads as
    /// one piece and only the focused pane lights up.
    pub pane_focus: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SidebarTokens {
    pub background: Hsla,
    pub text: Hsla,
    pub icon: Hsla,
    pub count: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub selected_text: Hsla,
    /// The line between the sidebar and the list.
    pub border: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageListTokens {
    pub background: Hsla,
    pub divider: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub selected_edge: Hsla,
    /// "Today", "Yesterday" group headers: label, the full date beside
    /// it, and the strip they sit on.
    pub day_label: Hsla,
    pub day_detail: Hsla,
    pub day_background: Hsla,
    pub day_border: Hsla,
    pub sender: Hsla,
    pub subject: Hsla,
    pub snippet: Hsla,
    pub date: Hsla,
    pub unread_date: Hsla,
    pub unread_dot: Hsla,
    /// A quiet dot on read rows, so the unread column keeps its rhythm.
    pub read_dot: Hsla,
    pub flag: Hsla,
    pub identity: Hsla,
    pub indicator: Hsla,
    pub count_background: Hsla,
    pub count_text: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReaderTokens {
    pub background: Hsla,
    pub subject: Hsla,
    pub sender: Hsla,
    pub meta: Hsla,
    pub body: Hsla,
    pub link: Hsla,
    pub identity: Hsla,
    pub rule: Hsla,
    /// Quoted earlier messages: their text (the attribution line above
    /// them uses `meta`) and the rule beside them.
    pub quote_text: Hsla,
    pub quote_rule: Hsla,
    /// Attachment cards.
    pub attachment_border: Hsla,
    /// The line between the list and the reader.
    pub border: Hsla,
}

/// Generated avatars take their hue from the contact and the rest from here.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvatarTone {
    /// Percent.
    pub saturation: u8,
    /// Percent.
    pub lightness: u8,
    pub text: Hsla,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Typography {
    pub fonts: Fonts,
    /// The size body text is derived from; roles not set in the file follow
    /// it.
    pub base_size: Pixels,
    /// The size reader body text is derived from.
    pub reading_size: Pixels,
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
    /// The sign-in screen's headlines: the wordmark's face.
    pub display: SharedString,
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
    /// Section labels: day groups, folder groups.
    pub label: TextStyle,
    /// Sidebar folders: a step above body, since they are read at a glance.
    pub nav: TextStyle,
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
    /// The weight for emphasis, such as an unread message.
    pub strong_weight: FontWeight,
}

impl TextStyle {
    pub fn strong(&self) -> FontWeight {
        self.strong_weight
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Densities {
    pub comfortable: RowDensity,
    pub compact: RowDensity,
    pub sidebar_item_height: Pixels,
    pub title_bar_height: Pixels,
    pub status_bar_height: Pixels,
}

/// Spacing in a message row; line heights come from the list text roles.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RowDensity {
    pub padding_x: Pixels,
    pub padding_y: Pixels,
    /// Leading column holding the unread dot.
    pub gutter: Pixels,
    pub dot: Pixels,
    /// Zero hides avatars in this density.
    pub avatar: Pixels,
    pub avatar_gap: Pixels,
    /// Between the lines of a multi-line row.
    pub line_gap: Pixels,
    pub icon: Pixels,
    /// Width of the sender column in one-line rows; zero for multi-line.
    pub sender_column: Pixels,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Shape {
    /// Chips, small controls.
    pub radius_sm: Pixels,
    /// Rows, buttons, inputs, sidebar items.
    pub radius_md: Pixels,
    /// Dialogs, popovers, notifications.
    pub radius_lg: Pixels,
    /// Pane dividers and row separators.
    pub hairline: Pixels,
    /// Width of the selected row's leading edge; zero for none.
    pub selected_edge: Pixels,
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
