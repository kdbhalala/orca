use super::*;
fn conflict_probe(_name: String) -> Option<AnyElement> {
    #[cfg(feature = "gate")]
    {
        Some(crate::gate_bounds::probe(_name))
    }
    #[cfg(not(feature = "gate"))]
    {
        None
    }
}
impl RightSidebarView {
    pub(super) fn render_source_control(
        &self,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.is_folder_workspace || self.source_control.is_folder_workspace {
            return div()
                .flex()
                .flex_1()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .px(px(16.0))
                .text_center()
                .child(icon(LucideIcon::Folder, px(20.0), theme.muted_foreground()))
                .child(
                    div()
                        .text_size(px(theme.styleguide.subtext_font_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground())
                        .child("Folder workspace"),
                )
                .child(
                    div()
                        .text_size(px(theme.fonts().xs2.px))
                        .text_color(theme.muted_foreground())
                        .child("Git source control is disabled without a repository."),
                )
                .into_any_element();
        }

        let sc = &self.source_control;
        let staged = sc.staged();
        let unstaged = sc.unstaged();
        let branch_label = sc
            .branch
            .branch
            .as_deref()
            .map(crate::data_source::short_branch)
            .or(sc.branch.head.as_deref())
            .unwrap_or("HEAD");

        let mut header = div()
            .flex()
            .w_full()
            .h(px(30.0))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .px(px(10.0))
            .border_b_1()
            .border_color(theme.sidebar_border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .min_w_0()
                    .child(icon(
                        LucideIcon::GitBranch,
                        px(12.0),
                        theme.muted_foreground(),
                    ))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme.fonts().xs2.px))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground())
                            .child(branch_label.to_owned()),
                    ),
            );
        if let Some((ahead, behind)) = sc.branch.upstream_ahead_behind
            && (ahead > 0 || behind > 0)
        {
            header = header.child(
                Badge::new(format!("↑{ahead} ↓{behind}"))
                    .variant(BadgeVariant::CompactMuted)
                    .build(theme),
            );
        }

        let mut commit_box = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(8.0))
            .border_b_1()
            .border_color(theme.sidebar_border())
            .child({
                let el = div()
                    .id("panel-input")
                    .relative()
                    .children(self.commit_field.clone());
                #[cfg(feature = "gate")]
                let el = el.child(crate::gate_bounds::probe("sc-commit-input"));
                el
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(theme.fonts().xs2.px))
                            .text_color(theme.muted_foreground())
                            .child(format!("{} staged", staged.len())),
                    )
                    .child({
                        let el = div()
                            .id("commit-click")
                            .relative()
                            .on_click(cx.listener(|s, _, _, cx| {
                                if s.source_control.can_commit() {
                                    s.run(ScAction::Commit, cx);
                                }
                            }))
                            .child(
                                Button::new("rsb-sc-commit", "Commit")
                                    .variant(ButtonVariant::Default)
                                    .size(ButtonSize::Xs)
                                    .disabled(!sc.can_commit())
                                    .build(theme),
                            );
                        #[cfg(feature = "gate")]
                        let el = el.child(crate::gate_bounds::probe("sc-commit-btn"));
                        el
                    }),
            );
        if let Some(err) = &sc.error {
            commit_box = commit_box.child(
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(theme.destructive())
                    .child(err.clone()),
            );
        }

        let all = unstaged
            .iter()
            .map(|e| e.path.clone())
            .chain(sc.conflicts.iter().map(|(p, _)| p.clone()))
            .collect::<Vec<_>>();
        if !all.is_empty() {
            header = header.child(
                div()
                    .id("stage-all")
                    .cursor_pointer()
                    .text_size(px(theme.fonts().xs2.px))
                    .child("Stage all")
                    .on_click(move |_, w, cx| Self::stage(all.clone(), w, cx)),
            );
        }
        if let Some(open) = self.on_review.clone() {
            let paths = staged
                .iter()
                .map(|e| (e.path.clone(), true))
                .chain(unstaged.iter().map(|e| (e.path.clone(), false)))
                .collect::<Vec<_>>();
            header = header.child(
                div()
                    .id("review")
                    .relative()
                    .children(conflict_probe("all-diff".into()))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(theme.muted_foreground())
                    .hover({
                        let fg = theme.foreground();
                        move |s| s.text_color(fg)
                    })
                    .child("View all")
                    .on_click(move |_, _, cx| open(paths.clone(), cx)),
            );
        }
        let mut sections = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .py(px(6.0))
            .gap(px(6.0));

        if !sc.conflicts.is_empty() {
            sections = sections.child(
                div()
                    .px(px(8.))
                    .text_color(theme.git_modified())
                    .child(format!("Conflicts ({})", sc.conflicts.len())),
            );
            for (path, kind) in &sc.conflicts {
                let file = path.clone();
                let stage = file.clone();
                sections = sections.child(
                    div()
                        .id(SharedString::from(format!("conflict-{path}")))
                        .relative()
                        .children(conflict_probe(format!("conflict-{path}")))
                        .cursor_pointer()
                        .flex()
                        .justify_between()
                        .px(px(8.))
                        .text_size(px(theme.fonts().xs2.px))
                        .child(div().truncate().child(path.clone()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground())
                                .child(*kind),
                        )
                        .child(
                            div()
                                .id("mark-resolved")
                                .relative()
                                .children(conflict_probe(format!("resolve-{path}")))
                                .child(if kind.starts_with("deleted by") {
                                    "Keep file"
                                } else {
                                    "Mark as resolved"
                                })
                                .on_click(move |_, w, cx| {
                                    cx.stop_propagation();
                                    Self::stage(vec![stage.clone()], w, cx)
                                }),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| s.open_conflict(&file, w, cx))),
                );
            }
        }
        // Staged section with leading fold arrow per STYLEGUIDE.md.
        sections = sections.child(self.render_sc_section_header(
            "rsb-sc-staged-hdr",
            "Staged Changes",
            staged.len(),
            sc.staged_collapsed,
            theme,
            cx.listener(|this, _, _, cx| {
                this.source_control.staged_collapsed = !this.source_control.staged_collapsed;
                cx.notify();
            }),
        ));
        if !sc.staged_collapsed {
            for entry in staged {
                sections =
                    sections.child(self.render_sc_row(&entry.path, entry.status, true, theme, cx));
            }
        }

        sections = sections.child(self.render_sc_section_header(
            "rsb-sc-unstaged-hdr",
            "Changes",
            unstaged.len(),
            sc.unstaged_collapsed,
            theme,
            cx.listener(|this, _, _, cx| {
                this.source_control.unstaged_collapsed = !this.source_control.unstaged_collapsed;
                cx.notify();
            }),
        ));
        if !sc.unstaged_collapsed {
            for entry in unstaged {
                sections =
                    sections.child(self.render_sc_row(&entry.path, entry.status, false, theme, cx));
            }
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(header)
            .child(commit_box)
            .child(sections)
            .into_any_element()
    }

    fn render_sc_section_header(
        &self,
        id: &'static str,
        title: &'static str,
        count: usize,
        collapsed: bool,
        theme: &OrcaTheme,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> AnyElement {
        let chevron = if collapsed {
            LucideIcon::ChevronRight
        } else {
            LucideIcon::ChevronDown
        };
        let hover_bg = theme.worktree_sidebar_accent();
        div()
            .id(id)
            .flex()
            .h(px(22.0))
            .items_center()
            .justify_between()
            .px(px(8.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(on_click)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(icon(chevron, px(12.0), theme.muted_foreground()))
                    .child(
                        div()
                            .text_size(px(theme.fonts().xs2.px))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground())
                            .child(title),
                    ),
            )
            .child(
                Badge::new(count.to_string())
                    .variant(BadgeVariant::CompactMuted)
                    .build(theme),
            )
            .into_any_element()
    }

    fn render_sc_row(
        &self,
        path: &str,
        status: FileStatus,
        is_staged: bool,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file_name = path.rsplit('/').next().unwrap_or(path).to_owned();
        let dir_hint = path
            .rsplit_once('/')
            .map(|(d, _)| d.to_owned())
            .unwrap_or_default();
        let letter_color = match status {
            FileStatus::Added | FileStatus::Untracked => theme.git_added(),
            FileStatus::Modified | FileStatus::Renamed | FileStatus::Copied => theme.git_modified(),
            FileStatus::Deleted => theme.git_deleted(),
        };
        let hover_bg = theme.worktree_sidebar_accent();
        let review_path = path.to_string();
        let open = self.on_review.clone();
        let path_owned = path.to_owned();
        let on_sc = self.on_sc_action.clone();
        let action_icon = if is_staged {
            LucideIcon::Minus
        } else {
            LucideIcon::Plus
        };

        div()
            .id(SharedString::from(format!(
                "sc-{}-{}",
                if is_staged { "s" } else { "u" },
                path
            )))
            .flex()
            .h(px(24.0))
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .pl(px(22.0))
            .pr(px(8.0))
            .hover(move |s| s.bg(hover_bg))
            .child({
                let el = div()
                    .id(SharedString::from(format!(
                        "review-file-{}-{path}",
                        if is_staged { "s" } else { "u" }
                    )))
                    .relative()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        if let Some(cb) = &open {
                            cb(vec![(review_path.clone(), is_staged)], cx)
                        }
                    })
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(theme.styleguide.subtext_font_px))
                            .text_color(theme.foreground())
                            .truncate()
                            .child(file_name),
                    )
                    .child(
                        div()
                            .text_size(px(theme.fonts().xs2.px))
                            .text_color(theme.muted_foreground())
                            .truncate()
                            .child(dir_hint),
                    );
                #[cfg(feature = "gate")]
                let el = el.child(crate::gate_bounds::probe(format!(
                    "sc-open-{}-{path}",
                    if is_staged { "s" } else { "u" }
                )));
                el
            })
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(theme.fonts().xs2.px))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(letter_color)
                            .child(status_badge_letter(status)),
                    )
                    .child({
                        let action_id = format!(
                            "sc-act-{}-{}",
                            if is_staged { "u" } else { "s" },
                            path_owned
                        );
                        let el = div()
                            .id(SharedString::from(action_id.clone()))
                            .relative()
                            .flex()
                            .size(px(18.0))
                            .items_center()
                            .justify_center()
                            .rounded(px(theme.radii().sm))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let action = if is_staged {
                                    ScAction::UnstageFile(path_owned.clone())
                                } else {
                                    ScAction::StageFile(path_owned.clone())
                                };
                                if let Some(cb) = &on_sc {
                                    cb(action, window, cx);
                                } else if let ScAction::StageFile(path) = action {
                                    Self::stage(vec![path], window, cx);
                                } else {
                                    this.run(action, cx);
                                }
                            }))
                            .child(icon(action_icon, px(11.0), theme.muted_foreground()));
                        #[cfg(feature = "gate")]
                        let el = el.child(crate::gate_bounds::probe(action_id));
                        el
                    }),
            )
            .into_any_element()
    }
}
