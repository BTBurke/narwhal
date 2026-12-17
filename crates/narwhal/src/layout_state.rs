//! Window and pane sizes kept between launches, as JSON in the user's config
//! directory. A missing or unreadable file falls back to defaults: losing a
//! layout is never worth an error dialog.

use std::path::PathBuf;

use gpui_kit::{Bounds, Pixels, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

use crate::message_list::options::RowOptions;
use crate::theme::AppearanceSetting;

pub const SIDEBAR_DEFAULT: f32 = 232.;
pub const SIDEBAR_MIN: f32 = 180.;
pub const SIDEBAR_MAX: f32 = 360.;
pub const LIST_DEFAULT: f32 = 380.;
pub const LIST_MIN: f32 = 280.;
pub const LIST_MAX: f32 = 640.;
pub const READER_MIN: f32 = 320.;
/// The reader's width below which the sidebar leaves the split (narrow
/// mode): enough for the header's title, actions, sender and date on their
/// lines. Wider than `READER_MIN`, which is only the hard minimum once the
/// sidebar is out.
pub const READER_THREE_PANE: f32 = 480.;
/// The reader pane's widest: past it, a wider window widens the list.
pub const READER_MAX: f32 = 750.;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutState {
    pub window: Option<SavedBounds>,
    pub sidebar_width: f32,
    pub list_width: f32,
    pub sidebar_collapsed: bool,
    /// Folder name path, e.g. `["Projects", "Atmosphere"]`, so it survives a
    /// change of seed or folder order.
    pub folder: Option<Vec<String>>,
    /// Message row options. Kept here until there is a settings store; they
    /// belong to settings and the theme, not the window layout.
    pub rows: RowOptions,
    /// Follow the OS, or always light or dark.
    pub appearance: AppearanceSetting,
    /// Percent; scales all text and the row spacing around it.
    pub text_scale: u16,
}

impl Default for LayoutState {
    fn default() -> Self {
        Self {
            window: None,
            sidebar_width: SIDEBAR_DEFAULT,
            list_width: LIST_DEFAULT,
            sidebar_collapsed: false,
            folder: None,
            rows: RowOptions::default(),
            appearance: AppearanceSetting::default(),
            text_scale: 100,
        }
    }
}

impl LayoutState {
    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("narwhal").join("layout.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(state) => state.clamped(),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "ignoring layout");
                Self::default()
            }
        }
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(path.parent().expect("path has a parent"))?;
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
            std::fs::rename(&tmp, &path)
        };
        if let Err(err) = write() {
            tracing::warn!(path = %path.display(), error = %err, "could not save layout");
        }
    }

    fn clamped(mut self) -> Self {
        self.sidebar_width = self.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        self.list_width = self.list_width.clamp(LIST_MIN, LIST_MAX);
        self
    }

    pub fn window_bounds(&self) -> Option<WindowBounds> {
        let saved = self.window?;
        let bounds = Bounds::new(
            point(px(saved.x), px(saved.y)),
            size(px(saved.width), px(saved.height)),
        );
        Some(if saved.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        })
    }

    pub fn set_window_bounds(&mut self, bounds: WindowBounds) {
        let (rect, maximized) = match bounds {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) => (b, true),
            // Coming back fullscreen is rarely wanted; keep the last
            // windowed size instead.
            WindowBounds::Fullscreen(_) => return,
        };
        self.window = Some(SavedBounds {
            x: f32::from(rect.origin.x),
            y: f32::from(rect.origin.y),
            width: f32::from(rect.size.width),
            height: f32::from(rect.size.height),
            maximized,
        });
    }
}

pub fn px_f32(p: Pixels) -> f32 {
    f32::from(p)
}

#[cfg(test)]
mod tests {
    use super::LayoutState;

    #[test]
    fn a_file_with_only_the_window_keeps_the_other_defaults() {
        // What `scripts/a11y-tree.py gate` writes, for a maximized window.
        let text =
            r#"{"window": {"x": 0, "y": 0, "width": 1600, "height": 1000, "maximized": true}}"#;
        let state: LayoutState = serde_json::from_str(text).expect("parses");
        assert!(state.window.is_some_and(|w| w.maximized));
        assert_eq!(state.text_scale, LayoutState::default().text_scale);
    }
}
