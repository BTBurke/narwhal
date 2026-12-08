//! Key bindings and user commands, read from a small text file.
//!
//! The defaults are `crates/app/keys.conf`, embedded at build time. The
//! user's `keys.conf` in the config directory (`~/.config/email-client/` on
//! Linux) is read on top: a key bound again replaces the default, and
//! `= none` removes it. The file's own comments describe the syntax.
//!
//! A binding runs a pipeline (see [`crate::commands`]) through the
//! [`Run`] action, in the gpui key context its section names. Mistakes are
//! collected as messages and the rest of the file still applies.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate, NoAction, SharedString};

use crate::commands::{self, Run};

const DEFAULTS: &str = include_str!("../keys.conf");

/// Where a binding applies: one section of the file, one gpui key context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// Anywhere in the window, palette and menus included.
    Global,
    /// Any of the three panes.
    Panes,
    Folders,
    List,
    Reader,
}

impl Section {
    const ALL: [Self; 5] = [
        Self::Global,
        Self::Panes,
        Self::Folders,
        Self::List,
        Self::Reader,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Panes => "panes",
            Self::Folders => "folders",
            Self::List => "list",
            Self::Reader => "reader",
        }
    }

    /// Whether keys bound here also apply where `other`'s do: the window
    /// holds the panes, and the panes hold each pane.
    fn contains(self, other: Self) -> bool {
        match self {
            Self::Global => true,
            Self::Panes => other != Self::Global,
            _ => self == other,
        }
    }

    /// The key context the shell gives the matching element.
    pub fn context(self) -> &'static str {
        match self {
            Self::Global => "Shell",
            Self::Panes => "Panes",
            Self::Folders => "Folders",
            Self::List => "List",
            Self::Reader => "Reader",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub section: Section,
    /// gpui's spelling: `ctrl-shift-s`, strokes separated by spaces.
    pub keys: String,
    /// As written, so it names user commands rather than their steps.
    pub pipeline: String,
    /// From the built-in defaults rather than the user's file.
    pub default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserCommand {
    pub name: String,
    pub pipeline: String,
}

#[derive(Clone, Debug, Default)]
pub struct Keymap {
    pub bindings: Vec<Binding>,
    pub commands: Vec<UserCommand>,
    /// Problems found while loading, as `file:line: message`.
    pub errors: Vec<String>,
}

/// What a line of the file sets.
enum Target {
    Keys(Section),
    Commands,
    /// An unknown section: its lines are reported once, then ignored.
    Skip,
}

impl Keymap {
    /// The user's file, if the platform has a config directory.
    pub fn user_path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("email-client").join("keys.conf"))
    }

    /// The defaults with the user's file on top.
    pub fn load() -> Self {
        let mut map = Self::default();
        map.apply("defaults", DEFAULTS, true);
        if let Some(path) = Self::user_path() {
            match std::fs::read_to_string(&path) {
                Ok(text) => map.apply(&path.display().to_string(), &text, false),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => map.errors.push(format!("{}: {err}", path.display())),
            }
        }
        map.check();
        map
    }

    /// Read one file's lines into the map, replacing what it binds again.
    ///
    /// A user binding also takes its keys from defaults in the sections it
    /// covers: `ctrl+a` in `[panes]` must not lose to a default `ctrl+a` in
    /// `[list]` just because gpui prefers the more specific context.
    fn apply(&mut self, source: &str, text: &str, defaults: bool) {
        let mut target = Target::Keys(Section::Global);
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let err = |msg: String| format!("{source}:{}: {msg}", n + 1);
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let name = name.trim();
                target = match Section::ALL.iter().find(|s| s.name() == name) {
                    Some(&s) => Target::Keys(s),
                    None if name == "commands" => Target::Commands,
                    None => {
                        self.errors.push(err(format!("unknown section [{name}]")));
                        Target::Skip
                    }
                };
                continue;
            }
            if matches!(target, Target::Skip) {
                continue;
            }
            let Some((lhs, rhs)) = split_assignment(line) else {
                self.errors.push(err("expected `keys = commands`".into()));
                continue;
            };
            let unbind = rhs.eq_ignore_ascii_case("none");
            match target {
                Target::Skip => {}
                Target::Commands => {
                    let name = lhs.to_owned();
                    if commands::Cmd::by_name(&name).is_some() {
                        self.errors
                            .push(err(format!("`{name}` is a built-in command")));
                        continue;
                    }
                    if !name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    {
                        self.errors.push(err(format!(
                            "command names use letters, digits, - and _: `{name}`"
                        )));
                        continue;
                    }
                    self.commands.retain(|c| c.name != name);
                    if !unbind {
                        self.commands.push(UserCommand {
                            name,
                            pipeline: rhs.to_owned(),
                        });
                    }
                }
                Target::Keys(section) => {
                    let keys = match normalize_keys(lhs) {
                        Ok(keys) => keys,
                        Err(msg) => {
                            self.errors.push(err(msg));
                            continue;
                        }
                    };
                    self.bindings.retain(|b| {
                        let shadowed = b.section == section
                            || (!defaults && b.default && section.contains(b.section));
                        !(b.keys == keys && shadowed)
                    });
                    if !unbind {
                        self.bindings.push(Binding {
                            section,
                            keys,
                            pipeline: rhs.to_owned(),
                            default: defaults,
                        });
                    }
                }
            }
        }
    }

    /// Parse every pipeline once all files are in, so a binding may name a
    /// user command defined further down; drop the ones that don't parse.
    fn check(&mut self) {
        let mut errors = Vec::new();
        let ok = |what: &str, pipeline: &str, errors: &mut Vec<String>| match commands::parse(
            pipeline,
            &|name| self.user(name),
        ) {
            Ok(_) => true,
            Err(msg) => {
                errors.push(format!("{what}: {msg}"));
                false
            }
        };
        let commands: Vec<_> = self
            .commands
            .iter()
            .filter(|c| ok(&format!("command `{}`", c.name), &c.pipeline, &mut errors))
            .cloned()
            .collect();
        let bindings: Vec<_> = self
            .bindings
            .iter()
            .filter(|b| {
                ok(
                    &format!("[{}] {}", b.section.name(), b.keys),
                    &b.pipeline,
                    &mut errors,
                )
            })
            .cloned()
            .collect();
        self.commands = commands;
        self.bindings = bindings;
        self.errors.extend(errors);
    }

    /// A user command's pipeline.
    pub fn user(&self, name: &str) -> Option<&str> {
        self.commands
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.pipeline.as_str())
    }

    /// How the first key bound to exactly this pipeline is written, for menus
    /// and the palette. Bindings anywhere count; global ones are preferred.
    pub fn shortcut(&self, pipeline: &str) -> Option<SharedString> {
        let want = normalize_pipeline(pipeline);
        Section::ALL.iter().find_map(|&section| {
            self.bindings
                .iter()
                .find(|b| b.section == section && normalize_pipeline(&b.pipeline) == want)
                .map(|b| format_keys(&b.keys).into())
        })
    }

    /// Bind every key. `previous` is the map installed before a reload: its
    /// keys that are gone now are bound to nothing, since gpui can't remove a
    /// binding but lets a later one shadow it. Returns load problems.
    pub fn install(&self, previous: Option<&Keymap>, cx: &mut App) -> Vec<String> {
        let mut out = Vec::new();
        let mut errors = Vec::new();
        let mut bind = |b: &Binding, action: Box<dyn Action>| {
            let context = KeyBindingContextPredicate::parse(b.section.context())
                .expect("section contexts parse");
            match KeyBinding::load(&b.keys, action, Some(Rc::new(context)), false, None, cx) {
                Ok(binding) => out.push(binding),
                Err(err) => errors.push(format!("[{}] {}: {err}", b.section.name(), b.keys)),
            }
        };
        for old in previous.map_or(&[][..], |p| &p.bindings) {
            let kept = self
                .bindings
                .iter()
                .any(|b| b.section == old.section && b.keys == old.keys);
            if !kept {
                bind(old, Box::new(NoAction));
            }
        }
        for b in &self.bindings {
            bind(b, Box::new(Run::new(b.pipeline.clone())));
        }
        cx.bind_keys(out);
        errors
    }
}

/// Split `lhs = rhs` at the `=` that separates them, which is not one that
/// is itself a key (`ctrl+= = text-larger`) or inside quotes.
fn split_assignment(line: &str) -> Option<(&str, &str)> {
    let at = if let Some(rest) = line.strip_prefix('"') {
        let close = rest.find('"')? + 1;
        close + line[close..].find('=')?
    } else {
        line.char_indices()
            .find(|&(i, c)| c == '=' && i > 0 && !matches!(line.as_bytes()[i - 1], b'+' | b'-'))?
            .0
    };
    let (lhs, rhs) = (line[..at].trim(), line[at + 1..].trim());
    (!lhs.is_empty() && !rhs.is_empty()).then_some((lhs, rhs))
}

/// `mark-read ,move-to-archive` → `mark-read, move-to-archive`.
fn normalize_pipeline(text: &str) -> String {
    text.split(',')
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Split one stroke into modifiers and key. Either `+` or `-` separates
/// them, and either may also be the key: `ctrl++`, `ctrl+-`, `-`.
fn split_stroke(stroke: &str) -> (Vec<&str>, &str) {
    let is_sep = |c: u8| c == b'+' || c == b'-';
    let b = stroke.as_bytes();
    let n = b.len();
    let (mods, key) = if n >= 2 && is_sep(b[n - 1]) && is_sep(b[n - 2]) {
        (&stroke[..n - 2], &stroke[n - 1..])
    } else {
        match stroke[..n.saturating_sub(1)].rfind(['+', '-']) {
            Some(at) => (&stroke[..at], &stroke[at + 1..]),
            None => ("", stroke),
        }
    };
    let mods = mods.split(['+', '-']).filter(|m| !m.is_empty()).collect();
    (mods, key)
}

/// `ctrl+shift+s`, `mod+k`, `g i`, `G`, `"#"` → gpui's spelling.
pub fn normalize_keys(text: &str) -> Result<String, String> {
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    let mut strokes = Vec::new();
    for stroke in text.split_whitespace() {
        let (mods, key) = split_stroke(stroke);
        let mut out: Vec<&str> = Vec::new();
        for m in mods {
            let m = match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => "ctrl",
                "alt" | "opt" | "option" => "alt",
                "shift" => "shift",
                "super" | "cmd" | "command" | "meta" | "win" => "super",
                "mod" | "secondary" => "secondary",
                "fn" => "fn",
                other => return Err(format!("unknown modifier `{other}` in `{stroke}`")),
            };
            if !out.contains(&m) {
                out.push(m);
            }
        }
        let mut key = key.to_owned();
        if key.len() == 1 && key.as_bytes()[0].is_ascii_uppercase() {
            key.make_ascii_lowercase();
            if !out.contains(&"shift") {
                out.push("shift");
            }
        } else {
            key.make_ascii_lowercase();
        }
        let key = match key.as_str() {
            "esc" => "escape".to_owned(),
            "return" | "ret" => "enter".to_owned(),
            "del" => "delete".to_owned(),
            "pgup" => "pageup".to_owned(),
            "pgdn" | "pgdown" => "pagedown".to_owned(),
            "" => return Err(format!("no key in `{stroke}`")),
            _ => key,
        };
        out.push(&key);
        strokes.push(out.join("-"));
    }
    if strokes.is_empty() {
        return Err("no keys".into());
    }
    Ok(strokes.join(" "))
}

/// gpui's spelling → how the platform writes it: `Ctrl+Shift+S`, `G then I`
/// becomes `G I`; on macOS `⌘⇧S`.
pub fn format_keys(keys: &str) -> String {
    let mac = cfg!(target_os = "macos");
    keys.split(' ')
        .map(|stroke| {
            let (mods, key) = split_stroke(stroke);
            let has = |m: &str| mods.contains(&m);
            let mut parts: Vec<&str> = Vec::new();
            let ctrl = has("ctrl") || (!mac && has("secondary"));
            let cmd = has("super") || (mac && has("secondary"));
            if mac {
                for (on, sym) in [
                    (ctrl, "⌃"),
                    (has("alt"), "⌥"),
                    (has("shift"), "⇧"),
                    (cmd, "⌘"),
                ] {
                    if on {
                        parts.push(sym);
                    }
                }
                return parts.concat() + &key_label(key);
            }
            for (on, name) in [
                (ctrl, "Ctrl"),
                (has("alt"), "Alt"),
                (has("shift"), "Shift"),
                (cmd, "Super"),
            ] {
                if on {
                    parts.push(name);
                }
            }
            let key = key_label(key);
            parts.push(&key);
            parts.join("+")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn key_label(key: &str) -> String {
    match key {
        "escape" => "Esc".into(),
        "enter" => "Enter".into(),
        "tab" => "Tab".into(),
        "space" => "Space".into(),
        "delete" => "Del".into(),
        "backspace" => "Backspace".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        k => k.to_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_key_spellings() {
        assert_eq!(normalize_keys("ctrl+a").unwrap(), "ctrl-a");
        assert_eq!(normalize_keys("Ctrl+Shift+S").unwrap(), "ctrl-shift-s");
        assert_eq!(normalize_keys("ctrl-shift-s").unwrap(), "ctrl-shift-s");
        assert_eq!(normalize_keys("mod+k").unwrap(), "secondary-k");
        assert_eq!(normalize_keys("g i").unwrap(), "g i");
        assert_eq!(normalize_keys("G").unwrap(), "shift-g");
        assert_eq!(normalize_keys("ctrl++").unwrap(), "ctrl-+");
        assert_eq!(normalize_keys("mod+-").unwrap(), "secondary--");
        assert_eq!(normalize_keys("mod+=").unwrap(), "secondary-=");
        assert_eq!(normalize_keys("-").unwrap(), "-");
        assert_eq!(normalize_keys("\"#\"").unwrap(), "#");
        assert_eq!(normalize_keys("shift+Esc").unwrap(), "shift-escape");
        assert!(normalize_keys("hyper+a").is_err());
    }

    #[test]
    fn formats_keys_for_menus() {
        if cfg!(target_os = "macos") {
            return;
        }
        assert_eq!(format_keys("secondary-shift-s"), "Ctrl+Shift+S");
        assert_eq!(format_keys("g i"), "G I");
        assert_eq!(format_keys("shift-g"), "Shift+G");
        assert_eq!(format_keys("secondary--"), "Ctrl+-");
        assert_eq!(format_keys("down"), "↓");
    }

    #[test]
    fn splits_assignments_around_key_equals() {
        assert_eq!(
            split_assignment("ctrl+a = mark-read, move-to-archive"),
            Some(("ctrl+a", "mark-read, move-to-archive"))
        );
        assert_eq!(
            split_assignment("mod+= = text-larger"),
            Some(("mod+=", "text-larger"))
        );
        assert_eq!(split_assignment("x=quit"), Some(("x", "quit")));
        assert_eq!(split_assignment("\"=\" = quit"), Some(("\"=\"", "quit")));
        assert_eq!(split_assignment("nothing here"), None);
    }

    #[test]
    fn later_files_replace_and_unbind() {
        let mut map = Keymap::default();
        map.apply(
            "a",
            "[list]\nj = next-message\nk = previous-message\n",
            true,
        );
        map.apply(
            "b",
            "[list]\nj = mark-read, next-message\nk = none\n[commands]\ntidy = mark-read\n",
            false,
        );
        map.check();
        assert!(map.errors.is_empty(), "{:?}", map.errors);
        assert_eq!(map.bindings.len(), 1);
        assert_eq!(map.bindings[0].pipeline, "mark-read, next-message");
        assert_eq!(map.user("tidy"), Some("mark-read"));
    }

    #[test]
    fn user_bindings_shadow_defaults_in_nested_sections() {
        let mut map = Keymap::default();
        map.apply(
            "defaults",
            "[list]\nctrl+a = select-all\n[reader]\nctrl+a = quit\n",
            true,
        );
        map.apply(
            "user",
            "[panes]\nctrl+a = mark-read, move-to-archive\n",
            false,
        );
        map.check();
        assert_eq!(map.bindings.len(), 1);
        assert_eq!(map.bindings[0].section, Section::Panes);
        // A user's own narrower binding still wins over their broader one.
        map.apply("user", "[list]\nctrl+a = select-all\n", false);
        assert_eq!(map.bindings.len(), 2);
    }

    #[test]
    fn reports_problems_and_keeps_going() {
        let mut map = Keymap::default();
        map.apply(
            "f",
            "[list]\nj = nope\nk = previous-message\nwhat\n[mystery]\n[commands]\nquit = mark-read\n",
            false,
        );
        map.check();
        assert_eq!(map.bindings.len(), 1);
        assert_eq!(map.errors.len(), 4, "{:?}", map.errors);
    }

    #[test]
    fn defaults_load_cleanly() {
        let mut map = Keymap::default();
        map.apply("defaults", DEFAULTS, true);
        map.check();
        assert!(map.errors.is_empty(), "{:?}", map.errors);
        assert!(map.shortcut("command-palette").is_some());
    }
}
