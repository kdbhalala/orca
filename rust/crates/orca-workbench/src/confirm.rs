//! Confirmation dialogs for closing a busy terminal tab and removing a worktree/folder.

use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use orca_git::review::{MergeMethod, Review};
use orca_ui::OrcaTheme;
use orca_ui::primitives::{Button, ButtonVariant, Dialog as Surface};

use crate::catalog::{self, WorktreeRemovalCheck};
use crate::data_source::WorkspaceRecord;
use crate::scripts::{self, flow::Archived};
use crate::workbench::WorkbenchShell;
use crate::workspace_tabs::PendingCloseTab;

#[cfg(feature = "gate")]
fn clear_confirm_probes() {
    for id in [
        "confirm-accept",
        "confirm-force",
        "confirm-anyway",
        "confirm-cancel",
    ] {
        crate::gate_bounds::remove(id);
    }
}

pub enum ConfirmDialog {
    Abort(
        crate::review::Target,
        orca_git::source_control::Operation,
        String,
        gpui::FocusHandle,
    ),
    Stage(
        crate::review::Target,
        Vec<(String, Vec<u8>)>,
        gpui::FocusHandle,
    ),
    CloseTab(PendingCloseTab),
    MergeReview(Box<Review>, MergeMethod, Vec<String>),
    RemoveWorkspace {
        record: WorkspaceRecord,
        check: Option<WorktreeRemovalCheck>,
        unsaved_count: usize,
        busy: bool,
        error: Option<String>,
    },
}

/// Single decision gate for whether a workspace removal may proceed.
/// Refuses pending/failed checks, main/locked worktrees, and dirty git or unsaved editors without `force`.
#[must_use]
pub fn removal_allowed(
    check: Option<&WorktreeRemovalCheck>,
    unsaved_count: usize,
    force: bool,
) -> bool {
    let Some(resolved) = check else {
        return false;
    };
    if matches!(
        resolved,
        WorktreeRemovalCheck::MainWorktree | WorktreeRemovalCheck::Locked
    ) {
        return false;
    }
    if !force && (matches!(resolved, WorktreeRemovalCheck::Dirty { .. }) || unsaved_count > 0) {
        return false;
    }
    true
}

impl WorkbenchShell {
    pub fn prompt_close_tab(&mut self, pending: PendingCloseTab, cx: &mut Context<Self>) {
        self.confirm = Some(ConfirmDialog::CloseTab(pending));
        cx.notify();
    }

    pub fn prompt_merge(
        &mut self,
        review: Review,
        method: MergeMethod,
        warnings: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "gate")]
        clear_confirm_probes();
        self.confirm = Some(ConfirmDialog::MergeReview(
            Box::new(review),
            method,
            warnings,
        ));
        cx.notify();
    }

    pub fn prompt_remove_workspace(&mut self, ws_id: SharedString, cx: &mut Context<Self>) {
        let Some(record) = self
            .sidebar_model
            .read(cx)
            .row_entity(ws_id.as_ref())
            .map(|e| e.read(cx).record.clone())
        else {
            return;
        };
        #[cfg(feature = "gate")]
        clear_confirm_probes();
        let unsaved_count = self
            .tab_groups
            .read(cx)
            .dirty_editor_count(ws_id.as_ref(), cx);
        self.scripts.archive_failed = None;
        let ws_for_check = record.clone();
        self.confirm = Some(ConfirmDialog::RemoveWorkspace {
            record,
            check: None,
            unsaved_count,
            busy: false,
            error: None,
        });
        cx.notify();
        let job = cx.background_spawn(async move { catalog::check_removal(&ws_for_check) });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |shell, cx| {
                if let Some(ConfirmDialog::RemoveWorkspace {
                    record,
                    check,
                    error,
                    ..
                }) = shell.confirm.as_mut()
                    && record.id == ws_id
                {
                    match result {
                        Ok(status) => *check = Some(status),
                        Err(e) => *error = Some(e),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn confirm_remove_workspace(
        &mut self,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws_id = match self.confirm.as_ref() {
            Some(ConfirmDialog::RemoveWorkspace { record, .. }) => record.id.clone(),
            _ => return,
        };
        let live_unsaved = self
            .tab_groups
            .read(cx)
            .dirty_editor_count(ws_id.as_ref(), cx);
        let Some(ConfirmDialog::RemoveWorkspace {
            record,
            check,
            unsaved_count,
            busy,
            ..
        }) = self.confirm.as_mut()
        else {
            return;
        };
        *unsaved_count = live_unsaved;
        if *busy {
            return;
        }
        if !removal_allowed(check.as_ref(), live_unsaved, force) {
            return;
        }
        *busy = true;
        let ws = record.clone();
        let root = self.catalog_path.clone();
        // "Delete anyway" skips the script that just failed.
        let skip_archive = self.scripts.archive_failed.take().is_some();
        // Keep tabs and terminals alive until catalog::remove succeeds!
        cx.spawn_in(window, async move |weak, cx| {
            let result = match root {
                Ok(root) => {
                    let archived = if skip_archive {
                        Archived::Proceed
                    } else {
                        scripts::flow::archive(&weak, cx, root.clone(), ws.clone()).await
                    };
                    match archived {
                        Archived::Proceed => {
                            cx.background_executor()
                                .spawn(async move { catalog::remove(&root, &ws, force) })
                                .await
                        }
                        Archived::Failed(reason) => {
                            let _ = weak.update(cx, |shell, _| {
                                shell.scripts.archive_failed = Some(force);
                            });
                            Err(reason)
                        }
                        Archived::Abandon => {
                            let _ = weak.update(cx, |shell, cx| {
                                #[cfg(feature = "gate")]
                                clear_confirm_probes();
                                shell.confirm = None;
                                cx.notify();
                            });
                            return;
                        }
                    }
                }
                Err(e) => Err(e),
            };
            let _ = cx.update(|w, cx| {
                let _ = weak.update(cx, |shell, cx| {
                    let ws_id = match shell.confirm.as_ref() {
                        Some(ConfirmDialog::RemoveWorkspace { record, .. }) => record.id.clone(),
                        _ => return,
                    };
                    match result {
                        Ok(()) => {
                            shell
                                .tab_groups
                                .update(cx, |tabs, cx| tabs.remove_workspace_state(&ws_id, cx));
                            let next = shell
                                .sidebar_model
                                .update(cx, |m, cx| m.remove_workspace(&ws_id, cx));
                            #[cfg(feature = "gate")]
                            clear_confirm_probes();
                            shell.confirm = None;
                            if let Some(next_id) = next {
                                (shell.select)(next_id, w, cx);
                            }
                        }
                        Err(e) => {
                            if let Some(ConfirmDialog::RemoveWorkspace { busy, error, .. }) =
                                shell.confirm.as_mut()
                            {
                                *busy = false;
                                *error = Some(e);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn confirm_overlay(
        &self,
        t: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.confirm.as_ref()?;
        let cancel = {
            let el = div().id("confirm-cancel");
            let el = if let ConfirmDialog::Stage(_, _, focus)
            | ConfirmDialog::Abort(_, _, _, focus) = dialog
            {
                el.track_focus(focus).on_key_down(cx.listener(
                    |s, e: &gpui::KeyDownEvent, _, cx| {
                        if matches!(e.keystroke.key.as_str(), "enter" | "escape") {
                            s.confirm = None;
                            cx.stop_propagation();
                            cx.notify()
                        }
                    },
                ))
            } else {
                el
            };
            let el = el
                .relative()
                .child(
                    Button::new("confirm-cancel-btn", "Cancel")
                        .variant(ButtonVariant::Ghost)
                        .build(t),
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    let busy = matches!(
                        s.confirm.as_ref(),
                        Some(ConfirmDialog::RemoveWorkspace { busy: true, .. })
                    );
                    if !busy {
                        #[cfg(feature = "gate")]
                        clear_confirm_probes();
                        s.confirm = None;
                        cx.notify();
                    } else {
                        s.cancel_archive();
                    }
                }));
            #[cfg(feature = "gate")]
            let el = el.child(crate::gate_bounds::probe("confirm-cancel"));
            el
        };

        let (title, body, primary_btn) = match dialog {
            ConfirmDialog::Abort(_, op, _, _) => {
                let name = crate::source_conflicts::operation_label(*op).to_lowercase();
                let title = format!("Abort {name}?");
                let body = div()
                    .child(format!(
                        "This cancels the {name} in progress and can discard conflict \
                         resolutions made during this {name}."
                    ))
                    .into_any_element();
                let el = div()
                    .id("confirm-accept")
                    .relative()
                    .children(crate::source_conflicts::probe("confirm-abort".into()))
                    .child(
                        Button::new("confirm-accept-btn", format!("Abort {name}"))
                            .variant(ButtonVariant::Destructive)
                            .build(t),
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(ConfirmDialog::Abort(target, op, head, _)) = s.confirm.take() {
                            s.abort_confirmed(target, op, head, cx);
                            cx.notify()
                        }
                    }));
                (title, body, Some(el))
            }
            ConfirmDialog::Stage(_, marked, _) => {
                let title = "Stage unresolved conflicts?".to_owned();
                let body = div()
                    .child(match marked.len() {
                        1 => "1 file still contains conflict markers. Staging marks it as resolved."
                            .to_owned(),
                        n => format!(
                            "{n} files still contain conflict markers. Staging marks them as resolved."
                        ),
                    })
                    .into_any_element();
                let el = div()
                    .id("confirm-accept")
                    .child(
                        Button::new("confirm-accept-btn", "Stage anyway")
                            .variant(ButtonVariant::Destructive)
                            .build(t),
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(ConfirmDialog::Stage(target, marked, _)) = s.confirm.take() {
                            s.stage_checked(target, marked, cx);
                            cx.notify()
                        }
                    }));
                (title, body, Some(el))
            }
            ConfirmDialog::MergeReview(review, method, warnings) => {
                let title = format!("{} {}?", method.label(), review.label());
                let body = div()
                    .text_size(px(t.styleguide.subtext_font_px))
                    .text_color(t.muted_foreground())
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(format!(
                        "\"{}\" will be merged into {}. This cannot be undone.",
                        review.title, review.base
                    ))
                    .children(
                        warnings
                            .iter()
                            .map(|line| div().text_color(t.foreground()).child(line.clone())),
                    )
                    .into_any_element();
                let (review, method, warnings) = (review.clone(), *method, warnings.clone());
                let el = div()
                    .id("confirm-accept")
                    .relative()
                    .child(
                        Button::new("confirm-accept-btn", "Merge")
                            .variant(ButtonVariant::Destructive)
                            .build(t),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        #[cfg(feature = "gate")]
                        clear_confirm_probes();
                        s.confirm = None;
                        s.checks.update(cx, |panel, cx| {
                            panel.merge((*review).clone(), method, &warnings, cx);
                        });
                        cx.notify();
                    }));
                #[cfg(feature = "gate")]
                let el = el.child(crate::gate_bounds::probe("confirm-accept"));
                (title, body, Some(el))
            }
            ConfirmDialog::CloseTab(pending) => {
                let title = if pending.chat {
                    "Stop Claude in this chat?".to_owned()
                } else if let Some(agent) = &pending.agent_name {
                    format!("Stop {agent}?")
                } else {
                    "Stop the running command?".to_owned()
                };
                let label = if pending.chat || pending.agent_name.is_some() {
                    "Stop"
                } else {
                    "Stop and close"
                };
                let body = div()
                    .text_size(px(t.styleguide.subtext_font_px))
                    .text_color(t.muted_foreground())
                    .child(if pending.chat {
                        format!("\"{}\" stays in Earlier chats.", pending.title)
                    } else {
                        format!(
                            "Closing \"{}\" will end its running process.",
                            pending.title
                        )
                    })
                    .into_any_element();
                let (gid, tid) = (pending.group_id, pending.tab_id);
                let action = {
                    let el = div()
                        .id("confirm-accept")
                        .relative()
                        .child(
                            Button::new("confirm-accept-btn", label)
                                .variant(ButtonVariant::Destructive)
                                .build(t),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            #[cfg(feature = "gate")]
                            clear_confirm_probes();
                            s.confirm = None;
                            s.tab_groups.update(cx, |tabs, cx| {
                                tabs.force_close_tab(gid, tid, cx);
                                tabs.focus_active_terminal(w, cx);
                            });
                            cx.notify();
                        }));
                    #[cfg(feature = "gate")]
                    let el = el.child(crate::gate_bounds::probe("confirm-accept"));
                    el
                };
                (title, body, Some(action))
            }
            ConfirmDialog::RemoveWorkspace {
                record,
                check,
                unsaved_count,
                busy,
                error,
            } => {
                let is_folder = record.kind.is_folder();
                let title = if is_folder {
                    format!("Remove folder \"{}\"?", record.name)
                } else {
                    format!("Remove worktree \"{}\"?", record.name)
                };
                let mut col = div().flex().flex_col().gap(px(6.0));
                let has_unsaved = *unsaved_count > 0;
                let (mut msg, mut is_warn, mut can_remove, mut can_force) = match check {
                    None => (
                        "Checking for uncommitted changes…".to_owned(),
                        false,
                        false,
                        false,
                    ),
                    Some(WorktreeRemovalCheck::Folder) => (
                        "Files on disk will not be deleted.".to_owned(),
                        false,
                        true,
                        false,
                    ),
                    Some(WorktreeRemovalCheck::Remote) => (
                        "Remote files will not be deleted.".to_owned(),
                        false,
                        true,
                        false,
                    ),
                    Some(WorktreeRemovalCheck::Missing) => (
                        "Directory is already missing. Remove from sidebar?".to_owned(),
                        false,
                        true,
                        false,
                    ),
                    Some(WorktreeRemovalCheck::MainWorktree) => (
                        "Cannot remove the main worktree of a repository.".to_owned(),
                        true,
                        false,
                        false,
                    ),
                    Some(WorktreeRemovalCheck::Locked) => (
                        "This worktree is locked. Unlock it before removing.".to_owned(),
                        true,
                        false,
                        false,
                    ),
                    Some(WorktreeRemovalCheck::Clean) => {
                        ("No uncommitted changes.".to_owned(), false, true, false)
                    }
                    Some(WorktreeRemovalCheck::Dirty { count }) => (
                        if *count == 1 {
                            "1 uncommitted change will be lost if you force remove.".to_owned()
                        } else {
                            format!("{count} uncommitted changes will be lost if you force remove.")
                        },
                        true,
                        false,
                        true,
                    ),
                };
                if has_unsaved
                    && check.is_some()
                    && !matches!(
                        check,
                        Some(WorktreeRemovalCheck::MainWorktree | WorktreeRemovalCheck::Locked)
                    )
                {
                    let unsaved_msg = if *unsaved_count == 1 {
                        "1 unsaved file will be lost if you force remove.".to_owned()
                    } else {
                        format!("{unsaved_count} unsaved files will be lost if you force remove.")
                    };
                    if is_warn {
                        msg = format!("{msg} {unsaved_msg}");
                    } else {
                        msg = format!("{unsaved_msg} {msg}");
                    }
                    is_warn = true;
                    can_remove = false;
                    can_force = true;
                }
                col = col.child(
                    div()
                        .text_size(px(t.styleguide.subtext_font_px))
                        .text_color(if is_warn {
                            t.destructive()
                        } else {
                            t.muted_foreground()
                        })
                        .child(msg),
                );
                if let Some(err) = error {
                    col = col.child(
                        div()
                            .text_size(px(t.fonts().xs2.px))
                            .text_color(t.destructive())
                            .child(err.clone()),
                    );
                }
                if *busy && self.scripts.archive_cancel.is_some() {
                    col = col.child(
                        div()
                            .text_size(px(t.styleguide.subtext_font_px))
                            .text_color(t.muted_foreground())
                            .child("Running the archive script. Cancel stops it."),
                    );
                }
                let action = if let Some(force) = self.scripts.archive_failed.filter(|_| !*busy) {
                    let el = div()
                        .id("confirm-anyway")
                        .relative()
                        .child(
                            Button::new("confirm-anyway-btn", "Delete anyway")
                                .variant(ButtonVariant::Destructive)
                                .build(t),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.confirm_remove_workspace(force, w, cx);
                        }));
                    #[cfg(feature = "gate")]
                    let el = el.child(crate::gate_bounds::probe("confirm-anyway"));
                    Some(el)
                } else if can_force {
                    let el = div()
                        .id("confirm-force")
                        .relative()
                        .child(
                            Button::new(
                                "confirm-force-btn",
                                if *busy { "Removing…" } else { "Force remove" },
                            )
                            .variant(ButtonVariant::Destructive)
                            .disabled(*busy)
                            .build(t),
                        )
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.confirm_remove_workspace(true, w, cx);
                        }));
                    #[cfg(feature = "gate")]
                    let el = el.child(crate::gate_bounds::probe("confirm-force"));
                    Some(el)
                } else if can_remove {
                    let el = div()
                        .id("confirm-accept")
                        .relative()
                        .child(
                            Button::new(
                                "confirm-accept-btn",
                                if *busy { "Removing…" } else { "Remove" },
                            )
                            .variant(ButtonVariant::Destructive)
                            .disabled(*busy)
                            .build(t),
                        )
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.confirm_remove_workspace(false, w, cx);
                        }));
                    #[cfg(feature = "gate")]
                    let el = el.child(crate::gate_bounds::probe("confirm-accept"));
                    Some(el)
                } else {
                    None
                };
                (title, col.into_any_element(), action)
            }
        };

        let mut footer = div()
            .flex()
            .justify_end()
            .items_center()
            .gap_2()
            .child(cancel);
        if let Some(action) = primary_btn {
            footer = footer.child(action);
        }
        let panel = Surface::new(title).width(460.).child(body).footer(footer);
        Some(
            div()
                .absolute()
                .size_full()
                .occlude()
                .bg(gpui::black().opacity(0.55))
                .flex()
                .justify_center()
                .items_start()
                .pt(px(120.))
                .child(panel.build(t))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_refuses_pending_main_locked_dirty_and_unsaved_without_force() {
        assert!(!removal_allowed(None, 0, false));
        assert!(!removal_allowed(None, 0, true));
        assert!(!removal_allowed(
            Some(&WorktreeRemovalCheck::MainWorktree),
            0,
            true
        ));
        assert!(!removal_allowed(
            Some(&WorktreeRemovalCheck::Locked),
            0,
            true
        ));
        assert!(!removal_allowed(
            Some(&WorktreeRemovalCheck::Dirty { count: 1 }),
            0,
            false
        ));
        assert!(removal_allowed(
            Some(&WorktreeRemovalCheck::Dirty { count: 1 }),
            0,
            true
        ));
        assert!(!removal_allowed(
            Some(&WorktreeRemovalCheck::Folder),
            1,
            false
        ));
        assert!(removal_allowed(
            Some(&WorktreeRemovalCheck::Folder),
            1,
            true
        ));
        assert!(!removal_allowed(
            Some(&WorktreeRemovalCheck::Clean),
            2,
            false
        ));
        assert!(removal_allowed(
            Some(&WorktreeRemovalCheck::Clean),
            0,
            false
        ));
    }
}
