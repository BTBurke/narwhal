//! The window: a title bar over three panes (folders, messages, reader).
//!
//! The sidebar and the list keep their widths when the window resizes; only
//! the reading pane absorbs the change, so nothing to its left reflows.
//!
//! When the window gets too small for that, space is given up in order: the
//! list narrows towards its minimum (its saved width is kept, and comes back
//! when there's room), then the sidebar steps out of the split and toggling
//! it opens it over the list instead. Neither changes the saved layout.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use fixtures::{MailStore, MailboxId, MessageId};
use gpui_kit::component::{
    Icon, h_flex,
    resizable::{ResizablePanelEvent, ResizableState, h_resizable, resizable_panel},
    tooltip::Tooltip,
    v_flex, window_paddings,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::band::Band;
use crate::layout_state::{
    LIST_MAX, LIST_MIN, LayoutState, READER_MIN, SIDEBAR_MAX, SIDEBAR_MIN, px_f32,
};
use crate::message_list::options::{Density, RowOptions};
use crate::message_list::selection::{ClickKind, Selection};
use crate::message_list::{Entry, ListKey};
use crate::theme::tokens::TitleBarTokens;
use crate::theme::{
    ActiveTokens as _, AppTheme, AppearanceSetting, TEXT_SCALE_STEP, TextRole as _,
};

actions!(
    shell,
    [
        ToggleSidebar,
        ToggleDensity,
        TextLarger,
        TextSmaller,
        TextReset,
        CycleAppearance
    ]
);

const SAVE_DELAY: Duration = Duration::from_millis(400);

pub struct Shell {
    pub(crate) store: Rc<MailStore>,
    layout: LayoutState,
    panes: Entity<ResizableState>,
    pub(crate) folder: Option<MailboxId>,
    pub(crate) selection: Selection,
    /// Narrow mode only: the sidebar is open over the list.
    sidebar_overlay: bool,
    pub(crate) list_state: ListState,
    pub(crate) list_key: Option<ListKey>,
    pub(crate) entries: Rc<Vec<Entry>>,
    /// Folder groups folded away in the sidebar.
    pub(crate) collapsed: HashSet<MailboxId>,
    pub(crate) reader_scroll: ScrollHandle,
    pub(crate) body: Option<(MessageId, SharedString)>,
    focus: FocusHandle,
    save_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    pub fn new(
        store: Rc<MailStore>,
        layout: LayoutState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let panes = cx.new(|_| ResizableState::default());
        let folder = layout
            .folder
            .as_deref()
            .and_then(|path| find_folder(&store, path))
            .or_else(|| Some(store.mailbox_by_role(fixtures::MailboxRole::Inbox).id));

        let subscriptions = vec![
            cx.subscribe_in(
                &panes,
                window,
                |this, panes, _: &ResizablePanelEvent, _, cx| {
                    this.remember_pane_sizes(panes.read(cx).sizes().clone(), cx);
                },
            ),
            cx.observe_window_appearance(window, |_, window, cx| {
                crate::theme::set_os_appearance(
                    crate::theme::os_appearance(window.appearance()),
                    cx,
                );
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.layout.set_window_bounds(window.window_bounds());
                this.schedule_save(cx);
            }),
            cx.on_app_quit(|this, _| {
                this.layout.save();
                async {}
            }),
            cx.on_release(|this, _| this.layout.save()),
        ];

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        Self {
            store,
            layout,
            panes,
            folder,
            selection: Selection::default(),
            sidebar_overlay: false,
            list_state: ListState::new(0, ListAlignment::Top, px(200.)),
            list_key: None,
            entries: Rc::new(Vec::new()),
            collapsed: HashSet::new(),
            reader_scroll: ScrollHandle::new(),
            body: None,
            focus,
            save_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// Width the panes can use: the window minus the client-side frame.
    fn pane_width(window: &Window) -> f32 {
        let frame = window_paddings(window);
        px_f32(window.viewport_size().width - frame.left - frame.right) - 2.
    }

    /// Too small for the sidebar even with the list at its minimum.
    fn is_narrow(&self, window: &Window) -> bool {
        Self::pane_width(window) < self.layout.sidebar_width + LIST_MIN + READER_MIN
    }

    /// Whether the sidebar is one of the split's panes right now.
    fn sidebar_docked(&self, window: &Window) -> bool {
        !self.layout.sidebar_collapsed && !self.is_narrow(window)
    }

    /// The widest the list may be this frame while leaving the reader its
    /// minimum. Capping the range rather than resizing keeps the stored size,
    /// so the list returns to it once the window is wide enough again.
    fn list_max(&self, window: &Window) -> f32 {
        let sidebar = if self.sidebar_docked(window) {
            self.layout.sidebar_width
        } else {
            0.
        };
        (Self::pane_width(window) - sidebar - READER_MIN).clamp(LIST_MIN, LIST_MAX)
    }

    /// A list first laid out while capped (the window opened small) records
    /// the capped width as its size, and the cap lifting doesn't undo that.
    /// Once the saved width fits again, put it back. The saved width is what
    /// gets applied, so the resize event this sends saves nothing new.
    fn restore_list_width(&mut self, list_max: f32, window: &mut Window, cx: &mut Context<Self>) {
        let want = self.layout.list_width;
        let Some(&have) = self.panes.read(cx).sizes().get(1) else {
            return;
        };
        if px_f32(have) + 0.5 < want && want <= list_max {
            let panes = self.panes.clone();
            window.defer(cx, move |window, cx| {
                panes.update(cx, |panes, cx| panes.resize_panel(1, px(want), window, cx));
            });
        }
    }

    fn remember_pane_sizes(&mut self, sizes: Vec<Pixels>, cx: &mut Context<Self>) {
        // Hidden panels keep a slot in `sizes`, so indices are stable:
        // 0 sidebar, 1 list, 2 reader. A hidden sidebar reports zero.
        if let Some(&w) = sizes.first().filter(|w| px_f32(**w) >= SIDEBAR_MIN) {
            self.layout.sidebar_width = px_f32(w).min(SIDEBAR_MAX);
        }
        if let Some(&w) = sizes.get(1).filter(|w| px_f32(**w) >= LIST_MIN) {
            self.layout.list_width = px_f32(w).min(LIST_MAX);
        }
        self.schedule_save(cx);
    }

    /// Writes the layout once things have been still for a moment, so a drag
    /// or a window resize saves once rather than every frame.
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, _| this.layout.save()).ok();
        }));
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_narrow(window) {
            self.sidebar_overlay = !self.sidebar_overlay;
        } else {
            self.layout.sidebar_collapsed = !self.layout.sidebar_collapsed;
            self.schedule_save(cx);
        }
        cx.notify();
    }

    pub(crate) fn select_folder(&mut self, id: MailboxId, cx: &mut Context<Self>) {
        self.sidebar_overlay = false;
        if self.folder != Some(id) {
            self.folder = Some(id);
            self.selection.clear();
            self.layout.folder = Some(folder_path(&self.store, id));
            self.schedule_save(cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_collapsed(&mut self, id: MailboxId, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        cx.notify();
    }

    pub(crate) fn row_options(&self) -> RowOptions {
        self.layout.rows
    }

    fn toggle_density(&mut self, _: &ToggleDensity, _: &mut Window, cx: &mut Context<Self>) {
        self.layout.rows.density = self.layout.rows.density.toggled();
        self.schedule_save(cx);
        cx.notify();
    }

    fn set_text_scale(&mut self, percent: u16, cx: &mut Context<Self>) {
        self.layout.text_scale = crate::theme::set_text_scale(percent, cx);
        self.schedule_save(cx);
        cx.notify();
    }

    fn text_larger(&mut self, _: &TextLarger, _: &mut Window, cx: &mut Context<Self>) {
        self.set_text_scale(self.layout.text_scale + TEXT_SCALE_STEP, cx);
    }

    fn text_smaller(&mut self, _: &TextSmaller, _: &mut Window, cx: &mut Context<Self>) {
        self.set_text_scale(self.layout.text_scale.saturating_sub(TEXT_SCALE_STEP), cx);
    }

    fn text_reset(&mut self, _: &TextReset, _: &mut Window, cx: &mut Context<Self>) {
        self.set_text_scale(100, cx);
    }

    fn cycle_appearance(&mut self, _: &CycleAppearance, _: &mut Window, cx: &mut Context<Self>) {
        let theme = cx.global::<AppTheme>();
        let next = theme.setting().next(theme.os());
        crate::theme::set_appearance(next, cx);
        self.layout.appearance = next;
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn click_message(&mut self, id: MessageId, kind: ClickKind, cx: &mut Context<Self>) {
        let Some(folder) = self.folder else { return };
        let before = self.selection.primary();
        self.selection
            .click(id, kind, self.store.messages_in(folder));
        if self.selection.primary() != before {
            self.reader_scroll.set_offset(point(px(0.), px(0.)));
        }
        cx.notify();
    }

    /// The message the reader shows, when exactly that one is in view.
    pub(crate) fn reading(&self) -> Option<MessageId> {
        self.selection.primary()
    }

    fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let docked = self.sidebar_docked(window);
        let open = docked || self.sidebar_overlay;
        let t = cx.tokens();
        let tb = t.components.title_bar.clone();
        let ui = t.typography.ui.clone();
        let radius = t.shape.radius_md;
        let me = self.store.me();
        let handle: SharedString = match &me.atproto {
            Some(at) => format!("@{}", at.handle).into(),
            None => me.email.clone().into(),
        };
        let initials: SharedString = me
            .name
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect::<String>()
            .into();
        let avatar_hue = me
            .atproto
            .as_ref()
            .map_or(0.58, |at| f32::from(at.avatar_hue) / 360.);
        let tone = t.avatar;

        // The brand sits over the sidebar so the search lines up with the
        // list, as in the approved comp.
        let brand_width = if docked {
            px(self.layout.sidebar_width)
        } else {
            px(0.)
        };

        Band::new()
            .child(
                h_flex()
                    .flex_none()
                    .min_w(brand_width)
                    .h_full()
                    .pl_2()
                    .pr_3()
                    .gap_1()
                    .child(
                        band_button("toggle-sidebar", &tb, radius)
                            .child(Icon::new(if open {
                                assets::IconName::PanelLeftClose
                            } else {
                                assets::IconName::PanelLeftOpen
                            }))
                            .tooltip(move |window, cx| {
                                Tooltip::new(if open { "Hide folders" } else { "Show folders" })
                                    .action(&ToggleSidebar, Some("Shell"))
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_sidebar(&ToggleSidebar, window, cx)
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .pl_1()
                            .child(
                                Icon::empty()
                                    .path(crate::assets::MAIL_MARK)
                                    .size(px(24.))
                                    .text_color(tb.icon),
                            )
                            .child(
                                div()
                                    .text_size(ui.heading.size * 1.6)
                                    .line_height(ui.heading.line_height * 1.4)
                                    .font_weight(ui.heading.strong())
                                    .child("Mail"),
                            ),
                    ),
            )
            .child(
                // Search isn't built yet; the field holds its place.
                h_flex()
                    .id("search")
                    .flex_1()
                    .max_w(px(560.))
                    .min_w(px(120.))
                    .h(px(38.))
                    .px_3()
                    .gap_2()
                    .rounded(radius)
                    .bg(tb.search_background)
                    .text_color(tb.search_placeholder)
                    .text_role(&ui.body)
                    .child(Icon::new(assets::IconName::Search).size(px(16.)))
                    .child(div().truncate().child("Search mail"))
                    .tooltip(|window, cx| Tooltip::new("Search isn't built yet").build(window, cx)),
            )
            .child(div().flex_1())
            .child(
                h_flex().flex_none().h_full().gap_2().pr_3().child(
                    h_flex()
                        .gap_2()
                        .pl_2()
                        .child(
                            div()
                                .flex_none()
                                .size(px(34.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(hsla(
                                    avatar_hue,
                                    f32::from(tone.saturation) / 100.,
                                    f32::from(tone.lightness) / 100.,
                                    1.,
                                ))
                                .text_color(tone.text)
                                .text_size(ui.caption.size)
                                .font_weight(ui.caption.strong())
                                .child(initials),
                        )
                        .child(div().text_role(&ui.body).child(handle)),
                ),
            )
    }

    /// Folder status on the left, view controls on the right. Room for sync
    /// and other status later.
    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let sb = t.components.status_bar.clone();
        let ui = t.typography.ui.clone();
        let radius = t.shape.radius_sm;
        let theme = cx.global::<AppTheme>();
        let (setting, os) = (theme.setting(), theme.os());
        let status = self.folder.map(|id| {
            let m = self.store.mailbox(id);
            let total = match m.total {
                1 => "1 message".to_owned(),
                n => format!("{} messages", group_thousands(n)),
            };
            match m.unread {
                0 => total,
                n => format!("{} unread · {total}", group_thousands(n)),
            }
        });
        let title = self.folder.map(|id| self.store.mailbox(id).name.clone());
        let hover = sb.control_hover;
        let control = move |id: &'static str| {
            h_flex()
                .id(id)
                .h_full()
                .px_2()
                .gap_1p5()
                .rounded(radius)
                .text_color(sb.icon)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
        };

        h_flex()
            .flex_none()
            .w_full()
            .h(t.density.status_bar_height)
            .px_3()
            .gap_2()
            .bg(sb.background)
            .border_t_1()
            .border_color(sb.border)
            .text_role(&ui.caption)
            .text_color(sb.secondary_text)
            .when_some(title, |bar, title| {
                bar.child(
                    div()
                        .flex_none()
                        .text_color(sb.text)
                        .font_weight(ui.caption.strong())
                        .child(title),
                )
            })
            .when_some(status, |bar, status| {
                bar.child(div().flex_1().min_w_0().truncate().child(status))
            })
            .child(
                h_flex()
                    .flex_none()
                    .h_full()
                    .py_0p5()
                    .gap_1()
                    .child(
                        control("toggle-density")
                            .child(
                                Icon::new(match self.layout.rows.density {
                                    Density::Comfortable => assets::IconName::Rows2,
                                    Density::Compact => assets::IconName::Rows4,
                                })
                                .size(px(14.)),
                            )
                            .child(match self.layout.rows.density {
                                Density::Comfortable => "Comfortable",
                                Density::Compact => "Compact",
                            })
                            .tooltip(|window, cx| {
                                Tooltip::new("Switch row density")
                                    .action(&ToggleDensity, Some("Shell"))
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_density(&ToggleDensity, window, cx)
                            })),
                    )
                    .child(
                        control("appearance")
                            .child(
                                Icon::new(match setting {
                                    AppearanceSetting::System => assets::IconName::SunMoon,
                                    AppearanceSetting::Light => assets::IconName::Sun,
                                    AppearanceSetting::Dark => assets::IconName::Moon,
                                })
                                .size(px(14.)),
                            )
                            .child(match setting {
                                AppearanceSetting::System => "System",
                                AppearanceSetting::Light => "Light",
                                AppearanceSetting::Dark => "Dark",
                            })
                            .tooltip(move |window, cx| {
                                let label = match setting.next(os) {
                                    AppearanceSetting::System => "Follow the system appearance",
                                    AppearanceSetting::Light => "Always light",
                                    AppearanceSetting::Dark => "Always dark",
                                };
                                Tooltip::new(label)
                                    .action(&CycleAppearance, Some("Shell"))
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cycle_appearance(&CycleAppearance, window, cx)
                            })),
                    ),
            )
    }

    fn render_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let docked = self.sidebar_docked(window);
        let list_max = self.list_max(window);
        self.restore_list_width(list_max, window, cx);
        let k = &cx.tokens().components;
        let (sidebar_bg, sidebar_border, border) =
            (k.sidebar.background, k.sidebar.border, k.reader.border);

        h_resizable("panes")
            .with_state(&self.panes)
            .child(
                resizable_panel()
                    .visible(docked)
                    .size(px(self.layout.sidebar_width))
                    .size_range(px(SIDEBAR_MIN)..px(SIDEBAR_MAX))
                    .fixed()
                    .child(
                        div()
                            .size_full()
                            .bg(sidebar_bg)
                            .border_r_1()
                            .border_color(sidebar_border)
                            .child(self.render_sidebar(window, cx)),
                    ),
            )
            .child(
                resizable_panel()
                    .size(px(self.layout.list_width))
                    .size_range(px(LIST_MIN)..px(list_max))
                    .fixed()
                    .child(self.render_message_list(window, cx)),
            )
            .child(
                resizable_panel()
                    .size_range(px(READER_MIN)..Pixels::MAX)
                    .child(
                        div()
                            .size_full()
                            .border_l_1()
                            .border_color(border)
                            .child(self.render_reader(window, cx)),
                    ),
            )
    }

    fn render_sidebar_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = cx.tokens();
        let (bg, border, scrim) = (
            t.components.sidebar.background,
            t.components.sidebar.border,
            t.colors.surface.scrim,
        );
        div()
            .absolute()
            .inset_0()
            .child(
                // Click outside the panel to dismiss.
                div()
                    .id("sidebar-scrim")
                    .absolute()
                    .inset_0()
                    .bg(scrim)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_overlay = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("sidebar-overlay")
                    .occlude()
                    .absolute()
                    .top_0()
                    .left_0()
                    .bottom_0()
                    .w(px(self.layout.sidebar_width))
                    .bg(bg)
                    .border_r_1()
                    .border_color(border)
                    .shadow_lg()
                    .child(self.render_sidebar(window, cx)),
            )
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Leaving narrow mode puts the sidebar back in the split.
        if self.sidebar_overlay && !self.is_narrow(window) {
            self.sidebar_overlay = false;
        }
        let overlay = self.sidebar_overlay;
        let t = cx.tokens();
        let (bg, fg) = (t.colors.surface.app, t.colors.text.primary);
        let font = crate::theme::font(&t.typography.fonts.ui, cx);

        // No `window_border()` here: the kit's Root already draws the
        // client-side frame and shadow around the whole window.

        v_flex()
            .id("shell")
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_density))
            .on_action(cx.listener(Self::text_larger))
            .on_action(cx.listener(Self::text_smaller))
            .on_action(cx.listener(Self::text_reset))
            .on_action(cx.listener(Self::cycle_appearance))
            .size_full()
            .bg(bg)
            .text_color(fg)
            .font_family(font)
            .child(self.render_title_bar(window, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_panes(window, cx))
                    .when(overlay, |this| {
                        this.child(self.render_sidebar_overlay(window, cx))
                    }),
            )
            .child(self.render_status_bar(cx))
    }
}

fn folder_path(store: &MailStore, id: MailboxId) -> Vec<String> {
    let mut path = Vec::new();
    let mut current = Some(id);
    while let Some(id) = current {
        let mailbox = store.mailbox(id);
        path.push(mailbox.name.clone());
        current = mailbox.parent;
    }
    path.reverse();
    path
}

fn find_folder(store: &MailStore, path: &[String]) -> Option<MailboxId> {
    store
        .mailboxes()
        .iter()
        .find(|m| folder_path(store, m.id) == path)
        .map(|m| m.id)
}

/// An icon button on the band, in the band's colours.
fn band_button(id: &'static str, tb: &TitleBarTokens, radius: Pixels) -> Stateful<Div> {
    let hover = tb.control_hover;
    h_flex()
        .id(id)
        .flex_none()
        .h(px(32.))
        .min_w(px(32.))
        .justify_center()
        .rounded(radius)
        .text_color(tb.icon)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

/// 50013 → "50,013".
fn group_thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
