//! Settings > Projects: each local project's own scripts, their policies, and the stored approval.

use std::path::PathBuf;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use orca_setup::policy::{RunPolicy, Source};
use orca_ui::primitives::{Button, ButtonVariant, SettingsGroup, SettingsRow};
use orca_ui::{OrcaTheme, TextField};

use crate::WorkbenchShell;
use crate::scripts::project::{self, Listed};

const SOURCES: [(Source, &str); 3] = [
    (Source::Shared, "orca.yaml only"),
    (Source::Local, "Local only"),
    (Source::Both, "Run both"),
];
const RUNS: [(RunPolicy, &str); 3] = [
    (RunPolicy::Ask, "Ask every time"),
    (RunPolicy::Run, "Run by default"),
    (RunPolicy::Skip, "Skip by default"),
];

struct Entry {
    listed: Listed,
    setup: Entity<TextField>,
    archive: Entity<TextField>,
}

#[derive(Default)]
pub(super) struct State {
    entries: Vec<Entry>,
    failure: Option<String>,
}

impl State {
    /// A script field has the keyboard, so the page's arrow and Enter keys stay out.
    pub(super) fn typing(&self, window: &Window, cx: &gpui::App) -> bool {
        self.entries.iter().any(|e| {
            [&e.setup, &e.archive]
                .iter()
                .any(|f| f.read(cx).focus_handle().is_focused(window))
        })
    }
}

fn script_field(text: &str, cx: &mut Context<WorkbenchShell>) -> Entity<TextField> {
    let text = text.to_owned();
    cx.new(|cx| {
        TextField::new("No local script", cx)
            .multiline(true)
            .code(true)
            .with_value(text)
    })
}

#[derive(Clone, Copy)]
enum Change {
    Source(Source),
    Run(RunPolicy),
    Scripts,
    Forget,
}

impl WorkbenchShell {
    /// Reads the projects for the page that just opened.
    pub(super) fn load_projects(&mut self, cx: &mut Context<Self>) {
        let Ok(data) = self.catalog_path.clone() else {
            return;
        };
        let job = cx.background_spawn(async move { project::list(&data) });
        cx.spawn(async move |shell, cx| {
            let listed = job.await;
            let _ = shell.update(cx, |shell, cx| shell.show_projects(listed, cx));
        })
        .detach();
    }

    fn show_projects(&mut self, listed: Result<Vec<Listed>, String>, cx: &mut Context<Self>) {
        if self.settings.page.is_none() {
            return;
        }
        let state = match listed {
            Ok(listed) => State {
                entries: listed
                    .into_iter()
                    .map(|listed| Entry {
                        setup: script_field(&listed.project.settings.setup, cx),
                        archive: script_field(&listed.project.settings.archive, cx),
                        listed,
                    })
                    .collect(),
                failure: None,
            },
            Err(reason) => State {
                entries: Vec::new(),
                failure: Some(reason),
            },
        };
        if let Some(page) = self.settings.page.as_mut() {
            page.projects = state;
        }
        cx.notify();
    }

    fn change_project(&mut self, index: usize, change: Change, cx: &mut Context<Self>) {
        let (Ok(data), Some(page)) = (self.catalog_path.clone(), self.settings.page.as_mut())
        else {
            return;
        };
        let Some(entry) = page.projects.entries.get_mut(index) else {
            return;
        };
        let project = &mut entry.listed.project;
        match change {
            Change::Source(source) => project.settings.source = Some(source.stored().to_owned()),
            Change::Run(run) => project.settings.run = Some(run.stored().to_owned()),
            Change::Scripts => {
                project.settings.setup = entry.setup.read(cx).value();
                project.settings.archive = entry.archive.read(cx).value();
            }
            Change::Forget => entry.listed.approved = false,
        }
        let project = project.clone();
        let job = cx.background_spawn(async move { write(data, &project, change) });
        cx.spawn(async move |shell, cx| {
            let result = job.await;
            let _ = shell.update(cx, |shell, cx| {
                if let Some(page) = shell.settings.page.as_mut() {
                    page.projects.failure = result.err();
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn choice_row<T: Copy + PartialEq + 'static>(
        &self,
        id: (&'static str, usize),
        options: &[(T, &'static str)],
        selected: T,
        change: fn(T) -> Change,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut row = div().flex().flex_shrink_0().gap(px(4.0));
        for (n, (value, label)) in options.iter().enumerate() {
            let (value, index) = (*value, id.1);
            let variant = if value == selected {
                ButtonVariant::Secondary
            } else {
                ButtonVariant::Ghost
            };
            row = row.child(
                div()
                    .id((id.0, index * 10 + n))
                    .child(Button::new(id.0, *label).variant(variant).build(theme))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.change_project(index, change(value), cx);
                    })),
            );
        }
        row.into_any_element()
    }

    fn button(
        &self,
        id: (&'static str, usize),
        label: &'static str,
        change: Change,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let index = id.1;
        let el = div()
            .id(id)
            .relative()
            .child(
                Button::new(id.0, label)
                    .variant(ButtonVariant::Secondary)
                    .build(theme),
            )
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.change_project(index, change, cx);
            }));
        #[cfg(feature = "gate")]
        let el = el.child(crate::gate_bounds::probe(id.0));
        el.into_any_element()
    }

    pub(super) fn project_cards(
        &self,
        state: &State,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut column = div().flex().flex_col().gap(px(24.0)).w_full();
        if let Some(failure) = &state.failure {
            column = column.child(div().text_color(theme.destructive()).child(failure.clone()));
        }
        if state.entries.is_empty() {
            column = column.child(
                div()
                    .text_color(theme.muted_foreground())
                    .child("No local git projects yet."),
            );
        }
        for (index, entry) in state.entries.iter().enumerate() {
            let settings = &entry.listed.project.settings;
            let source = Source::resolve(
                settings.source.as_deref(),
                !(settings.setup.trim().is_empty() && settings.archive.trim().is_empty()),
            );
            let run = RunPolicy::resolve(settings.run.as_deref());
            let field = |f: &Entity<TextField>| div().w(px(320.0)).child(f.clone());
            let mut card = SettingsGroup::new()
                .title(entry.listed.project.name.clone())
                .row(SettingsRow::new(
                    "Command source",
                    self.choice_row(
                        ("source", index),
                        &SOURCES,
                        source,
                        Change::Source,
                        theme,
                        cx,
                    ),
                ))
                .row(SettingsRow::new(
                    "When to run setup",
                    self.choice_row(("run", index), &RUNS, run, Change::Run, theme, cx),
                ))
                .row(SettingsRow::new("Setup script", field(&entry.setup)))
                .row(SettingsRow::new("Archive script", field(&entry.archive)))
                .row(SettingsRow::new(
                    "Local scripts",
                    self.button(
                        ("project-save", index),
                        "Save scripts",
                        Change::Scripts,
                        theme,
                        cx,
                    ),
                ));
            if entry.listed.approved {
                card = card.row(
                    SettingsRow::new(
                        "orca.yaml approval",
                        self.button(
                            ("project-forget", index),
                            "Remove approval",
                            Change::Forget,
                            theme,
                            cx,
                        ),
                    )
                    .description("Approved scripts run without asking."),
                );
            }
            column = column.child(card.build(theme));
        }
        column.into_any_element()
    }
}

fn write(data: PathBuf, project: &project::Project, change: Change) -> Result<(), String> {
    match change {
        Change::Forget => project::forget_approval(&data, project),
        _ => project::save(&data, project, &project.settings),
    }
}
