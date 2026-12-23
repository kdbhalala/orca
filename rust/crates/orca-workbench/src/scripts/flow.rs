//! The steps around the dialogs: ask, save the answer, check again, then run.

use gpui::{AsyncWindowContext, Context, ScrollHandle, SharedString, WeakEntity};
use orca_setup::policy::{Approval, Decision};
use orca_setup::trust::Kind;
use tokio::sync::oneshot;

use super::create::{self, Created, Launch, Plan};
use super::project;
use super::prompt::{Choice, Prompt, visible};
use super::remove;
use crate::catalog::runtime;
use crate::data_source::WorkspaceRecord;
use crate::workbench::WorkbenchShell;

/// What to do before and after the worktree is made.
pub(crate) struct Answer {
    pub plan: Option<Plan>,
    pub run: bool,
    pub approval: Approval,
}

struct Question {
    title: String,
    description: String,
    sections: Vec<(&'static str, String)>,
    buttons: &'static [(Choice, &'static str)],
}

const APPROVE: &[(Choice, &str)] = &[
    (Choice::Cancel, "Cancel"),
    (Choice::Skip, "Don't run"),
    (Choice::Always, "Always trust"),
    (Choice::Run, "Run"),
];
const APPROVE_CREATED: &[(Choice, &str)] = &[
    (Choice::Skip, "Don't run"),
    (Choice::Always, "Always trust"),
    (Choice::Run, "Run"),
];

fn sections(heading: &'static str, content: &str, local: &str) -> Vec<(&'static str, String)> {
    [
        (heading, content),
        ("Your local script, which also runs", local),
    ]
    .into_iter()
    .filter(|(_, text)| !text.is_empty())
    .map(|(heading, text)| (heading, visible(text)))
    .collect()
}

async fn ask(
    shell: &WeakEntity<WorkbenchShell>,
    cx: &mut AsyncWindowContext,
    question: Question,
) -> Choice {
    let (reply, answer) = oneshot::channel();
    let shown = cx.update(|window, cx| {
        shell.update(cx, |shell, cx| {
            let return_focus = window.focused(cx);
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            shell.scripts.prompt = Some(Prompt {
                title: question.title.into(),
                description: question.description.into(),
                sections: question
                    .sections
                    .into_iter()
                    .map(|(h, t)| (SharedString::from(h), t.into()))
                    .collect(),
                buttons: question
                    .buttons
                    .iter()
                    .map(|(c, l)| (*c, SharedString::from(*l)))
                    .collect(),
                reply: Some(reply),
                focus,
                return_focus,
                scroll: ScrollHandle::new(),
                focused: 0,
            });
            cx.notify();
        })
    });
    if !matches!(shown, Ok(Ok(()))) {
        return Choice::Cancel;
    }
    // A closed window drops the sender, which is a cancel.
    answer.await.unwrap_or(Choice::Cancel)
}

/// Saves "Run" and "Always trust".
async fn save(
    cx: &mut AsyncWindowContext,
    data: std::path::PathBuf,
    project: project::Project,
    kind: Kind,
    content: String,
    choice: Choice,
) -> Result<Approval, String> {
    cx.background_executor()
        .spawn(async move {
            runtime()?.block_on(project::approve(
                &data,
                &project,
                kind,
                &content,
                choice == Choice::Always,
            ))
        })
        .await
}

/// Asks what the plan needs before the create. `None` cancels the create.
pub(crate) async fn before_create(
    shell: &WeakEntity<WorkbenchShell>,
    cx: &mut AsyncWindowContext,
    data: std::path::PathBuf,
    plan: Option<Plan>,
) -> Result<Option<Answer>, String> {
    let mut answer = Answer {
        run: false,
        approval: Approval::Hashes(Vec::new()),
        plan,
    };
    let Some(plan) = answer.plan.clone() else {
        return Ok(Some(answer));
    };
    if let Some(reason) = &plan.unreadable {
        let choice = ask(
            shell,
            cx,
            Question {
                title: "orca.yaml cannot be used".into(),
                description: format!("{} Nothing from it will run.", visible(reason)),
                sections: Vec::new(),
                buttons: &[
                    (Choice::Cancel, "Cancel"),
                    (Choice::Skip, "Create without scripts"),
                ],
            },
        )
        .await;
        return Ok((choice != Choice::Cancel).then_some(answer));
    }
    answer.approval = plan.approval.clone();
    match plan.decision {
        Decision::Run => answer.run = true,
        Decision::Skip => {}
        Decision::Ask { changed } => {
            let name = &plan.project.name;
            let question = Question {
                title: if changed {
                    format!("{name}'s setup script changed. Run the new version?")
                } else {
                    format!("Run setup script from {name}?")
                },
                description: if changed {
                    "orca.yaml changed since you last approved. Re-review before it runs when this workspace is created.".into()
                } else {
                    format!(
                        "This runs on your machine when this workspace is created. Only run it if you trust {name}."
                    )
                },
                sections: sections(
                    if changed {
                        "New setup script"
                    } else {
                        "Setup script"
                    },
                    &plan.content,
                    &plan.local,
                ),
                buttons: APPROVE,
            };
            match ask(shell, cx, question).await {
                Choice::Cancel => return Ok(None),
                Choice::Skip => {}
                choice => {
                    answer.run = true;
                    let stored = save(
                        cx,
                        data,
                        plan.project.clone(),
                        Kind::Setup,
                        plan.content.clone(),
                        choice,
                    )
                    .await?;
                    answer.approval = plan.consent(stored, &plan.content);
                }
            }
        }
    }
    Ok(Some(answer))
}

/// Checks the created folder against the approval and asks again if its text differs.
pub(crate) async fn after_create(
    shell: &WeakEntity<WorkbenchShell>,
    cx: &mut AsyncWindowContext,
    data: std::path::PathBuf,
    record: WorkspaceRecord,
    mut answer: Answer,
) -> Result<Launch, String> {
    #[cfg(feature = "gate")]
    if let Ok(Some(hold)) = shell.update(cx, |shell, _| shell.scripts.launch_hold.take()) {
        let _ = hold.await;
    }
    let Some(plan) = answer.plan.take() else {
        return Ok(Launch::default());
    };
    loop {
        let (checked_plan, ws, run, approval) = (
            plan.clone(),
            record.clone(),
            answer.run,
            answer.approval.clone(),
        );
        let created = cx
            .background_executor()
            .spawn(async move { create::inspect(&checked_plan, &ws, run, &approval) })
            .await?;
        let (content, local, fallback) = match created {
            Created::Ready(launch) => return Ok(launch),
            Created::Changed {
                content,
                local,
                fallback,
            } => (content, local, fallback),
        };
        let name = &plan.project.name;
        let question = Question {
            title: "This workspace's branch has different setup commands".into(),
            description: format!(
                "The workspace was created, but its setup did not run: its orca.yaml differs from what you approved. Run these only if you trust {name}."
            ),
            sections: sections("Branch's setup script", &content, &local),
            buttons: APPROVE_CREATED,
        };
        match ask(shell, cx, question).await {
            choice @ (Choice::Run | Choice::Always) => {
                let stored = save(
                    cx,
                    data.clone(),
                    plan.project.clone(),
                    Kind::Setup,
                    content.clone(),
                    choice,
                )
                .await?;
                answer.approval = plan.consent(stored, &content);
            }
            _ => return Ok(fallback),
        }
    }
}

pub(crate) enum Archived {
    /// Nothing ran, or it succeeded: remove the workspace.
    Proceed,
    /// The user cancelled the question: remove nothing.
    Abandon,
    Failed(String),
}

impl WorkbenchShell {
    /// Holds the next create between its selection and its setup, so a journey can switch away.
    #[cfg(feature = "gate")]
    pub fn gate_hold_launch(&mut self) -> oneshot::Sender<()> {
        let (release, hold) = oneshot::channel();
        self.scripts.launch_hold = Some(hold);
        release
    }

    /// The workspace exists, but its scripts could not be prepared.
    pub(crate) fn scripts_failed(
        &mut self,
        reason: String,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let return_focus = window.focused(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.scripts.prompt = Some(Prompt {
            title: "Setup did not run".into(),
            description: format!("The workspace was created. {}", visible(&reason)).into(),
            sections: Vec::new(),
            buttons: vec![(Choice::Cancel, "Close".into())],
            reply: None,
            focus,
            return_focus,
            scroll: ScrollHandle::new(),
            focused: 0,
        });
        cx.notify();
    }

    /// Stops the running archive script; the removal then reports it as failed.
    pub(crate) fn cancel_archive(&mut self) {
        if let Some(cancel) = self.scripts.archive_cancel.take() {
            let _ = cancel.send(());
        }
    }
}

/// The last lines of a failed script, safe to show.
fn tail(output: &str) -> String {
    let lines: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
    let text = lines.join("\n");
    let start = text.char_indices().rev().nth(600).map_or(0, |(i, _)| i);
    visible(&text[start..])
}

/// Runs a workspace's archive script before it is removed.
pub(crate) async fn archive(
    shell: &WeakEntity<WorkbenchShell>,
    cx: &mut AsyncWindowContext,
    data: std::path::PathBuf,
    record: WorkspaceRecord,
) -> Archived {
    let (root, ws) = (data.clone(), record.clone());
    let planned = cx
        .background_executor()
        .spawn(async move { remove::plan(&root, &ws) })
        .await;
    let plan = match planned {
        Ok(Some(plan)) => plan,
        Ok(None) => return Archived::Proceed,
        Err(reason) => return Archived::Failed(visible(&reason)),
    };
    let mut approval = plan.approval.clone();
    if let Decision::Ask { changed } = plan.decision {
        let name = &plan.project.name;
        let question = Question {
            title: if changed {
                format!("{name}'s archive script changed. Run the new version?")
            } else {
                format!("Run archive script from {name}?")
            },
            description: format!(
                "This runs on your machine before this workspace is removed. Only run it if you trust {name}."
            ),
            sections: sections("Archive script", &plan.script.shared, &plan.script.local),
            buttons: APPROVE,
        };
        match ask(shell, cx, question).await {
            Choice::Cancel => return Archived::Abandon,
            Choice::Skip => return Archived::Proceed,
            choice => {
                let saved = save(
                    cx,
                    data.clone(),
                    plan.project.clone(),
                    Kind::Archive,
                    plan.script.shared.clone(),
                    choice,
                )
                .await;
                match saved {
                    Ok(saved) => approval = saved,
                    Err(reason) => return Archived::Failed(reason),
                }
            }
        }
    }
    let (send, cancel) = oneshot::channel();
    let started = shell.update(cx, |shell, cx| {
        shell.scripts.archive_cancel = Some(send);
        cx.notify();
    });
    if started.is_err() {
        return Archived::Abandon;
    }
    // Returns only once the script and its process tree are gone.
    let outcome = cx
        .background_executor()
        .spawn(async move { remove::run(&data, &record, &plan, &approval, cancel) })
        .await;
    let _ = shell.update(cx, |shell, _| shell.scripts.archive_cancel = None);
    match outcome {
        Ok(outcome) if outcome.success => Archived::Proceed,
        Ok(outcome) => {
            let verdict = outcome.exit_code.map_or_else(
                || "did not report an exit".to_owned(),
                |c| format!("exited {c}"),
            );
            Archived::Failed(format!(
                "Archive script {verdict}. Nothing was deleted.\n{}",
                tail(&outcome.output)
            ))
        }
        Err(reason) => Archived::Failed(reason),
    }
}
