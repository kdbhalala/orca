//! One thread that runs hook actions in order. It blocks on its queue, so it costs nothing idle.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::mpsc;

use super::claude::{self, Version};
use super::lock::Lock;
use super::{Action, Agent, Choices, HookHome, InstallError, State, Status, codex, presence};

type Done = Box<dyn FnOnce(Vec<Status>) + Send>;

/// Queues hook work so the app never waits for a config file or a CLI.
#[derive(Clone)]
pub struct HookInstaller {
    queue: mpsc::Sender<(Action, Choices, Done)>,
}

impl HookInstaller {
    #[must_use]
    pub fn start(home: HookHome) -> Self {
        let (queue, inbox) = mpsc::channel::<(Action, Choices, Done)>();
        std::thread::spawn(move || {
            let mut runner = Runner::new(home, None);
            for (action, choices, done) in inbox {
                done(runner.run(action, &choices));
            }
        });
        Self { queue }
    }

    pub fn request(
        &self,
        action: Action,
        choices: Choices,
        done: impl FnOnce(Vec<Status>) + Send + 'static,
    ) {
        if self.queue.send((action, choices, Box::new(done))).is_err() {
            tracing::warn!("the agent hook worker has stopped");
        }
    }
}

pub(super) struct Runner {
    home: HookHome,
    /// `PATH` to search; `None` reads the login shell's when first needed.
    path: Option<OsString>,
    versions: HashMap<PathBuf, Option<Version>>,
}

impl Runner {
    pub(super) fn new(home: HookHome, path: Option<OsString>) -> Self {
        Self {
            home,
            path,
            versions: HashMap::new(),
        }
    }

    fn executable(&mut self, agent: Agent, choices: &Choices) -> Option<PathBuf> {
        if self.path.is_none() {
            self.path = orca_os::process::effective_path();
        }
        presence::find(
            agent.id(),
            choices.command_overrides[agent.id()].as_str(),
            self.path.as_deref(),
            &self.home.home,
        )
    }

    fn version(&mut self, executable: Option<PathBuf>) -> Option<Version> {
        let executable = executable?;
        let home = &self.home.home;
        *self
            .versions
            .entry(executable)
            .or_insert_with_key(|path| presence::claude_version(path, home))
    }

    /// Runs one action and reports each agent's state afterwards.
    pub(super) fn run(&mut self, action: Action, choices: &Choices) -> Vec<Status> {
        Agent::ALL
            .into_iter()
            .map(|agent| self.run_agent(agent, action, choices))
            .collect()
    }

    fn run_agent(&mut self, agent: Agent, action: Action, choices: &Choices) -> Status {
        let status = |state, detail| Status {
            agent,
            state,
            detail,
        };
        if cfg!(windows) {
            return status(
                State::NotSupported,
                Some("Not supported yet on Windows".into()),
            );
        }
        let executable = self.executable(agent, choices);
        let cli = match agent {
            Agent::Claude => self.version(executable.clone()),
            Agent::Codex => None,
        };
        let skipped = self.act(agent, action, choices, executable.is_some(), cli);
        let read = match agent {
            Agent::Claude => claude::status(&self.home, cli),
            Agent::Codex => codex::status(&self.home),
        };
        match (skipped, read) {
            (Err(error), _) | (_, Err(error)) => status(State::Error, Some(error.to_string())),
            (Ok(reason), Ok((state, detail))) => {
                status(state, detail.or(reason.map(str::to_owned)))
            }
        }
    }

    /// `Ok(Some(reason))` when nothing was installed on purpose.
    fn act(
        &self,
        agent: Agent,
        action: Action,
        choices: &Choices,
        found: bool,
        cli: Option<Version>,
    ) -> Result<Option<&'static str>, InstallError> {
        let disabled = choices.disabled(agent);
        let remove = action == Action::Disable || (action == Action::Enable && disabled);
        let install =
            !remove && choices.enabled && matches!(action, Action::Startup | Action::Enable);
        let skip = match () {
            () if disabled => Some("Agent is turned off"),
            () if !choices.admitted(agent) => Some("Not set up for this profile yet"),
            () if !found => Some("CLI not found"),
            () => None,
        };
        if action == Action::Status {
            return Ok(skip);
        }
        self.home.check_writable()?;
        let _lock = Lock::acquire(&self.home.home)?;
        if remove {
            match agent {
                Agent::Claude => claude::remove(&self.home)?,
                Agent::Codex => codex::remove(&self.home)?,
            }
            return Ok(None);
        }
        // Scripts another install already wrote stay current, hooks on or off.
        match agent {
            Agent::Claude => claude::refresh_script(&self.home)?,
            Agent::Codex => codex::refresh_script(&self.home)?,
        }
        if install && skip.is_none() {
            match agent {
                Agent::Claude => claude::install(&self.home, cli)?,
                Agent::Codex => codex::install(&self.home)?,
            }
        }
        Ok(skip)
    }
}
