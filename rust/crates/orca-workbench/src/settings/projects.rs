//! Settings > Projects: each local project's own scripts, their policies, and the stored approval.

use std::path::PathBuf;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
    px,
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

/// One keyboard stop of a project's card, in the order drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Control {
    Source,
    Run,
    Setup,
    Archive,
    Save,
    Forget,
}

const CONTROLS: [Control; 6] = [
    Control::Source,
    Control::Run,
    Control::Setup,
    Control::Archive,
    Control::Save,
    Control::Forget,
];

impl Control {
    /// What the settings search matches, lower case.
    fn words(self) -> &'static str {
        match self {
            Self::Source => "command source orca.yaml only local only run both",
            Self::Run => "when to run setup ask every time run by default skip by default",
            Self::Setup => "setup script",
            Self::Archive => "archive script",
            Self::Save => "local scripts save scripts",
            Self::Forget => "orca.yaml approval remove approval trust",
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    entries: Vec<Entry>,
    failure: Option<String>,
}

impl State {
    #[cfg(feature = "gate")]
    pub(super) fn gate_stored(&self) -> String {
        self.entries
            .iter()
            .map(|e| {
                let s = &e.listed.project.settings;
                let source = source_of(s).stored();
                format!(
                    "source={source};setup={};approved={}",
                    s.setup, e.listed.approved
                )
            })
            .collect()
    }

    /// The controls on screen. A search finds them by row text, project name or "Projects".
    pub(super) fn controls(&self, needle: &str, in_section: bool) -> Vec<(usize, Control)> {
        let section = !needle.is_empty() && "projects".contains(needle);
        let mut shown = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let name = entry.listed.project.name.to_lowercase();
            let all = section || (!needle.is_empty() && name.contains(needle));
            shown.extend(
                CONTROLS
                    .into_iter()
                    .filter(|c| *c != Control::Forget || entry.listed.approved)
                    .filter(|c| match needle.is_empty() {
                        true => in_section,
                        false => all || c.words().contains(needle),
                    })
                    .map(|c| (index, c)),
            );
        }
        shown
    }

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
    fn focus_project(&mut self, at: (usize, Control), cx: &mut Context<Self>) {
        if let Some(page) = self.settings.page.as_mut() {
            page.focus_project(at);
            cx.notify();
        }
    }

    /// Reads the projects for the page that just opened.
    pub(super) fn load_projects(&mut self, cx: &mut Context<Self>) {
        let Ok(data) = self.catalog_path.clone() else {
            return;
        };
        self.in_order(move || project::list(&data), Self::show_projects, cx);
    }

    /// Runs project reads and saves one at a time, so an older save never lands after a newer one.
    fn in_order<T: Send + 'static>(
        &mut self,
        job: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let before = self.settings.project_job.take();
        self.settings.project_job = Some(cx.spawn(async move |shell, cx| {
            if let Some(before) = before {
                before.await;
            }
            let result = cx.background_spawn(async move { job() }).await;
            let _ = shell.update(cx, |shell, cx| done(shell, result, cx));
        }));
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
        self.in_order(
            move || write(data, &project, change),
            |shell, result, cx| {
                if let Some(page) = shell.settings.page.as_mut() {
                    page.projects.failure = result.err();
                    cx.notify();
                }
            },
            cx,
        );
        cx.notify();
    }

    /// Keys for a focused project control. `false` leaves the key to the page.
    pub(super) fn project_key(
        &mut self,
        (index, control): (usize, Control),
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        let Some(entry) = self
            .settings
            .page
            .as_ref()
            .and_then(|p| p.projects.entries.get(index))
        else {
            return false;
        };
        let field = match control {
            Control::Setup => Some(entry.setup.clone()),
            Control::Archive => Some(entry.archive.clone()),
            _ => None,
        };
        let settings = &entry.listed.project.settings;
        let (source, run) = (
            source_of(settings),
            RunPolicy::resolve(settings.run.as_deref()),
        );
        let step = match key.key.as_str() {
            "left" => Some(2),
            "right" | "enter" | "space" => Some(1),
            _ => None,
        };
        let activate = matches!(key.key.as_str(), "enter" | "space");
        match (control, field) {
            (_, Some(field)) if activate => orca_ui::text_field::focus_field(&field, window, cx),
            (_, Some(field)) => {
                let Some(typed) = key.key_char.clone() else {
                    return false;
                };
                if matches!(key.key.as_str(), "tab" | "escape") {
                    return false;
                }
                orca_ui::text_field::focus_field(&field, window, cx);
                field.update(cx, |f, cx| f.insert_text(&typed, false, cx));
            }
            (Control::Source, None) => {
                let Some(step) = step else { return false };
                self.change_project(index, Change::Source(next(&SOURCES, source, step)), cx);
            }
            (Control::Run, None) => {
                let Some(step) = step else { return false };
                self.change_project(index, Change::Run(next(&RUNS, run, step)), cx);
            }
            (Control::Save, None) if activate && !event.is_held => {
                self.change_project(index, Change::Scripts, cx);
            }
            (Control::Forget, None) if activate && !event.is_held => {
                self.change_project(index, Change::Forget, cx);
            }
            _ => return false,
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn choice_row<T: Copy + PartialEq + 'static>(
        &self,
        id: (&'static str, usize),
        options: &[(T, &'static str)],
        selected: T,
        change: fn(T) -> Change,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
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
        row
    }

    fn button(
        &self,
        id: (&'static str, usize),
        label: &'static str,
        change: Change,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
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
        div().child(el)
    }

    /// One card per project that has a control on screen.
    pub(super) fn project_cards(
        &self,
        state: &State,
        shown: &[(usize, Control)],
        focused: Option<(usize, Control)>,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut cards = Vec::new();
        for (index, entry) in state.entries.iter().enumerate() {
            let settings = &entry.listed.project.settings;
            let mut card = SettingsGroup::new().title(entry.listed.project.name.clone());
            let mut rows = 0;
            for &(_, control) in shown.iter().filter(|(i, _)| *i == index) {
                let (label, element) = match control {
                    Control::Source => (
                        "Command source",
                        self.choice_row(
                            ("source", index),
                            &SOURCES,
                            source_of(settings),
                            Change::Source,
                            theme,
                            cx,
                        ),
                    ),
                    Control::Run => (
                        "When to run setup",
                        self.choice_row(
                            ("run", index),
                            &RUNS,
                            RunPolicy::resolve(settings.run.as_deref()),
                            Change::Run,
                            theme,
                            cx,
                        ),
                    ),
                    Control::Setup => (
                        "Setup script",
                        div().w(px(320.0)).child(entry.setup.clone()),
                    ),
                    Control::Archive => (
                        "Archive script",
                        div().w(px(320.0)).child(entry.archive.clone()),
                    ),
                    Control::Save => (
                        "Local scripts",
                        self.button(
                            ("project-save", index),
                            "Save scripts",
                            Change::Scripts,
                            theme,
                            cx,
                        ),
                    ),
                    Control::Forget => (
                        "orca.yaml approval",
                        self.button(
                            ("project-forget", index),
                            "Remove approval",
                            Change::Forget,
                            theme,
                            cx,
                        ),
                    ),
                };
                let ring = element
                    .id(("project-control", index * 10 + control as usize))
                    .rounded(px(theme.radii().md))
                    .border_2()
                    .border_color(if focused == Some((index, control)) {
                        theme.ring()
                    } else {
                        gpui::transparent_black()
                    })
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |shell, _, _, cx| {
                            shell.focus_project((index, control), cx);
                        }),
                    );
                let row = SettingsRow::new(label, ring);
                card = card.row(if control == Control::Forget {
                    row.description("Approved scripts run without asking.")
                } else {
                    row
                });
                rows += 1;
            }
            if rows > 0 {
                cards.push(card.build(theme));
            }
        }
        cards
    }

    /// The message above the cards: a load or save failure, or that there is nothing to show.
    pub(super) fn project_notice(state: &State, theme: &OrcaTheme) -> Option<AnyElement> {
        let (text, color) = match &state.failure {
            Some(failure) => (failure.clone(), theme.destructive()),
            None if state.entries.is_empty() => (
                "No local git projects yet.".to_owned(),
                theme.muted_foreground(),
            ),
            None => return None,
        };
        Some(div().text_color(color).child(text).into_any_element())
    }
}

fn source_of(settings: &orca_setup::policy::Settings) -> Source {
    Source::resolve(
        settings.source.as_deref(),
        !(settings.setup.trim().is_empty() && settings.archive.trim().is_empty()),
    )
}

/// The option `step` places after `current`, wrapping.
fn next<T: Copy + PartialEq>(options: &[(T, &str); 3], current: T, step: usize) -> T {
    let at = options.iter().position(|o| o.0 == current).unwrap_or(0);
    options[(at + step) % options.len()].0
}

fn write(data: PathBuf, project: &project::Project, change: Change) -> Result<(), String> {
    match change {
        Change::Forget => project::forget_approval(&data, project),
        _ => project::save(&data, project, &project.settings),
    }
}
