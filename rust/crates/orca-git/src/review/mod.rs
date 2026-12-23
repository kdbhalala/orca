//! Provider-neutral code reviews (a GitHub pull request is one kind of review), their checks, and
//! the rules for when to read them again. GitHub goes through `gh`, GitLab through `glab`.

mod github;
mod gitlab;
mod local;
mod refresh;
mod remote;
#[cfg(test)]
mod tests;

pub use github::{Client, NewReview, signed_out};
pub use gitlab::{Host, glab_host};
pub use local::{Branch, LocalError, read_branch};
pub use refresh::{Schedule, Ticket};
pub use remote::{Provider, RemoteRepo, host_is_listed, parse_remote_url, provider_for_host};

/// Longest remote-supplied string that is ever shown.
const MAX_TEXT: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewState {
    Open,
    Closed,
    Merged,
}

/// Declared in display order: what needs attention comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckStatus {
    Failed,
    Cancelled,
    ActionRequired,
    Pending,
    /// Failed, but the pipeline allows it.
    Warning,
    Passed,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub status: CheckStatus,
    pub duration_secs: Option<u64>,
    pub(crate) check_run_id: Option<u64>,
    pub(crate) workflow_run_id: Option<u64>,
    /// The GitLab project the job runs in.
    pub(crate) project_id: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mergeable {
    Yes,
    Conflicting,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeMethod {
    Squash,
    Merge,
    /// Merge as the project is set up: fast-forward or semi-linear.
    Plain,
    Rebase,
}

impl MergeMethod {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Squash => "Squash and merge",
            Self::Merge => "Create a merge commit",
            Self::Rebase => "Rebase and merge",
            Self::Plain => "Merge",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub number: u64,
    pub title: String,
    pub state: ReviewState,
    pub draft: bool,
    pub url: Option<String>,
    pub mergeable: Mergeable,
    pub decision: Option<Decision>,
    pub base: String,
    pub head_oid: String,
    /// The repository the review lives in.
    pub repo: RemoteRepo,
    pub checks: Vec<Check>,
    /// More checks exist than one read returns.
    pub checks_truncated: bool,
    pub provider: Provider,
    /// The provider's own reason against merging.
    pub blocker: Option<&'static str>,
}

impl Check {
    pub(crate) fn rerunnable(&self, provider: Provider) -> bool {
        (matches!(self.status, CheckStatus::Failed | CheckStatus::Cancelled)
            || (provider == Provider::GitLab && self.status == CheckStatus::Warning))
            && self.check_run_id.is_some()
    }
}

impl Review {
    /// `#12` or `!12`.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}{}", self.provider.sigil(), self.number)
    }

    #[must_use]
    pub fn checks_pending(&self) -> bool {
        self.state == ReviewState::Open
            && self.checks.iter().any(|c| c.status == CheckStatus::Pending)
    }

    #[must_use]
    pub fn has_rerunnable_checks(&self) -> bool {
        self.checks.iter().any(|c| c.rerunnable(self.provider))
    }

    /// What the merge confirmation must add; `pushed` says the remote has every local commit.
    #[must_use]
    pub fn merge_warnings(&self, pushed: bool) -> Vec<String> {
        let count = |wanted: &[CheckStatus]| {
            self.checks
                .iter()
                .filter(|c| wanted.contains(&c.status))
                .count()
        };
        let (check, checks) = match self.provider {
            Provider::GitLab => (" job", " jobs"),
            _ => (" check", " checks"),
        };
        let mut parts = Vec::new();
        for (n, one, many) in [
            (
                count(&[CheckStatus::Failed, CheckStatus::Cancelled]),
                "failed",
                "failed",
            ),
            (
                count(&[CheckStatus::ActionRequired]),
                "needs action",
                "need action",
            ),
            (
                count(&[CheckStatus::Pending]),
                "is still running",
                "are still running",
            ),
        ] {
            if n > 0 {
                let subject = match (parts.is_empty(), n) {
                    (true, 1) => check,
                    (true, _) => checks,
                    (false, _) => "",
                };
                parts.push(format!("{n}{subject} {}", if n == 1 { one } else { many }));
            }
        }
        let mut lines = Vec::new();
        if let Some(last) = parts.pop() {
            lines.push(if parts.is_empty() {
                format!("{last}.")
            } else {
                format!("{} and {last}.", parts.join(", "))
            });
        }
        if self.checks_truncated {
            lines.push(format!("The{check} list is incomplete."));
        }
        if !pushed {
            lines.push("Your unpushed commits are not included.".into());
        }
        lines
    }

    /// Why merging is not offered; `None` when it is.
    #[must_use]
    pub fn merge_blocker(&self) -> Option<&'static str> {
        if self.state != ReviewState::Open {
            Some("This review is not open.")
        } else if self.draft {
            Some("Mark the draft ready before merging.")
        } else if self.mergeable == Mergeable::Conflicting {
            Some("Resolve the merge conflicts before merging.")
        } else if self.decision == Some(Decision::ReviewRequired) {
            Some("An approving review is required.")
        } else if self.decision == Some(Decision::ChangesRequested) {
            Some("Changes were requested.")
        } else {
            self.blocker
        }
    }
}

/// What one refresh learns about a branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchReview {
    pub review: Option<Review>,
    pub default_branch: String,
    pub merge_methods: Vec<MergeMethod>,
    /// Epoch seconds when the quota returns, set only once it is spent.
    pub quota_resets_at: Option<u64>,
}

/// Short, loggable failures. None carries CLI output, bodies or tokens. `Display` speaks of
/// GitHub; use [`ReviewError::message`] to name the provider.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    #[error("GitHub CLI (gh) is not installed.")]
    CliMissing,
    #[error("GitHub CLI is signed out. Run `gh auth login`.")]
    SignedOut,
    #[error("GitHub rate limit reached.")]
    RateLimited { resets_at: Option<u64> },
    #[error("GitHub cannot be reached. Check the network.")]
    Offline,
    #[error("GitHub did not answer in time.")]
    TimedOut,
    #[error("Repository not found, or this account cannot see it.")]
    NotFound,
    #[error("This host is not supported yet.")]
    Unsupported,
    #[error("Cancelled.")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

impl ReviewError {
    #[must_use]
    pub fn message(&self, provider: Provider) -> String {
        if provider != Provider::GitLab {
            return self.to_string();
        }
        match self {
            Self::CliMissing => "GitLab CLI (glab) is not installed.".into(),
            Self::SignedOut => "GitLab CLI is signed out. Run `glab auth login`.".into(),
            Self::RateLimited { .. } => "GitLab rate limit reached.".into(),
            Self::Offline => "GitLab cannot be reached. Check the network.".into(),
            Self::TimedOut => "GitLab did not answer in time.".into(),
            Self::NotFound => "Project not found, or this account cannot see it.".into(),
            _ => self.to_string(),
        }
    }
}

/// Remote text as plain text: no control or bidi characters, bounded length.
#[must_use]
pub fn plain(text: &str) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\t') {
                ' '
            } else {
                c
            }
        })
        .filter(|c| {
            !c.is_control()
                && !matches!(c,
                    '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2069}' | '\u{feff}')
        })
        .take(MAX_TEXT)
        .collect()
}

/// An `https` link on `host`, or nothing.
#[must_use]
pub fn safe_url(url: &str, host: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    (authority.eq_ignore_ascii_case(host)
        && !url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "\"<>`\\".contains(c)))
    .then(|| url.to_owned())
}
