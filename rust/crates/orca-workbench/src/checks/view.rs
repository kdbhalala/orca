use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use orca_git::review::{
    Branch, BranchReview, CheckStatus, Decision, LocalError, Mergeable, Provider, Review,
    ReviewError, ReviewState,
};
use orca_os::desktop::DesktopPermit;
use orca_ui::primitives::{Badge, BadgeVariant, Button, ButtonSize, ButtonVariant};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use super::{ChecksPanel, Field, Loaded, Target, Write};

/// A clickable button; the gate build records its bounds under `id`.
fn action(
    id: &'static str,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    theme: &OrcaTheme,
    cx: &mut Context<ChecksPanel>,
    run: impl Fn(&mut ChecksPanel, &mut Window, &mut Context<ChecksPanel>) + 'static,
) -> AnyElement {
    let el = div()
        .id(id)
        .relative()
        .flex_shrink_0()
        .cursor_pointer()
        .child(
            Button::new(id, label)
                .variant(variant)
                .size(ButtonSize::Xs)
                .build(theme),
        )
        .on_click(cx.listener(move |panel, _, window, cx| {
            if panel.busy.is_none() {
                run(panel, window, cx);
            }
        }));
    #[cfg(feature = "gate")]
    let el = el.child(crate::gate_bounds::probe(id));
    el.into_any_element()
}

/// A centered explanation for a state with nothing to list.
fn state(title: &str, detail: impl Into<SharedString>, theme: &OrcaTheme) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .px(px(16.0))
        .py(px(24.0))
        .text_center()
        .child(icon(
            LucideIcon::GitBranch,
            px(20.0),
            theme.muted_foreground(),
        ))
        .child(
            div()
                .text_size(px(theme.styleguide.subtext_font_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground())
                .child(title.to_owned()),
        )
        .child(
            div()
                .w_full()
                .text_size(px(theme.fonts().xs2.px))
                .text_color(theme.muted_foreground())
                .child(detail.into()),
        )
}

fn note(text: impl Into<SharedString>, color: gpui::Hsla, theme: &OrcaTheme) -> gpui::Div {
    div()
        .w_full()
        .px(px(10.0))
        .py(px(4.0))
        .text_size(px(theme.fonts().xs2.px))
        .text_color(color)
        .child(text.into())
}

fn duration(secs: u64) -> String {
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

impl ChecksPanel {
    fn body(&self, theme: &OrcaTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match &self.target {
            Target::Folder => {
                return vec![
                    state(
                        "No Git repository",
                        "A folder workspace has no review or checks.",
                        theme,
                    )
                    .into_any_element(),
                ];
            }
            Target::Remote(kind) => {
                return vec![
                    state(
                        "Not supported yet",
                        format!("Checks for {kind} workspaces are not supported yet."),
                        theme,
                    )
                    .into_any_element(),
                ];
            }
            Target::Local(_) => {}
        }
        match &self.loaded {
            None => vec![note("Loading…", theme.muted_foreground(), theme).into_any_element()],
            Some(Loaded::Local(error)) => {
                let title = match error {
                    LocalError::NotARepo => "No Git repository",
                    LocalError::Detached => "No branch",
                    LocalError::NoRemote => "No remote",
                    LocalError::Git => "Git error",
                };
                vec![state(title, error.to_string(), theme).into_any_element()]
            }
            Some(Loaded::Failed(error, provider)) => {
                let title = match error {
                    ReviewError::CliMissing if *provider == Provider::GitLab => {
                        "GitLab CLI not found"
                    }
                    ReviewError::CliMissing => "GitHub CLI not found",
                    ReviewError::SignedOut => "Signed out",
                    ReviewError::RateLimited { .. } => "Rate limited",
                    ReviewError::Offline => "Offline",
                    ReviewError::Unsupported => "Not supported yet",
                    _ => "Could not load checks",
                };
                vec![state(title, error.message(*provider), theme).into_any_element()]
            }
            Some(Loaded::Review(branch, data, provider)) => match (&self.form, &data.review) {
                (Some(_), _) => self.form_view(branch, *provider, theme, cx),
                (None, Some(review)) => self.review_view(branch, data, review, theme, cx),
                (None, None) => self.empty_view(branch, data, *provider, theme, cx),
            },
        }
    }

    fn push_banner(
        &self,
        branch: &Branch,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let push = branch.clone();
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .child(note(
                "This branch has commits that are not pushed.",
                theme.muted_foreground(),
                theme,
            ))
            .child(action(
                "checks-push",
                "Push branch",
                ButtonVariant::Outline,
                theme,
                cx,
                move |panel, _, cx| panel.write(Write::Push(push.clone()), cx),
            ))
            .into_any_element()
    }

    fn empty_view(
        &self,
        branch: &Branch,
        data: &BranchReview,
        provider: Provider,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let default = branch.head == data.default_branch;
        let mut card = state(
            "No review yet",
            if default {
                "This is the default branch.".to_owned()
            } else {
                format!("No {} for {}.", provider.noun(), branch.head)
            },
            theme,
        );
        if !default && branch.pushed {
            card = card.child(action(
                "checks-new",
                format!("Create {}", provider.noun()),
                ButtonVariant::Default,
                theme,
                cx,
                |panel, window, cx| panel.open_form(window, cx),
            ));
        }
        let mut out = vec![card.into_any_element()];
        if !default && !branch.pushed {
            out.push(self.push_banner(branch, theme, cx));
        }
        out
    }

    fn form_view(
        &self,
        branch: &Branch,
        provider: Provider,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(form) = &self.form else {
            return Vec::new();
        };
        let mut out = vec![
            note(
                format!("New {} from {}", provider.noun(), branch.head),
                theme.foreground(),
                theme,
            )
            .into_any_element(),
        ];
        for (id, label, field) in [
            ("checks-title", "Title", Field::Title),
            ("checks-body", "Description", Field::Body),
            ("checks-base", "Base branch", Field::Base),
        ] {
            let entity = form.fields[field.index()].clone();
            let el = div()
                .id(id)
                .relative()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .px(px(10.0))
                .py(px(4.0))
                .child(
                    div()
                        .text_size(px(theme.fonts().xs2.px))
                        .text_color(theme.muted_foreground())
                        .child(label),
                )
                .child(entity)
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |panel, _, window, cx| {
                        if let Some(form) = &mut panel.form {
                            form.field = field;
                            orca_ui::text_field::focus_field(
                                &form.fields[field.index()],
                                window,
                                cx,
                            );
                        }
                        cx.notify();
                    }),
                );
            #[cfg(feature = "gate")]
            let el = el.child(crate::gate_bounds::probe(id));
            out.push(el.into_any_element());
        }
        let draft = form.review.draft;
        let (create_branch, new) = (branch.clone(), form.review.clone());
        out.push(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(6.0))
                .child(action(
                    "checks-draft",
                    if draft { "Draft: on" } else { "Draft: off" },
                    ButtonVariant::Outline,
                    theme,
                    cx,
                    |panel, _, cx| {
                        if let Some(form) = &mut panel.form {
                            form.review.draft = !form.review.draft;
                            cx.notify();
                        }
                    },
                ))
                .child(action(
                    "checks-cancel",
                    "Cancel",
                    ButtonVariant::Ghost,
                    theme,
                    cx,
                    |panel, window, cx| {
                        panel.close_form(Some(window), cx);
                    },
                ))
                .child(action(
                    "checks-create",
                    "Create",
                    ButtonVariant::Default,
                    theme,
                    cx,
                    move |panel, _, cx| {
                        let write = Write::Create(create_branch.clone(), new.clone(), provider);
                        panel.write(write, cx);
                    },
                ))
                .into_any_element(),
        );
        out
    }

    fn review_view(
        &self,
        branch: &Branch,
        data: &BranchReview,
        review: &Review,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let state = match review.state {
            ReviewState::Open if review.draft => "Draft",
            ReviewState::Open => "Open",
            ReviewState::Merged => "Merged",
            ReviewState::Closed => "Closed",
        };
        let decision = match review.decision {
            Some(Decision::Approved) => Some("Approved"),
            Some(Decision::ChangesRequested) => Some("Changes requested"),
            Some(Decision::ReviewRequired) => Some("Review required"),
            None => None,
        };
        let mut badges = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                Badge::new(review.label())
                    .variant(BadgeVariant::CompactMuted)
                    .build(theme),
            )
            .child(Badge::new(state).build(theme));
        if let Some(decision) = decision {
            badges = badges.child(
                Badge::new(decision)
                    .variant(BadgeVariant::CompactMuted)
                    .build(theme),
            );
        }
        if review.state == ReviewState::Open && review.mergeable == Mergeable::Conflicting {
            badges = badges.child(
                Badge::new("Conflicts")
                    .variant(BadgeVariant::CompactMuted)
                    .build(theme),
            );
        }
        let mut actions = div().flex().flex_wrap().gap(px(6.0));
        if let Some(url) = review.url.clone() {
            actions = actions.child(action(
                "checks-open",
                "Open in browser",
                ButtonVariant::Outline,
                theme,
                cx,
                move |_, _, cx| {
                    if let Some(permit) = DesktopPermit::acquire() {
                        orca_ui::desktop::open_external(cx, permit, &url);
                    }
                },
            ));
        }
        if review.state == ReviewState::Open && review.draft {
            let ready = review.clone();
            actions = actions.child(action(
                "checks-ready",
                "Ready for review",
                ButtonVariant::Outline,
                theme,
                cx,
                move |panel, _, cx| panel.write(Write::Ready(ready.clone()), cx),
            ));
        }
        let gitlab = review.provider == Provider::GitLab;
        if review.state == ReviewState::Open && review.has_rerunnable_checks() {
            let rerun = review.clone();
            actions = actions.child(action(
                "checks-rerun",
                if gitlab {
                    "Retry failed jobs"
                } else {
                    "Rerun failed checks"
                },
                ButtonVariant::Outline,
                theme,
                cx,
                move |panel, _, cx| panel.write(Write::Rerun(rerun.clone()), cx),
            ));
        }
        let header = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(10.0))
            .border_b_1()
            .border_color(theme.sidebar_border())
            .child(
                div()
                    .w_full()
                    .text_size(px(theme.styleguide.subtext_font_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground())
                    .child(review.title.clone()),
            )
            .child(badges)
            .child(actions);
        let mut out = vec![header.into_any_element()];
        if !branch.pushed && review.state == ReviewState::Open {
            out.push(self.push_banner(branch, theme, cx));
        }
        for (i, check) in review.checks.iter().enumerate() {
            let (mark, color) = match check.status {
                CheckStatus::Failed => (LucideIcon::X, theme.destructive()),
                CheckStatus::Cancelled => (LucideIcon::Minus, theme.destructive()),
                CheckStatus::ActionRequired => (LucideIcon::AlertTriangle, theme.git_modified()),
                CheckStatus::Pending => (LucideIcon::Loader2, theme.git_modified()),
                CheckStatus::Warning => (LucideIcon::AlertTriangle, theme.git_modified()),
                CheckStatus::Passed => (LucideIcon::Check, theme.status_success()),
                CheckStatus::Skipped => (LucideIcon::Minus, theme.muted_foreground()),
            };
            let word = match check.status {
                CheckStatus::Failed => "Failed",
                CheckStatus::Cancelled => "Cancelled",
                CheckStatus::ActionRequired => "Needs action",
                CheckStatus::Pending => "Running",
                CheckStatus::Warning => "Failed, allowed",
                CheckStatus::Passed => "Passed",
                CheckStatus::Skipped => "Skipped",
            };
            let detail = match check.duration_secs {
                Some(secs) => format!("{word} · {}", duration(secs)),
                None => word.to_owned(),
            };
            out.push(
                div()
                    .id(("check", i))
                    .flex()
                    .w_full()
                    .h(px(26.0))
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(10.0))
                    .child(icon(mark, px(12.0), color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme.styleguide.subtext_font_px))
                            .text_color(theme.foreground())
                            .child(check.name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme.fonts().xs2.px))
                            .text_color(theme.muted_foreground())
                            .child(detail),
                    )
                    .into_any_element(),
            );
        }
        if review.checks.is_empty() {
            let text = if gitlab {
                "No pipeline jobs reported."
            } else {
                "No checks reported."
            };
            out.push(note(text, theme.muted_foreground(), theme).into_any_element());
        }
        if review.checks_truncated {
            let what = if gitlab { "jobs" } else { "checks" };
            out.push(
                note(
                    format!("More {what} exist. Open in browser to see all."),
                    theme.muted_foreground(),
                    theme,
                )
                .into_any_element(),
            );
        }
        if review.state == ReviewState::Open {
            out.push(self.merge_view(data, review, branch.pushed, theme, cx));
        }
        out
    }

    fn merge_view(
        &self,
        data: &BranchReview,
        review: &Review,
        pushed: bool,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap(px(6.0))
            .p(px(10.0))
            .mt(px(6.0))
            .border_t_1()
            .border_color(theme.sidebar_border());
        if let Some(reason) = review.merge_blocker() {
            return row
                .child(note(reason, theme.muted_foreground(), theme))
                .into_any_element();
        }
        for (i, method) in data.merge_methods.iter().copied().enumerate() {
            let merged = review.clone();
            let warnings = review.merge_warnings(pushed);
            let (id, variant) = [
                ("checks-merge", ButtonVariant::Default),
                ("checks-merge-2", ButtonVariant::Outline),
                ("checks-merge-3", ButtonVariant::Outline),
            ][i.min(2)];
            row = row.child(action(
                id,
                method.label(),
                variant,
                theme,
                cx,
                move |panel, _, cx| {
                    if let Some(confirm) = panel.on_merge.clone() {
                        confirm(merged.clone(), method, warnings.clone(), cx);
                    }
                },
            ));
        }
        row.into_any_element()
    }

    fn type_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else {
            return;
        };
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" => {
                self.close_form(Some(window), cx);
                cx.stop_propagation();
            }
            "tab" => {
                form.field = if key.modifiers.shift {
                    match form.field {
                        Field::Title => Field::Base,
                        Field::Body => Field::Title,
                        Field::Base => Field::Body,
                    }
                } else {
                    match form.field {
                        Field::Title => Field::Body,
                        Field::Body => Field::Base,
                        Field::Base => Field::Title,
                    }
                };
                orca_ui::text_field::focus_field(&form.fields[form.field.index()], window, cx);
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Render for ChecksPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let theme = OrcaTheme::from_app(cx);
        let refresh = action(
            "checks-refresh",
            "Refresh",
            ButtonVariant::Ghost,
            &theme,
            cx,
            |panel, _, cx| panel.refresh(cx),
        );
        let header = div()
            .flex()
            .w_full()
            .h(px(30.0))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .border_b_1()
            .border_color(theme.sidebar_border())
            .child(
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground())
                    .child(self.busy.unwrap_or("CHECKS")),
            )
            .child(refresh);
        let mut list = div()
            .id("checks-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll();
        for notice in self.notice.iter().chain(&self.stale) {
            list = list.child(note(notice.clone(), theme.destructive(), &theme).py(px(8.0)));
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .track_focus(&focus)
            .on_key_down(cx.listener(|panel, event, window, cx| panel.type_key(event, window, cx)))
            .child(header)
            .child(list.children(self.body(&theme, cx)))
    }
}
