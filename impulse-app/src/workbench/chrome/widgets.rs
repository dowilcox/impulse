use super::*;

/// A titlebar or sidebar tab being dragged to a new place.
#[derive(Clone)]
pub(crate) struct DraggedTab {
    pub(super) ws: usize,
    pub(super) index: usize,
    pub(super) id: u64,
    pub(super) pinned: bool,
    pub(super) title: String,
}

pub(super) enum TabPreviewIcon {
    File(String),
    Svg(&'static str),
}

/// Lifted tab preview mirroring a real tab card (icon, title, raised surface,
/// accent border, drop shadow).
pub(crate) struct TabDragPreview {
    pub(super) icon: TabPreviewIcon,
    pub(super) title: String,
    pub(super) pinned: bool,
    pub(super) panes: usize,
    pub(super) zoomed: bool,
    pub(super) dirty: bool,
    pub(super) palette: impulse_kit::chrome::ChromePalette,
}

pub(super) fn spawn_tab_drag_preview(
    workbench: &gpui_kit::WeakEntity<Workbench>,
    dragged: &DraggedTab,
    cx: &mut gpui_kit::App,
) -> gpui_kit::Entity<TabDragPreview> {
    DRAGGING_TAB_ID.with(|c| c.set(Some(dragged.id)));
    let preview = workbench
        .upgrade()
        .map(|w| {
            let w = w.read(cx);
            let palette = w.palette.clone();
            if let Some(tab) = w
                .workspaces
                .get(dragged.ws)
                .and_then(|ws| ws.tabs.iter().find(|t| t.id == dragged.id))
            {
                let surface = tab.focused_surface();
                let preview_icon = if let Some(path) = surface.file_icon(cx) {
                    TabPreviewIcon::File(path)
                } else if let Some(terminal) = surface.terminal() {
                    let t = terminal.read(cx);
                    if t.agent.agent.is_some() {
                        TabPreviewIcon::Svg("bot")
                    } else if t.takes_grid() {
                        TabPreviewIcon::Svg("square-terminal")
                    } else {
                        TabPreviewIcon::Svg("terminal")
                    }
                } else {
                    TabPreviewIcon::Svg(surface.icon())
                };
                TabDragPreview {
                    icon: preview_icon,
                    title: surface_tab_title(surface, cx),
                    pinned: tab.pinned,
                    panes: tab.panes.len(),
                    zoomed: tab.zoomed.is_some(),
                    dirty: tab.panes.values().any(|s| s.is_dirty(cx)),
                    palette,
                }
            } else {
                TabDragPreview {
                    icon: TabPreviewIcon::Svg("terminal"),
                    title: dragged.title.clone(),
                    pinned: dragged.pinned,
                    panes: 1,
                    zoomed: false,
                    dirty: false,
                    palette,
                }
            }
        })
        .unwrap_or_else(|| TabDragPreview {
            icon: TabPreviewIcon::Svg("terminal"),
            title: dragged.title.clone(),
            pinned: dragged.pinned,
            panes: 1,
            zoomed: false,
            dirty: false,
            palette: crate::ui::alert::palette(cx),
        });
    cx.new(|_| preview)
}

impl gpui_kit::Render for TabDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let leading_icon = match &self.icon {
            TabPreviewIcon::File(path) => gpui_kit::img(path.clone())
                .size(px(metrics::ICON + 1.))
                .flex_none()
                .into_any_element(),
            TabPreviewIcon::Svg(name) => icon(name, metrics::ICON, p.text).into_any_element(),
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(metrics::TAB_HEIGHT))
            .px(px(9.))
            .rounded(px(metrics::RADIUS))
            .bg(hsla(p.raised))
            .border_1()
            .border_color(hsla(p.accent.opacity(0.65)))
            .shadow_lg()
            .opacity(0.94)
            .font_family(crate::workbench::UI_FONT)
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(p.text))
            .child(leading_icon)
            .child(
                div()
                    .max_w(px(195.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .child(self.title.clone()),
            )
            .when(self.panes > 1, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(2.))
                        .child(icon(
                            if self.zoomed {
                                "maximize-2"
                            } else {
                                "columns-2"
                            },
                            10.,
                            p.text_tertiary,
                        ))
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(10.))
                                .text_color(hsla(p.text_tertiary))
                                .child(self.panes.to_string()),
                        ),
                )
            })
            .when(self.dirty, |d| {
                d.child(crate::agents::views::status_dot(6., p.text_secondary))
            })
            .when(self.pinned && !self.dirty, |d| {
                d.child(icon("pin", 10., p.text_tertiary))
            })
    }
}

/// The kinds of Swift's `ChromeButton`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

/// Swift's `ChromeButton`: 22 high, 11.5 medium, the kind's colors; the
/// caller adds its click when it isn't `disabled`.
pub(crate) fn chrome_button(
    id: impl Into<gpui_kit::ElementId>,
    title: impl Into<gpui_kit::SharedString>,
    icon_name: Option<&str>,
    kind: ButtonKind,
    disabled: bool,
    p: &impulse_kit::chrome::ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let title: gpui_kit::SharedString = title.into();
    let (fg, bg, hover, bordered) = match (kind, disabled) {
        // A disabled primary button fades to a muted raised surface with
        // tertiary text rather than applying low opacity to `text_on_accent`
        // over `accent` (which crushes contrast on dark themes with light
        // accents such as Dracula and Nord).
        (ButtonKind::Primary, true) => (p.text_tertiary, Some(p.raised), p.raised, true),
        (ButtonKind::Primary, false) => (
            p.text_on_accent,
            Some(p.accent),
            p.accent.opacity(0.88),
            false,
        ),
        (ButtonKind::Secondary, _) => (p.text, Some(p.raised), p.raised.opacity(0.9), true),
        (ButtonKind::Ghost, _) => (p.text, None, p.hover, false),
        (ButtonKind::Danger, _) => (p.danger, None, p.hover, false),
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .px(px(9.))
        .h(px(22.))
        .rounded(px(metrics::RADIUS - 1.))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(fg))
        .when_some(bg, |d, bg| d.bg(hsla(bg)))
        .when(bordered, |d| {
            d.border_1().border_color(hsla(if disabled {
                p.hairline
            } else {
                p.hairline_strong
            }))
        })
        .when(disabled && kind != ButtonKind::Primary, |d| d.opacity(0.45))
        .when(!disabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(hsla(hover)))
        })
        .children(icon_name.map(|name| icon(name, metrics::ICON_SMALL, fg)))
        .role(gpui_kit::Role::Button)
        .aria_label(title.clone())
        .child(div().whitespace_nowrap().child(title))
}

/// The sidebar drawer's width limits while dragging its right edge.
pub(super) const SIDEBAR_WIDTHS: std::ops::RangeInclusive<f32> = 180.0..=520.0;
/// Swift's `DockDivider.hitThickness`.
pub(super) const DIVIDER_GRIP: f32 = 7.;

impl Workbench {
    /// Width of the dedicated drawer beside the Activity Rail.
    pub(crate) fn drawer_width(&self) -> f32 {
        let width = self
            .sidebar_drag
            .map(|d| d.width)
            .unwrap_or(self.sidebar_px);
        width.clamp(*SIDEBAR_WIDTHS.start(), *SIDEBAR_WIDTHS.end())
    }

    /// Total width of the left sidebar (40px Activity Rail + Dedicated Drawer).
    pub(crate) fn sidebar_width(&self, _: &gpui_kit::App) -> f32 {
        metrics::ACTIVITY_RAIL_WIDTH + self.drawer_width()
    }

    /// The sidebar's edge (Swift's `DockDivider`): drag to resize, double-
    /// click for the default width; the accent line while hovered or
    /// dragged. Over the content's edge too, so it's drawn last.
    pub(super) fn sidebar_divider(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette;
        let dragging = self.sidebar_drag.is_some();
        let line = |d: gpui_kit::Div| {
            d.absolute()
                .top_0()
                .bottom_0()
                .left(px(DIVIDER_GRIP / 2. - 1.))
                .w(px(2.))
                .bg(hsla(p.accent.opacity(0.8)))
        };
        gpui_kit::deferred(
            div()
                .id("sidebar-divider")
                .group("sidebar-divider")
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(-DIVIDER_GRIP / 2. - 0.5))
                .w(px(DIVIDER_GRIP))
                .cursor_col_resize()
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(|w, event: &gpui_kit::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if event.click_count == 2 {
                            w.sidebar_drag = None;
                            w.sidebar_px = metrics::LEFT_DOCK_DEFAULT_WIDTH;
                            cx.notify();
                            return;
                        }
                        let width = w.drawer_width();
                        w.sidebar_drag = Some(SidebarDrag {
                            width,
                            start_width: width,
                            start_x: f32::from(event.position.x),
                        });
                        cx.notify();
                    }),
                )
                .child(line(div()).when(!dragging, |d| {
                    d.invisible()
                        .group_hover("sidebar-divider", |s| s.visible())
                })),
        )
        .with_priority(1)
    }

    /// The pointer moved while the sidebar's edge is held.
    pub(crate) fn drag_sidebar(
        &mut self,
        event: &gpui_kit::MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return false;
        };
        if event.pressed_button != Some(gpui_kit::MouseButton::Left) {
            return self.end_sidebar_drag(cx);
        }
        drag.width = (drag.start_width + f32::from(event.position.x) - drag.start_x)
            .clamp(*SIDEBAR_WIDTHS.start(), *SIDEBAR_WIDTHS.end());
        cx.notify();
        true
    }

    /// Let go of the sidebar's edge: its width is this window's.
    pub(crate) fn end_sidebar_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.sidebar_drag.take() else {
            return false;
        };
        self.sidebar_px = drag.width.round();
        cx.notify();
        true
    }
}

/// The sidebar's edge being dragged.
#[derive(Clone, Copy)]
pub(crate) struct SidebarDrag {
    pub(super) width: f32,
    pub(super) start_width: f32,
    pub(super) start_x: f32,
}

/// Swift's `ChromeIconButton`: a 24-point square, the icon in the
/// secondary text color, the hover tint and `help` as its tooltip; the
/// caller adds its click.
pub(crate) fn chrome_icon_button(
    id: impl Into<gpui_kit::ElementId>,
    icon_name: &str,
    help: impl Into<gpui_kit::SharedString>,
    p: &impulse_kit::chrome::ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    icon_button(id, icon_name, help, 24., metrics::ICON, false, p)
}

/// `ChromeIconButton` with its size, icon size and `isActive`: while
/// active it's filled with `pressed` and the icon takes the text color.
pub(crate) fn icon_button(
    id: impl Into<gpui_kit::ElementId>,
    icon_name: &str,
    help: impl Into<gpui_kit::SharedString>,
    size: f32,
    icon_size: f32,
    active: bool,
    p: &impulse_kit::chrome::ChromePalette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let help = help.into();
    div()
        .id(id)
        .cursor_pointer()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(metrics::RADIUS_SMALL + 1.))
        .when(active, |d| d.bg(hsla(p.pressed)))
        .when(!active, |d| d.hover(|s| s.bg(hsla(p.hover))))
        .role(gpui_kit::Role::Button)
        .aria_label(help.clone())
        .tooltip(tooltip(help))
        .child(icon(
            icon_name,
            icon_size,
            if active { p.text } else { p.text_secondary },
        ))
}

/// The banner under the titlebar while settings.json doesn't load (Swift's
/// `WorkbenchBanner`), until it loads again or is dismissed.
impl Workbench {
    pub(crate) fn settings_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (serial, warning) = SettingsStore::warning(cx)?;
        if self.dismissed_settings_warning == Some(serial) {
            return None;
        }
        let p = &self.palette;
        let mut detail = if warning.using_defaults {
            "Using the default settings; changes aren't saved until the file is fixed.".to_string()
        } else {
            "Keeping the settings Impulse already had; changes aren't saved until the file is fixed."
                .to_string()
        };
        if let Some(backup) = &warning.backup_path {
            detail.push_str(&format!(
                " A copy of the broken file is at {}.",
                abbreviate_home(&backup.to_string_lossy())
            ));
        }
        let message: gpui_kit::SharedString = warning.message.clone().into();
        Some(
            div()
                .id("settings-banner")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(8.))
                .bg(hsla(p.window))
                .child(
                    // The tint over the window's color, as SwiftUI lays it.
                    div()
                        .absolute()
                        .inset_0()
                        .bg(hsla(p.warning.opacity(0.12)))
                        .border_b_1()
                        .border_color(hsla(p.hairline)),
                )
                .relative()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(message.clone()).build(window, cx)
                })
                .child(icon("triangle-alert", 14., p.warning))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(p.text))
                                .child("Settings file could not be loaded"),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(hsla(p.text_secondary))
                                .line_clamp(2)
                                .child(detail),
                        ),
                )
                .child(
                    chrome_button(
                        "settings-banner-open",
                        "Open Settings File",
                        Some("external-link"),
                        ButtonKind::Secondary,
                        false,
                        p,
                    )
                    .on_click(cx.listener(|w, _, window, cx| {
                        w.run_command("open_settings_json", window, cx)
                    })),
                )
                .child(
                    chrome_icon_button("settings-banner-dismiss", "x", "Dismiss", p).on_click(
                        cx.listener(move |w, _, _, cx| {
                            w.dismissed_settings_warning = Some(serial);
                            cx.notify();
                        }),
                    ),
                ),
        )
    }
}

/// SwiftUI's `.checkbox` toggle (an `NSButton` checkbox): a 16-point box,
/// rounded 4, in the system blue with a white check when on (the sheets
/// don't tint it), its label (12, or as `label_style` says) 6.5 after.
/// `small` is the 12-point control. The builder names are GPUI Kit's
/// `Checkbox`'s.
#[derive(IntoElement)]
pub(crate) struct ChromeCheckbox {
    pub(super) id: gpui_kit::ElementId,
    pub(super) label: Option<gpui_kit::SharedString>,
    pub(super) checked: bool,
    pub(super) disabled: bool,
    pub(super) small: bool,
    pub(super) label_size: f32,
    pub(super) label_color: Option<KitRgba>,
    pub(super) mono: bool,
    pub(super) on_change: Option<CheckboxHandler>,
}

/// What a checkbox click asks for, told to its owner.
pub(super) type CheckboxHandler = Rc<dyn Fn(&bool, &mut Window, &mut gpui_kit::App)>;

impl ChromeCheckbox {
    pub(crate) fn new(id: impl Into<gpui_kit::ElementId>) -> Self {
        ChromeCheckbox {
            id: id.into(),
            label: None,
            checked: false,
            disabled: false,
            small: false,
            label_size: 12.,
            label_color: None,
            mono: false,
            on_change: None,
        }
    }

    /// The label's size and color (it inherits the color otherwise).
    pub(crate) fn label_style(mut self, size: f32, color: KitRgba) -> Self {
        self.label_size = size;
        self.label_color = Some(color);
        self
    }

    /// The label in the monospaced font (a path).
    pub(crate) fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    pub(crate) fn label(mut self, label: impl Into<gpui_kit::SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub(crate) fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// Hears the value a click asks for.
    pub(crate) fn on_change(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut gpui_kit::App) + 'static,
    ) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }

    pub(crate) fn on_click(
        self,
        handler: impl Fn(&bool, &mut Window, &mut gpui_kit::App) + 'static,
    ) -> Self {
        self.on_change(handler)
    }
}

impl RenderOnce for ChromeCheckbox {
    fn render(self, _: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        // The theme's colors, as the alerts' checkboxes.
        let p = crate::ui::alert::palette(cx);
        let (size, radius, gap, mark) = if self.small {
            (12., 3., 5., 9.)
        } else {
            (16., 4., 6.5, 12.)
        };
        let checked = self.checked;
        let handler = self.on_change.filter(|_| !self.disabled);
        div()
            .id(self.id)
            .flex()
            .items_start()
            .gap(px(gap))
            .when(self.disabled, |d| d.opacity(0.5))
            .when_some(handler, |d, handler| {
                d.on_click(move |_, window, cx| handler(&!checked, window, cx))
            })
            .child(
                div()
                    .flex_none()
                    .size(px(size))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(radius))
                    .bg(hsla(if checked { p.accent } else { p.raised }))
                    .when(!checked, |d| {
                        d.border_1().border_color(hsla(p.hairline_strong))
                    })
                    .when(checked, |d| d.child(icon("check", mark, p.text_on_accent))),
            )
            .children(self.label.map(|label| {
                div()
                    .min_w_0()
                    .text_size(px(self.label_size))
                    .when_some(self.label_color, |d, c| d.text_color(hsla(c)))
                    .when(self.mono, |d| d.font_family("JetBrains Mono"))
                    .child(label)
            }))
    }
}

/// The active tab and its strip as last drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TabSeen {
    pub(super) id: u64,
    pub(super) strip: (f32, f32),
    pub(super) tab: (f32, f32),
    pub(super) in_view: bool,
}

/// How far to scroll the strip (left and right edges, as the tab's are when
/// it isn't scrolled) to show all of the active tab, if it isn't already and
/// has moved or changed size since it was.
pub(super) fn keep_in_view(
    seen: Option<TabSeen>,
    id: u64,
    strip: (f32, f32),
    tab: (f32, f32),
    offset: f32,
) -> (TabSeen, Option<f32>) {
    let now = |in_view| TabSeen {
        id,
        strip,
        tab,
        in_view,
    };
    // The tab's start, where there's no room for all of it.
    let to = if tab.0 + offset < strip.0 || tab.1 - tab.0 > strip.1 - strip.0 {
        strip.0 - tab.0
    } else {
        offset.min(strip.1 - tab.1)
    };
    // Less than a point is rounding.
    if (to - offset).abs() < 1. {
        return (now(true), None);
    }
    let scrolled_away = seen.is_some_and(|seen| {
        seen.id == id && (!seen.in_view || (seen.strip, seen.tab) == (strip, tab))
    });
    if scrolled_away {
        (now(false), None)
    } else {
        (now(true), Some(to))
    }
}
