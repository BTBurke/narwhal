//! Named commands and the pipelines built from them.
//!
//! Every thing the app can do from the keyboard is a command with a
//! kebab-case name (`move-to-archive`). A *pipeline* is a list of steps
//! separated by commas, each a command name and an optional argument:
//!
//! ```text
//! mark-read, move-to-archive
//! go-to-folder Projects/Atmosphere
//! ```
//!
//! Keys and palette entries run pipelines through one gpui action, [`Run`],
//! so gpui's keymap (including sequences like `g i`) does the dispatch. User
//! commands from `config.toml` are pipelines with a name, and can be used
//! as steps in turn; [`parse`] expands them.
//!
//! How steps behave is up to `Shell::exec` (`shell_commands.rs`). The one
//! rule that matters for pipelines: messages a step moves out of the folder
//! stay the target until the pipeline ends, so `report-spam,
//! permanent-delete` deletes the messages it reported.

use std::fmt;

use gpui_kit::{Action, SharedString};

/// Run a pipeline. The text is parsed when it runs, so a key bound to a user
/// command picks up a change to that command on reload.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = app, no_json)]
pub struct Run {
    pub pipeline: SharedString,
}

impl Run {
    pub fn new(pipeline: impl Into<SharedString>) -> Self {
        Self {
            pipeline: pipeline.into(),
        }
    }
}

/// What a command's argument names. Commands that take one open a picker in
/// the palette when it is left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgKind {
    None,
    /// A folder path, `Projects/Atmosphere`, or a folder name if only one
    /// folder has it. Case doesn't matter.
    Folder,
    /// `system`, `light` or `dark`.
    Theme,
    /// An Atmosphere handle, `alice.example.com`.
    Handle,
    /// A mail account's address, `alice@example.com`. Case doesn't matter.
    Account,
}

macro_rules! define_commands {
    ($($group:literal { $($cmd:ident $name:literal $title:literal $(arg $arg:ident)?;)* })*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Cmd { $($($cmd,)*)* }

        /// Every command, in palette order.
        pub const COMMANDS: &[Spec] = &[$($(Spec {
            cmd: Cmd::$cmd,
            name: $name,
            title: $title,
            group: $group,
            arg: define_commands!(@arg $($arg)?),
        },)*)*];
    };
    (@arg) => { ArgKind::None };
    (@arg $arg:ident) => { ArgKind::$arg };
}

define_commands! {
    "Messages" {
        Reply "reply" "Reply";
        ReplyAll "reply-all" "Reply all";
        Forward "forward" "Forward";
        MarkRead "mark-read" "Mark as read";
        MarkUnread "mark-unread" "Mark as unread";
        ToggleRead "toggle-read" "Toggle read";
        Star "star" "Star";
        Unstar "unstar" "Remove star";
        ToggleStar "toggle-star" "Toggle star";
        MoveToArchive "move-to-archive" "Archive";
        MoveToInbox "move-to-inbox" "Move to Inbox";
        MoveToTrash "move-to-trash" "Move to Trash";
        ReportSpam "report-spam" "Report spam";
        NotSpam "not-spam" "Not spam (move to Inbox)";
        MoveToFolder "move-to-folder" "Move to folder…" arg Folder;
        PermanentDelete "permanent-delete" "Delete permanently";
        EmptyTrash "empty-trash" "Empty Trash…";
    }
    "Compose" {
        Compose "compose" "New message";
        SendMessage "send-message" "Send message";
        AttachFile "attach-file" "Attach files…";
    }
    "Selection" {
        NextMessage "next-message" "Next message";
        PreviousMessage "previous-message" "Previous message";
        FirstMessage "first-message" "First message";
        LastMessage "last-message" "Last message";
        ExtendDown "extend-down" "Extend selection down";
        ExtendUp "extend-up" "Extend selection up";
        ToggleSelected "toggle-selected" "Select or deselect message";
        SelectAll "select-all" "Select all in folder";
        ClearSelection "clear-selection" "Clear selection";
    }
    "Folders" {
        GoToInbox "go-to-inbox" "Go to Inbox";
        GoToArchive "go-to-archive" "Go to Archive";
        GoToSent "go-to-sent" "Go to Sent";
        GoToDrafts "go-to-drafts" "Go to Drafts";
        GoToSpam "go-to-spam" "Go to Spam";
        GoToTrash "go-to-trash" "Go to Trash";
        GoToFolder "go-to-folder" "Go to folder…" arg Folder;
        NextFolder "next-folder" "Next folder";
        PreviousFolder "previous-folder" "Previous folder";
        CollapseFolder "collapse-folder" "Collapse folder";
        ExpandFolder "expand-folder" "Expand folder";
        ToggleFolder "toggle-folder" "Collapse or expand folder";
    }
    "Focus" {
        FocusFolders "focus-folders" "Focus folders";
        FocusList "focus-list" "Focus message list";
        FocusReader "focus-reader" "Focus reading pane";
        FocusNextPane "focus-next-pane" "Focus next pane";
        FocusPreviousPane "focus-previous-pane" "Focus previous pane";
        FocusSearch "focus-search" "Search mail";
    }
    "Reading" {
        OpenMessage "open-message" "Open in a new window";
        ScrollDown "scroll-down" "Scroll down";
        ScrollUp "scroll-up" "Scroll up";
        PageDown "page-down" "Page down";
        PageUp "page-up" "Page up";
        ScrollToTop "scroll-to-top" "Scroll to top";
        ScrollToBottom "scroll-to-bottom" "Scroll to bottom";
    }
    "View" {
        ToggleSidebar "toggle-sidebar" "Show or hide folders";
        ToggleDensity "toggle-density" "Toggle compact rows";
        TextLarger "text-larger" "Larger text";
        TextSmaller "text-smaller" "Smaller text";
        TextReset "text-reset" "Reset text size";
        CycleTheme "cycle-theme" "Cycle theme";
        SetTheme "set-theme" "Switch theme…" arg Theme;
        ViewSettings "view-settings" "View settings";
        ConnectionDetails "connection-details" "Connection details…";
    }
    "Account" {
        SignIn "sign-in" "Sign in…" arg Handle;
        SignOut "sign-out" "Sign out";
        SwitchAccount "switch-account" "Switch mail account…" arg Account;
        SendReport "send-report" "Send a report…";
    }
    "App" {
        CommandPalette "command-palette" "Command palette";
        Dismiss "dismiss" "Close menu or palette";
        ReloadConfig "reload-config" "Reload settings";
        CheckForUpdates "check-for-updates" "Check for updates…";
        Quit "quit" "Quit";
    }
}

pub struct Spec {
    pub cmd: Cmd,
    pub name: &'static str,
    pub title: &'static str,
    pub group: &'static str,
    pub arg: ArgKind,
}

impl Cmd {
    pub fn spec(self) -> &'static Spec {
        COMMANDS
            .iter()
            .find(|s| s.cmd == self)
            .expect("every command has a spec")
    }

    pub fn name(self) -> &'static str {
        self.spec().name
    }

    pub fn by_name(name: &str) -> Option<Self> {
        COMMANDS.iter().find(|s| s.name == name).map(|s| s.cmd)
    }
}

/// One step of a pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub cmd: Cmd,
    pub arg: Option<String>,
}

impl Step {
    pub fn new(cmd: Cmd) -> Self {
        Self { cmd, arg: None }
    }

    pub fn with_arg(cmd: Cmd, arg: impl Into<String>) -> Self {
        Self {
            cmd,
            arg: Some(arg.into()),
        }
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.cmd.name())?;
        if let Some(arg) = &self.arg {
            write!(f, " {arg}")?;
        }
        Ok(())
    }
}

/// Steps written back as pipeline text.
pub fn join(steps: &[Step]) -> String {
    steps
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// User commands nest at most this deep, which also stops a command that
/// names itself.
const MAX_DEPTH: usize = 8;

/// Parse pipeline text into built-in steps. `user` looks up a user command's
/// pipeline by name; those are expanded in place.
pub fn parse<'a>(text: &str, user: &impl Fn(&str) -> Option<&'a str>) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    expand(text, user, 0, &mut out)?;
    if out.is_empty() {
        return Err("empty pipeline".into());
    }
    Ok(out)
}

fn expand<'a>(
    text: &str,
    user: &impl Fn(&str) -> Option<&'a str>,
    depth: usize,
    out: &mut Vec<Step>,
) -> Result<(), String> {
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, arg) = match part.split_once(char::is_whitespace) {
            Some((name, arg)) => (name, Some(arg.trim().to_owned())),
            None => (part, None),
        };
        if let Some(cmd) = Cmd::by_name(name) {
            if arg.is_some() && cmd.spec().arg == ArgKind::None {
                return Err(format!("`{name}` takes no argument"));
            }
            out.push(Step { cmd, arg });
        } else if let Some(body) = user(name) {
            if arg.is_some() {
                return Err(format!("`{name}` takes no argument"));
            }
            if depth >= MAX_DEPTH {
                return Err(format!("`{name}` nests too deeply (does it use itself?)"));
            }
            expand(body, user, depth + 1, out)?;
        } else {
            return Err(format!("unknown command `{name}`"));
        }
    }
    Ok(())
}

/// `archive-read` → "Archive read", for user commands in the palette.
pub fn humanize(name: &str) -> String {
    let words = name.replace(['-', '_'], " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_user(_: &str) -> Option<&'static str> {
        None
    }

    #[test]
    fn names_are_unique_kebab_case() {
        for (i, a) in COMMANDS.iter().enumerate() {
            assert!(
                a.name.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "{}",
                a.name
            );
            assert!(COMMANDS[i + 1..].iter().all(|b| b.name != a.name));
            assert_eq!(Cmd::by_name(a.name), Some(a.cmd));
        }
    }

    /// The palette shows names, not ids, so docs/commands.md is where users
    /// find the ids for their bindings: every command has a row there.
    #[test]
    fn every_command_is_documented() {
        let doc = include_str!("../../../docs/commands.md");
        for spec in COMMANDS {
            let row = format!("| `{}` | {} |", spec.name, spec.title);
            assert!(doc.contains(&row), "docs/commands.md lacks: {row}");
        }
    }

    #[test]
    fn parses_steps_and_arguments() {
        let steps = parse(
            " mark-read,move-to-folder  Projects/Atmosphere , quit",
            &no_user,
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                Step::new(Cmd::MarkRead),
                Step::with_arg(Cmd::MoveToFolder, "Projects/Atmosphere"),
                Step::new(Cmd::Quit),
            ]
        );
        assert_eq!(
            join(&steps),
            "mark-read, move-to-folder Projects/Atmosphere, quit"
        );
    }

    #[test]
    fn rejects_unknown_names_and_stray_arguments() {
        assert!(
            parse("mark-red", &no_user)
                .unwrap_err()
                .contains("mark-red")
        );
        assert!(parse("mark-read now", &no_user).is_err());
        assert!(parse(" , ", &no_user).is_err());
    }

    #[test]
    fn expands_user_commands_and_stops_loops() {
        let user = |name: &str| match name {
            "archive-read" => Some("mark-read, move-to-archive"),
            "tidy" => Some("archive-read, next-message"),
            "loop" => Some("mark-read, loop"),
            _ => None,
        };
        assert_eq!(
            parse("tidy", &user).unwrap(),
            [
                Step::new(Cmd::MarkRead),
                Step::new(Cmd::MoveToArchive),
                Step::new(Cmd::NextMessage),
            ]
        );
        assert!(parse("loop", &user).unwrap_err().contains("nests"));
    }

    #[test]
    fn humanizes_names() {
        assert_eq!(humanize("archive-read"), "Archive read");
    }
}
