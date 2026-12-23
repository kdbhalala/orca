//! Source control's paused-operation row and conflicted-file rows.
use crate::right_sidebar::RightSidebarView;
use gpui::prelude::FluentBuilder;
use gpui::*;
use orca_git::source_control::Operation;
use orca_ui::OrcaTheme;

pub(crate) fn probe(_name: String) -> Option<AnyElement> {
    #[cfg(feature = "gate")]
    {
        Some(crate::gate_bounds::probe(_name))
    }
    #[cfg(not(feature = "gate"))]
    {
        None
    }
}

pub(crate) fn operation_label(op: Operation) -> &'static str {
    match op {
        Operation::Merge => "Merge",
        Operation::Rebase => "Rebase",
        Operation::CherryPick => "Cherry-pick",
        Operation::Revert => "Revert",
    }
}

fn button(id: String, label: impl Into<SharedString>, theme: &OrcaTheme) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.clone()))
        .relative()
        .children(probe(id))
        .cursor_pointer()
        .px(px(6.))
        .rounded(px(theme.radii().sm))
        .border_1()
        .border_color(theme.sidebar_border())
        .child(label.into())
}

impl RightSidebarView {
    pub(crate) fn render_operation(&self, theme: &OrcaTheme) -> Option<Div> {
        let op = self.source_control.operation?;
        let blocked = !self.source_control.conflicts.is_empty();
        let name = operation_label(op);
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .text_size(px(theme.fonts().xs2.px))
                .child(format!("{name} in progress"))
                .when(blocked, |row| {
                    row.child(
                        div()
                            .text_color(theme.muted_foreground())
                            .child("Resolve conflicts first"),
                    )
                })
                .when(!blocked, |row| {
                    row.child(
                        button("op-continue".into(), "Continue", theme)
                            .on_click(move |_, w, cx| Self::operate(op, false, w, cx)),
                    )
                })
                .child(
                    button(
                        "op-abort".into(),
                        format!("Abort {}", name.to_lowercase()),
                        theme,
                    )
                    .on_click(move |_, w, cx| Self::operate(op, true, w, cx)),
                ),
        )
    }

    fn operate(op: Operation, abort: bool, w: &mut Window, cx: &mut App) {
        if let Some(shell) = w.root::<crate::WorkbenchShell>().flatten() {
            cx.defer(move |cx| shell.update(cx, |s, cx| s.request_operation(op, abort, cx)))
        }
    }

    pub(crate) fn render_conflicts(
        &self,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let conflicts = &self.source_control.conflicts;
        if conflicts.is_empty() {
            return None;
        }
        let mut list = div().flex().flex_col().gap(px(4.)).child(
            div()
                .px(px(8.))
                .text_size(px(theme.fonts().xs2.px))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.git_modified())
                .child(format!("Conflicts ({})", conflicts.len())),
        );
        for conflict in conflicts {
            let path = conflict.path.clone();
            let mut choices = div().flex().flex_wrap().gap(px(4.));
            for &(label, delete) in conflict.resolutions() {
                let file = path.clone();
                let id = format!("{}-{path}", if delete { "delete" } else { "resolve" });
                choices = choices.child(button(id, label, theme).on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    if delete {
                        Self::keep_deletion(file.clone(), w, cx)
                    } else {
                        Self::stage(vec![file.clone()], w, cx)
                    }
                }));
            }
            let id = format!("conflict-{path}");
            list = list.child(
                div()
                    .id(SharedString::from(id.clone()))
                    .relative()
                    .children(probe(id))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(8.))
                    .text_size(px(theme.fonts().xs2.px))
                    .child(div().truncate().child(path.clone()))
                    .child(
                        div()
                            .text_color(theme.muted_foreground())
                            .child(conflict.kind),
                    )
                    .child(choices)
                    .on_click(cx.listener(move |s, _, w, cx| s.open_conflict(&path, w, cx))),
            );
        }
        Some(list)
    }

    fn keep_deletion(path: String, w: &mut Window, cx: &mut App) {
        if let Some(shell) = w.root::<crate::WorkbenchShell>().flatten() {
            cx.defer(move |cx| shell.update(cx, |s, cx| s.keep_deletion(path, cx)))
        }
    }
}
