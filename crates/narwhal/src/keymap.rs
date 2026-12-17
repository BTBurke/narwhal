//! Key bindings and user commands, read from `config.toml`.
//!
//! The defaults are `crates/narwhal/config.toml`, embedded at build time, and
//! its comments describe the format. The user's `config.toml` in the config
//! directory (`~/.config/narwhal/` on Linux) is read on top: a key
//! bound again replaces the default, and `"none"` removes it.
//!
//! A binding runs a pipeline (see [`crate::commands`]) through the [`Run`]
//! action, in the gpui key context of the place it names. Mistakes are
//! collected as messages and the rest of the file still applies.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate, NoAction, SharedString};

use crate::commands::{self, Run};

const DEFAULTS: &str = include_str!("../config.toml");

/// The config format this build reads. A file may leave `version` out.
const VERSION: i64 = 1;

/// A place keys can be bound: `[keys.<name>]` in the file, and the gpui key
/// context the element with that focus sets.
#[derive(Debug, PartialEq, Eq)]
pub struct Place {
    pub name: &'static str,
    /// The gpui key context.
    pub context: &'static str,
    /// The place this one sits inside; its bindings apply here too.
    parent: Option<&'static str>,
}

/// Every place, outermost first.
pub const PLACES: &[Place] = &[
    place("global", "Window", None),
    place("mail", "Mail", Some("global")),
    place("folder-list", "FolderList", Some("mail")),
    place("message-list", "MessageList", Some("mail")),
    place("message-view", "MessageView", Some("mail")),
    place("search", "Search", Some("global")),
    place("compose", "Compose", Some("global")),
    place("compose.to", "ComposeTo", Some("compose")),
    place("compose.cc", "ComposeCc", Some("compose")),
    place("compose.bcc", "ComposeBcc", Some("compose")),
    place("compose.subject", "ComposeSubject", Some("compose")),
    place("compose.body", "ComposeBody", Some("compose")),
];

const fn place(name: &'static str, context: &'static str, parent: Option<&'static str>) -> Place {
    Place {
        name,
        context,
        parent,
    }
}

impl Place {
    pub fn named(name: &str) -> Option<&'static Place> {
        PLACES.iter().find(|p| p.name == name)
    }

    /// Whether keys bound here also apply in `other`.
    fn contains(&self, other: &Place) -> bool {
        let mut at = Some(other);
        while let Some(p) = at {
            if p == self {
                return true;
            }
            at = p.parent.and_then(Place::named);
        }
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub place: &'static Place,
    /// gpui's spelling: `ctrl-shift-s`, strokes separated by spaces.
    pub keys: String,
    /// Pipeline text, steps joined with `, `, naming user commands as
    /// written rather than their steps.
    pub pipeline: String,
    /// From the built-in defaults rather than the user's file.
    pub default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserCommand {
    pub name: String,
    /// For the palette.
    pub title: String,
    pub pipeline: String,
}

#[derive(Clone, Debug, Default)]
pub struct Keymap {
    /// The account owner's address from `address = "..."`, if set.
    pub address: Option<String>,
    pub bindings: Vec<Binding>,
    pub commands: Vec<UserCommand>,
    /// Problems found while loading, each naming the file and the setting.
    pub errors: Vec<String>,
}

impl Keymap {
    /// The user's file, if the platform has a config directory.
    pub fn user_path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("narwhal").join("config.toml"))
    }

    /// The defaults with the user's file on top.
    pub fn load() -> Self {
        let mut map = Self::default();
        map.apply("built-in config", DEFAULTS, true);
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

    /// Read one file into the map, replacing what it binds again.
    fn apply(&mut self, source: &str, text: &str, defaults: bool) {
        let table: toml::Table = match toml::from_str(text) {
            Ok(table) => table,
            Err(err) => {
                self.errors.push(format!("{source}: {err}"));
                return;
            }
        };
        let mut err = |msg: String| self.errors.push(format!("{source}: {msg}"));
        match table.get("version") {
            None => {}
            Some(toml::Value::Integer(v)) if *v <= VERSION => {}
            Some(toml::Value::Integer(v)) => {
                return err(format!(
                    "written for config version {v}; this build reads up to {VERSION}"
                ));
            }
            Some(_) => err("`version` should be a number".into()),
        }
        let mut keys = None;
        let mut user_commands = None;
        let mut address = None;
        for (name, value) in &table {
            match (name.as_str(), value) {
                ("version", _) => {}
                ("address", toml::Value::String(s)) => {
                    let s = s.trim();
                    if s.is_empty() {
                        err("`address` should be an email address".into());
                    } else {
                        address = Some(s.to_owned());
                    }
                }
                ("address", _) => err("`address` should be text".into()),
                ("keys", toml::Value::Table(t)) => keys = Some(t),
                ("commands", toml::Value::Table(t)) => user_commands = Some(t),
                ("keys" | "commands", _) => err(format!("`{name}` should be a table")),
                _ => err(format!("unknown setting `{name}`")),
            }
        }
        if let Some(address) = address {
            self.address = Some(address);
        }
        // Commands first, so a binding below can't be checked against a
        // half-read file; checking happens in `check` anyway.
        if let Some(t) = user_commands {
            self.apply_commands(source, t);
        }
        if let Some(t) = keys {
            for (name, value) in t {
                self.apply_place(source, name, value, defaults);
            }
        }
    }

    fn apply_commands(&mut self, source: &str, table: &toml::Table) {
        for (name, value) in table {
            let at = format!("{source}: commands.{name}");
            if commands::Cmd::by_name(name).is_some() {
                self.errors
                    .push(format!("{at}: `{name}` is a built-in command"));
                continue;
            }
            if !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                self.errors
                    .push(format!("{at}: names use letters, digits, - and _"));
                continue;
            }
            let toml::Value::Table(fields) = value else {
                self.errors
                    .push(format!("{at}: should be a table with `run` and `title`"));
                continue;
            };
            let mut title = None;
            let mut run = None;
            let mut ok = true;
            for (field, value) in fields {
                match (field.as_str(), value) {
                    ("title", toml::Value::String(s)) => title = Some(s.clone()),
                    ("run", v) => match pipeline_text(v) {
                        Ok(Some(text)) => run = Some(text),
                        Ok(None) => {
                            self.errors
                                .push(format!("{at}.run: \"none\" isn't a command"));
                            ok = false;
                        }
                        Err(msg) => {
                            self.errors.push(format!("{at}.run: {msg}"));
                            ok = false;
                        }
                    },
                    ("title", _) => {
                        self.errors.push(format!("{at}.title: should be text"));
                        ok = false;
                    }
                    _ => {
                        self.errors.push(format!("{at}: unknown field `{field}`"));
                        ok = false;
                    }
                }
            }
            let Some(pipeline) = run.filter(|_| ok) else {
                if ok {
                    self.errors.push(format!("{at}: needs `run`"));
                }
                continue;
            };
            self.commands.retain(|c| c.name != *name);
            self.commands.push(UserCommand {
                name: name.clone(),
                title: title.unwrap_or_else(|| commands::humanize(name)),
                pipeline,
            });
        }
    }

    /// `[keys.<name>]`: bindings, and tables for the places inside it
    /// (`[keys.compose.body]` and `[keys."compose.body"]` both work).
    fn apply_place(&mut self, source: &str, name: &str, value: &toml::Value, defaults: bool) {
        let at = format!("{source}: keys.{name}");
        let Some(place) = Place::named(name) else {
            let known: Vec<_> = PLACES.iter().map(|p| p.name).collect();
            self.errors.push(format!(
                "{at}: no such place; use one of {}",
                known.join(", ")
            ));
            return;
        };
        let toml::Value::Table(table) = value else {
            self.errors
                .push(format!("{at}: should be a table of key bindings"));
            return;
        };
        for (lhs, value) in table {
            if let toml::Value::Table(_) = value {
                self.apply_place(source, &format!("{name}.{lhs}"), value, defaults);
                continue;
            }
            let at = format!("{at}.\"{lhs}\"");
            let keys = match normalize_keys(lhs) {
                Ok(keys) => keys,
                Err(msg) => {
                    self.errors.push(format!("{at}: {msg}"));
                    continue;
                }
            };
            let pipeline = match pipeline_text(value) {
                Ok(p) => p,
                Err(msg) => {
                    self.errors.push(format!("{at}: {msg}"));
                    continue;
                }
            };
            // A user binding also takes its keys from defaults in the places
            // it covers: `ctrl+a` in [keys.mail] must not lose to a default
            // `ctrl+a` in [keys.message-list] just because gpui prefers the
            // more specific context.
            self.bindings.retain(|b| {
                let shadowed =
                    b.place == place || (!defaults && b.default && place.contains(b.place));
                !(b.keys == keys && shadowed)
            });
            if let Some(pipeline) = pipeline {
                self.bindings.push(Binding {
                    place,
                    keys,
                    pipeline,
                    default: defaults,
                });
            }
        }
    }

    /// Parse every pipeline once all files are in, so a binding may name a
    /// user command defined anywhere; drop the ones that don't parse.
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
            .filter(|c| ok(&format!("commands.{}", c.name), &c.pipeline, &mut errors))
            .cloned()
            .collect();
        let bindings: Vec<_> = self
            .bindings
            .iter()
            .filter(|b| {
                ok(
                    &format!("keys.{}.\"{}\"", b.place.name, b.keys),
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
    /// and the palette. Bindings anywhere count; outer places are preferred.
    pub fn shortcut(&self, pipeline: &str) -> Option<SharedString> {
        let want = normalize_pipeline(pipeline);
        PLACES.iter().find_map(|place| {
            self.bindings
                .iter()
                .find(|b| b.place == place && normalize_pipeline(&b.pipeline) == want)
                .map(|b| format_keys(&b.keys).into())
        })
    }

    /// What `keys` runs in a compose window, if anything: for a key its
    /// fields take before our bindings see it.
    pub fn in_compose(&self, keys: &str) -> Option<&str> {
        let keys = normalize_keys(keys).ok()?;
        let compose = Place::named("compose")?;
        self.bindings
            .iter()
            .find(|b| b.place == compose && b.keys == keys)
            .map(|b| b.pipeline.as_str())
    }

    /// Bind every key. `previous` is the map installed before a reload: its
    /// keys that are gone now are bound to nothing, since gpui can't remove a
    /// binding but lets a later one shadow it. Returns load problems.
    pub fn install(&self, previous: Option<&Keymap>, cx: &mut App) -> Vec<String> {
        let mut out = Vec::new();
        let mut errors = Vec::new();
        let mut bind = |b: &Binding, action: Box<dyn Action>| {
            let context =
                KeyBindingContextPredicate::parse(b.place.context).expect("place contexts parse");
            match KeyBinding::load(&b.keys, action, Some(Rc::new(context)), false, None, cx) {
                Ok(binding) => out.push(binding),
                Err(err) => errors.push(format!("keys.{}.\"{}\": {err}", b.place.name, b.keys)),
            }
        };
        for old in previous.map_or(&[][..], |p| &p.bindings) {
            let kept = self
                .bindings
                .iter()
                .any(|b| b.place == old.place && b.keys == old.keys);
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

/// A binding's or command's value as pipeline text: one step as a string,
/// or a list of steps. `Ok(None)` is `"none"`, which unbinds.
fn pipeline_text(value: &toml::Value) -> Result<Option<String>, String> {
    match value {
        toml::Value::String(s) if s.trim().eq_ignore_ascii_case("none") => Ok(None),
        toml::Value::String(s) if s.trim().is_empty() => Err("empty command".into()),
        toml::Value::String(s) => Ok(Some(s.trim().to_owned())),
        toml::Value::Array(items) if items.is_empty() => Err("empty list of commands".into()),
        toml::Value::Array(items) => items
            .iter()
            .map(|item| match item {
                toml::Value::String(s) if !s.contains(',') => Ok(s.trim().to_owned()),
                toml::Value::String(_) => Err("put each command in its own string".to_owned()),
                _ => Err("list items should be command names".to_owned()),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|steps| Some(steps.join(", "))),
        _ => Err("should be a command name or a list of them".into()),
    }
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

/// `ctrl+shift+s`, `mod+k`, `g i`, `G` → gpui's spelling.
pub fn normalize_keys(text: &str) -> Result<String, String> {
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

/// gpui's spelling → how the platform writes it: `Ctrl+Shift+S`, and a
/// sequence `G I`; on macOS `⌘⇧S`.
pub fn format_keys(keys: &str) -> String {
    let mac = cfg!(target_os = "macos");
    keys.split(' ')
        .map(|stroke| {
            let (mods, key) = split_stroke(stroke);
            let has = |m: &str| mods.contains(&m);
            let ctrl = has("ctrl") || (!mac && has("secondary"));
            let cmd = has("super") || (mac && has("secondary"));
            if mac {
                let mut out = String::new();
                for (on, sym) in [
                    (ctrl, "⌃"),
                    (has("alt"), "⌥"),
                    (has("shift"), "⇧"),
                    (cmd, "⌘"),
                ] {
                    if on {
                        out.push_str(sym);
                    }
                }
                return out + &key_label(key);
            }
            let mut parts: Vec<String> = [
                (ctrl, "Ctrl"),
                (has("alt"), "Alt"),
                (has("shift"), "Shift"),
                (cmd, "Super"),
            ]
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, name)| name.to_owned())
            .collect();
            parts.push(key_label(key));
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

    fn load(files: &[(&str, bool)]) -> Keymap {
        let mut map = Keymap::default();
        for (i, (text, defaults)) in files.iter().enumerate() {
            map.apply(&format!("file{i}"), text, *defaults);
        }
        map.check();
        map
    }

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
        assert_eq!(normalize_keys("mod+\\").unwrap(), "secondary-\\");
        assert_eq!(normalize_keys("-").unwrap(), "-");
        assert_eq!(normalize_keys("#").unwrap(), "#");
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
    fn places_nest() {
        let p = |n| Place::named(n).unwrap();
        assert!(p("global").contains(p("compose.body")));
        assert!(p("mail").contains(p("message-list")));
        assert!(!p("mail").contains(p("search")));
        assert!(!p("message-list").contains(p("mail")));
    }

    #[test]
    fn reads_strings_lists_and_commands() {
        let map = load(&[(
            r#"
            version = 1
            [keys.mail]
            "ctrl+a" = ["mark-read", "move-to-archive"]
            "ctrl+shift+s" = "spam-delete"
            "g p" = "go-to-folder Projects/Atmosphere"

            [commands.spam-delete]
            title = "Report spam and delete"
            run = ["report-spam", "permanent-delete"]
            "#,
            false,
        )]);
        assert!(map.errors.is_empty(), "{:?}", map.errors);
        assert_eq!(map.bindings[0].pipeline, "mark-read, move-to-archive");
        assert_eq!(map.bindings[1].keys, "ctrl-shift-s");
        assert_eq!(map.commands[0].title, "Report spam and delete");
        assert_eq!(map.shortcut("spam-delete").as_deref(), Some("Ctrl+Shift+S"));
    }

    #[test]
    fn nested_and_quoted_places_are_the_same() {
        for text in [
            "[keys.compose.body]\n\"mod+enter\" = \"quit\"\n",
            "[keys.\"compose.body\"]\n\"mod+enter\" = \"quit\"\n",
        ] {
            let map = load(&[(text, false)]);
            assert!(map.errors.is_empty(), "{:?}", map.errors);
            assert_eq!(map.bindings[0].place.name, "compose.body");
        }
    }

    #[test]
    fn later_files_replace_and_unbind() {
        let map = load(&[
            (
                "[keys.message-list]\nj = \"next-message\"\nk = \"previous-message\"\n",
                true,
            ),
            (
                "[keys.message-list]\nj = [\"mark-read\", \"next-message\"]\nk = \"none\"\n",
                false,
            ),
        ]);
        assert!(map.errors.is_empty(), "{:?}", map.errors);
        assert_eq!(map.bindings.len(), 1);
        assert_eq!(map.bindings[0].pipeline, "mark-read, next-message");
    }

    #[test]
    fn user_bindings_shadow_defaults_in_nested_places() {
        let map = load(&[
            (
                "[keys.message-list]\n\"ctrl+a\" = \"select-all\"\n\
                 [keys.message-view]\n\"ctrl+a\" = \"quit\"\n",
                true,
            ),
            (
                "[keys.mail]\n\"ctrl+a\" = [\"mark-read\", \"move-to-archive\"]\n",
                false,
            ),
        ]);
        assert_eq!(map.bindings.len(), 1);
        assert_eq!(map.bindings[0].place.name, "mail");
        // The user's own narrower binding still wins over their broader one.
        let map = load(&[(
            "[keys.mail]\n\"ctrl+a\" = \"mark-read\"\n\
             [keys.message-list]\n\"ctrl+a\" = \"select-all\"\n",
            false,
        )]);
        assert_eq!(map.bindings.len(), 2);
    }

    #[test]
    fn reports_problems_and_keeps_going() {
        let map = load(&[(
            r#"
            colour = "blue"
            [keys.message-list]
            j = "nope"
            k = "previous-message"
            x = ["mark-read, move-to-archive"]
            [keys.mystery]
            a = "quit"
            [commands.quit]
            run = "mark-read"
            [commands.tidy]
            title = "Tidy"
            runn = "mark-read"
            "#,
            false,
        )]);
        assert_eq!(map.bindings.len(), 1);
        // colour, j, x, mystery, quit, runn.
        assert_eq!(map.errors.len(), 6, "{:#?}", map.errors);
    }

    #[test]
    fn rejects_newer_versions_and_bad_toml() {
        let map = load(&[("version = 2\n[keys.mail]\ne = \"quit\"\n", false)]);
        assert!(map.bindings.is_empty());
        assert!(map.errors[0].contains("version 2"));
        let map = load(&[("[keys.mail\n", false)]);
        assert_eq!(map.errors.len(), 1);
    }

    #[test]
    fn defaults_load_cleanly() {
        let map = load(&[(DEFAULTS, true)]);
        assert!(map.errors.is_empty(), "{:?}", map.errors);
        assert!(map.shortcut("command-palette").is_some());
        assert!(map.shortcut("toggle-sidebar").is_some());
    }

    #[test]
    fn reads_the_account_address() {
        let map = load(&[("address = \"me@example.com\"\n", false)]);
        assert!(map.errors.is_empty(), "{:?}", map.errors);
        assert_eq!(map.address.as_deref(), Some("me@example.com"));

        let map = load(&[("address = 3\n", false)]);
        assert_eq!(map.errors.len(), 1);
        assert!(map.address.is_none());
    }
}
