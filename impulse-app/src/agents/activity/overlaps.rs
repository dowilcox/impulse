//! Which files of a workspace are changed in others too, in a dialog: each
//! opens, and a pair can be checked for conflicts or moved to a new task.

use std::collections::HashMap;
use std::path::Path;

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    div, prelude::*, px, AnyElement, Context, FontWeight, ScrollHandle, WeakEntity, Window,
};
use impulse_kit::chrome::{metrics, ChromePalette};
use impulse_kit::git::task_overlap::Pair;
use impulse_kit::git::task_registry;

use crate::tasks;
use crate::workbench::chrome::{chrome_button, hsla, icon, ButtonKind};
use crate::workbench::Workbench;

impl Workbench {
    /// The files of workspace `id` that others change too.
    pub(crate) fn show_overlaps(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspaces.iter().find(|w| w.id == id) else {
            return;
        };
        if workspace.task.overlaps.is_empty() {
            return;
        }
        let path = task_registry::canonical(&workspace.root.to_string_lossy());
        let main = task_registry::canonical(&tasks::main_checkout_root(&path));
        let pairs = workspace.task.overlaps.clone();
        let (palette, workbench) = (self.palette.clone(), cx.entity().downgrade());
        let view = cx.new(|_| OverlapDialog {
            palette,
            workbench,
            workspace_id: id,
            path,
            main,
            pairs,
            conflicts: HashMap::new(),
            scroll: ScrollHandle::new(),
        });
        crate::ui::overlays::open_dialog(window, cx, move |dialog, _, _| {
            dialog
                .w(px(420.))
                .title("Changed in more than one workspace")
                .child(view.clone())
        });
    }
}

struct OverlapDialog {
    palette: ChromePalette,
    workbench: WeakEntity<Workbench>,
    workspace_id: u64,
    path: String,
    main: String,
    pairs: Vec<Pair>,
    conflicts: HashMap<String, Option<Vec<String>>>,
    scroll: ScrollHandle,
}

impl OverlapDialog {
    fn check(&mut self, pair: Pair, window: &mut Window, cx: &mut Context<Self>) {
        let key = pair.key();
        if matches!(self.conflicts.get(&key), Some(None)) {
            return;
        }
        self.conflicts.insert(key.clone(), None);
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { tasks::conflicts(&pair).unwrap_or_default() });
        cx.spawn_in(window, async move |list, cx| {
            let found = work.await;
            let _ = list.update(cx, |list, cx| {
                list.conflicts.insert(key, Some(found));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for OverlapDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette.clone();
        let mut column = div()
            .id("activity-overlaps")
            .flex()
            .flex_col()
            .gap(px(14.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);

        for (n, pair) in self.pairs.clone().into_iter().enumerate() {
            let other = pair.other(&self.path).clone();
            let found = self.conflicts.get(&pair.key()).cloned();
            let mut files = div().flex().flex_col().gap(px(2.));
            for (f, file) in pair.files.iter().take(20).enumerate() {
                let conflicting = found
                    .as_ref()
                    .and_then(|res| res.as_ref())
                    .is_some_and(|c| c.contains(file));
                let target = Path::new(&self.path).join(file);
                let (workbench, id) = (self.workbench.clone(), self.workspace_id);
                files = files.child(
                    div()
                        .id(("act-overlap-file", n * 100 + f))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let target = target.clone();
                            let _ = workbench.update(cx, |w, cx| {
                                if let Some(index) = w.workspaces.iter().position(|ws| ws.id == id)
                                {
                                    w.activate_workspace(index, window, cx);
                                }
                                w.open_file(&target, window, cx);
                            });
                        })
                        .when(conflicting, |d| {
                            d.child(icon("triangle-alert", 10., p.danger))
                        })
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(hsla(if conflicting {
                                    p.danger
                                } else {
                                    p.text_secondary
                                }))
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(file.clone()),
                        ),
                );
            }
            if pair.files.len() > 20 {
                files = files.child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(p.text_tertiary))
                        .child(format!("…and {} more", pair.files.len() - 20)),
                );
            }

            let status: AnyElement = match found {
                None => chrome_button(
                    ("act-overlap-check", n),
                    "Check for Conflicts",
                    None,
                    ButtonKind::Secondary,
                    false,
                    &p,
                )
                .on_click(
                    cx.listener(move |list, _, window, cx| list.check(pair.clone(), window, cx)),
                )
                .into_any_element(),
                Some(None) => div()
                    .text_size(px(11.))
                    .text_color(hsla(p.text_tertiary))
                    .child("Checking…")
                    .into_any_element(),
                Some(Some(files)) => div()
                    .text_size(px(11.))
                    .text_color(hsla(if files.is_empty() {
                        p.success
                    } else {
                        p.danger
                    }))
                    .child(if files.is_empty() {
                        "These would merge without conflicts.".to_string()
                    } else {
                        format!("{} would conflict.", files.len())
                    })
                    .into_any_element(),
            };

            let offers_move = other.path == self.main || self.path == self.main;
            let (workbench, id) = (self.workbench.clone(), self.workspace_id);
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Also changed in {}", other.name)),
                    )
                    .child(files)
                    .child(div().flex().items_center().gap(px(8.)).child(status).when(
                        offers_move,
                        |d| {
                            d.child(
                                chrome_button(
                                    ("act-overlap-move", n),
                                    "Move to New Task…",
                                    None,
                                    ButtonKind::Ghost,
                                    false,
                                    &p,
                                )
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = workbench.update(cx, |w, cx| {
                                        let index = w.workspaces.iter().position(|ws| ws.id == id);
                                        w.present_new_task(index, true, window, cx);
                                    });
                                }),
                            )
                        },
                    )),
            );
        }

        div()
            .relative()
            .text_color(hsla(p.text))
            .rounded(px(metrics::RADIUS))
            .child(column)
            .vertical_scrollbar(&self.scroll)
    }
}
