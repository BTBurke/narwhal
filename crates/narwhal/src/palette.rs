//! The command palette: every command with its name and keys, and the
//! pickers that fill in a command's argument (a folder, a theme, an account).
//!
//! It is gpui-component's `Command` over the window. Each entry carries a
//! [`Run`] action, so picking one runs exactly what a key bound to it would.
//! A picker's entries carry the rest of the pipeline that opened it, which is
//! how `mark-read, move-to-folder` finishes after the pick.

use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::commands::{self, COMMANDS, Cmd, Run, Step};
use crate::keymap::Keymap;
use crate::shell::{FolderChoice, Pane, Shell, folder_choices};
use crate::theme::{ActiveTokens as _, AppTheme, AppearanceSetting, TextRole as _};

const WIDTH: f32 = 560.;

pub enum PaletteMode {
    Commands,
    /// Pick the folder argument for `cmd`, then run `rest`.
    Folders {
        cmd: Cmd,
        rest: Vec<Step>,
    },
    /// Pick a theme, then run `rest`.
    Themes {
        rest: Vec<Step>,
    },
    /// Pick a mail account, then run `rest`.
    Accounts {
        rest: Vec<Step>,
    },
    /// Type the handle to sign in, then run `rest`.
    Handle {
        rest: Vec<Step>,
    },
}

/// Commands that make no sense picked from the palette itself.
/// `set-theme`'s choices: the row title, the argument, the setting.
pub(crate) const THEMES: [(&str, &str, AppearanceSetting); 3] = [
    ("Match system", "system", AppearanceSetting::System),
    ("Light", "light", AppearanceSetting::Light),
    ("Dark", "dark", AppearanceSetting::Dark),
];

/// What the main window's palette lists: not what only a compose window does.
fn listed(cmd: Cmd) -> bool {
    !matches!(
        cmd,
        Cmd::CommandPalette | Cmd::Dismiss | Cmd::SendMessage | Cmd::AttachFile
    )
}

impl Shell {
    pub(crate) fn new_palette(window: &mut Window, cx: &mut Context<Self>) -> Entity<CommandState> {
        cx.new(|cx| CommandState::new(window, cx))
    }

    pub(crate) fn open_palette(
        &mut self,
        mode: PaletteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette_mode.is_none() {
            self.palette_return = self.focused_pane(window, cx);
        }
        self.settings_open = false;
        self.account_menu_open = false;
        self.palette_mode = Some(mode);
        self.palette.update(cx, |state, cx| {
            state.set_query("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Close it and give focus back to the pane that had it. `cancelled`
    /// also ends the pipeline that opened it.
    pub(crate) fn close_palette(
        &mut self,
        cancelled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette_mode.take().is_none() {
            return;
        }
        let pane = match self.palette_return.take() {
            Some(Pane::Folders) if !self.sidebar_open(window) => Pane::List,
            Some(pane) => pane,
            None => Pane::List,
        };
        self.pane_focus(pane).focus(window, cx);
        if cancelled {
            self.settle(cx);
        }
        cx.notify();
    }

    fn command_row(
        &self,
        title: SharedString,
        keyword: Option<SharedString>,
        pipeline: &str,
        checked: bool,
    ) -> CommandItem {
        row(&self.keymap, title, keyword, pipeline, checked)
    }

    fn palette_entries(&self, mode: &PaletteMode, cx: &App) -> (Vec<CommandGroup>, &'static str) {
        match mode {
            PaletteMode::Commands => (command_groups(&self.keymap, listed), "Type a command…"),
            PaletteMode::Folders { cmd, rest } => {
                let items = folder_choices(&self.store).into_iter().map(|folder| {
                    let mut steps = vec![Step::with_arg(*cmd, folder.path.clone())];
                    steps.extend(rest.iter().cloned());
                    let current = *cmd == Cmd::GoToFolder && self.folder == Some(folder.id);
                    folder_row(&self.keymap, &folder, &commands::join(&steps), current)
                });
                let placeholder = if *cmd == Cmd::MoveToFolder {
                    "Move to folder…"
                } else {
                    "Go to folder…"
                };
                (vec![CommandGroup::new().items(items)], placeholder)
            }
            PaletteMode::Themes { rest } => {
                let setting = cx.global::<AppTheme>().setting();
                let items = THEMES.iter().map(|&(title, arg, value)| {
                    let mut steps = vec![Step::with_arg(Cmd::SetTheme, arg)];
                    steps.extend(rest.iter().cloned());
                    self.command_row(
                        title.into(),
                        None,
                        &commands::join(&steps),
                        setting == value,
                    )
                });
                (vec![CommandGroup::new().items(items)], "Switch theme…")
            }
            PaletteMode::Accounts { rest } => {
                let items = self
                    .mail_accounts()
                    .into_iter()
                    .enumerate()
                    .map(|(i, account)| {
                        let mut steps = vec![Step::with_arg(Cmd::SwitchAccount, account.address)];
                        steps.extend(rest.iter().cloned());
                        row_with_detail(
                            &self.keymap,
                            account.label,
                            Some(account.kind.into()),
                            None,
                            &commands::join(&steps),
                            // The one shown is listed first.
                            i == 0,
                        )
                    });
                (
                    vec![CommandGroup::new().items(items)],
                    "Switch mail account…",
                )
            }
            PaletteMode::Handle { rest } => {
                // The one row follows what is typed; filtering is off.
                let handle = self.palette.read(cx).query(cx).trim().to_owned();
                let handle = handle.strip_prefix('@').unwrap_or(&handle).to_owned();
                let items =
                    (!handle.is_empty() && !handle.contains(char::is_whitespace)).then(|| {
                        let mut steps = vec![Step::with_arg(Cmd::SignIn, handle.clone())];
                        steps.extend(rest.iter().cloned());
                        self.command_row(
                            format!("Sign in as {handle}").into(),
                            None,
                            &commands::join(&steps),
                            false,
                        )
                    });
                (
                    vec![CommandGroup::new().items(items)],
                    "Your handle, e.g. alice.example.com",
                )
            }
        }
    }

    /// The palette and the scrim behind it; `None` while closed.
    pub(crate) fn render_palette(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let mode = self.palette_mode.as_ref()?;
        let (groups, placeholder) = self.palette_entries(mode, cx);
        let typing = matches!(mode, PaletteMode::Handle { .. });
        let shell = cx.entity().downgrade();
        let palette = groups
            .into_iter()
            .fold(Command::new(&self.palette), Command::group)
            .placeholder(placeholder)
            .bordered(false)
            .large()
            .max_h(px(420.))
            .when(typing, |palette| {
                let shell = cx.entity().downgrade();
                palette.filterable(false).on_query(move |_, _, cx| {
                    shell.update(cx, |_, cx| cx.notify()).ok();
                })
            })
            .on_cancel(move |window, cx| {
                shell
                    .update(cx, |this, cx| this.close_palette(true, window, cx))
                    .ok();
            });

        let dismiss = cx.entity().downgrade();
        Some(overlay(
            palette,
            move |window, cx| {
                dismiss
                    .update(cx, |this, cx| this.close_palette(true, window, cx))
                    .ok();
            },
            cx,
        ))
    }
}

/// The palette's groups: the commands `listed` lets through, then the user's.
pub(crate) fn command_groups(keymap: &Keymap, listed: fn(Cmd) -> bool) -> Vec<CommandGroup> {
    let mut groups: Vec<CommandGroup> = Vec::new();
    let mut heading = "";
    for spec in COMMANDS.iter().filter(|s| listed(s.cmd)) {
        if spec.group != heading {
            heading = spec.group;
            groups.push(CommandGroup::new().label(heading));
        }
        let name = Some(spec.name.into());
        let item = row(keymap, spec.title.into(), name, spec.name, false);
        let last = groups.pop().expect("a group was pushed");
        groups.push(last.item(item));
    }
    if !keymap.commands.is_empty() {
        groups.push(
            CommandGroup::new()
                .label("Your commands")
                .items(keymap.commands.iter().map(|c| {
                    let keyword = format!("{} · {}", c.name, c.pipeline);
                    row(
                        keymap,
                        c.title.clone().into(),
                        Some(keyword.into()),
                        &c.name,
                        false,
                    )
                })),
        );
    }
    groups
}

/// One palette row: the name, a check when `checked`, and the shortcut of
/// `pipeline`, which the row runs when picked.
pub(crate) fn row(
    keymap: &Keymap,
    title: SharedString,
    keyword: Option<SharedString>,
    pipeline: &str,
    checked: bool,
) -> CommandItem {
    row_with_detail(keymap, title, None, keyword, pipeline, checked)
}

/// A row with `detail` after the name, dimmed: a folder's parents.
pub(crate) fn row_with_detail(
    keymap: &Keymap,
    title: SharedString,
    detail: Option<SharedString>,
    keyword: Option<SharedString>,
    pipeline: &str,
    checked: bool,
) -> CommandItem {
    let keys = keymap.shortcut(pipeline);
    // The command id and pipeline are searchable but not shown: the row
    // reads as the name and its shortcut (ids belong in the docs).
    let mut keywords = vec![SharedString::from(pipeline.to_owned())];
    keywords.extend(keyword);
    CommandItem::new()
        .label(title.clone())
        .keywords(keywords)
        .action(Box::new(Run::new(pipeline.to_owned())))
        .child(move |_, cx| {
            let t = cx.tokens();
            let menu = t.components.menu.clone();
            let ui = t.typography.ui.clone();
            h_flex()
                .w_full()
                .gap_3()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .max_w_full()
                                .truncate()
                                .text_role(&ui.body)
                                .text_color(menu.text)
                                .child(title.clone()),
                        )
                        .when_some(detail.clone(), |row, detail| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_role(&ui.caption)
                                    .text_color(menu.shortcut)
                                    .child(detail),
                            )
                        }),
                )
                .when(checked, |row| {
                    row.child(
                        Icon::new(gpui_kit::assets::IconName::Check)
                            .size(px(14.))
                            .text_color(menu.check),
                    )
                })
                .when_some(keys.clone(), |row, keys| {
                    row.child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .rounded(t.shape.radius_sm)
                            .bg(t.colors.surface.muted)
                            .text_role(&ui.caption)
                            .text_color(menu.shortcut)
                            .child(keys),
                    )
                })
        })
}

/// The palette's frame over a window: a scrim (a click on it calls
/// `dismiss`) and the box at the top that holds `palette`.
pub(crate) fn overlay(
    palette: impl IntoElement,
    dismiss: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let t = cx.tokens();
    let (bg, border, scrim, radius) = (
        t.components.menu.background,
        t.components.menu.border,
        t.colors.surface.scrim,
        t.shape.radius_lg,
    );
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("palette-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .bg(scrim)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| dismiss(window, cx)),
        )
        .child(
            h_flex()
                .absolute()
                .top(px(72.))
                .left_0()
                .right_0()
                .justify_center()
                .child(
                    div()
                        .id("palette")
                        .occlude()
                        // The palette closes itself on Esc and lets the key
                        // go on; here it stops, or the window's own Esc would
                        // also close what is under the palette.
                        .on_action(|_: &gpui_kit::component::dialog::Cancel, _, _| {})
                        .w(px(WIDTH))
                        .max_w_full()
                        .mx_4()
                        .p_1()
                        .rounded(radius)
                        .bg(bg)
                        .border_1()
                        .border_color(border)
                        .shadow_lg()
                        .child(palette),
                ),
        )
}

/// A folder picker's row: the folder's name, its parents dimmed after it.
/// Typing matches the whole path, so a parent's name finds its children.
pub(crate) fn folder_row(
    keymap: &Keymap,
    folder: &FolderChoice,
    pipeline: &str,
    checked: bool,
) -> CommandItem {
    row_with_detail(
        keymap,
        folder.name.clone().into(),
        (!folder.parent_path.is_empty()).then(|| folder.parent_path.clone().into()),
        Some(folder.path.clone().into()),
        pipeline,
        checked,
    )
}
