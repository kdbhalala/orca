//! The CLI client shared by both providers, and GitHub through the user's `gh`. Arguments are an argument array, never a shell string; `gh`
//! keeps the token. Writes run once: after any failure the caller reads the state again.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{
    Branch, BranchReview, Check, CheckStatus, Decision, MergeMethod, Mergeable, Provider,
    RemoteRepo, Review, ReviewError, ReviewState, host_is_listed, plain, safe_url,
};
use crate::{GitCommand, GitError, GitOutput, GitRunner, Tier};

const READ_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_OUTPUT: usize = 2 * 1024 * 1024;
pub(super) const MAX_BODY: usize = 64 * 1024;
pub(super) const RERUN_LIMIT: usize = 10;

const ENV: [(&str, &str); 5] = [
    ("GH_PROMPT_DISABLED", "1"),
    ("GH_NO_UPDATE_NOTIFIER", "1"),
    ("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1"),
    ("GH_SPINNER_DISABLED", "1"),
    ("NO_COLOR", "1"),
];

/// `@RUN` is dropped on hosts whose schema or token rejects `workflowRun`.
const REPOSITORY: &str = "{
  mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed defaultBranchRef { name }
  pullRequests(headRefName: $head, first: 20, states: [OPEN, CLOSED, MERGED],
    orderBy: {field: UPDATED_AT, direction: DESC}) { nodes {
    number title state url isDraft mergeable mergeStateStatus reviewDecision baseRefName
    headRefOid headRepositoryOwner { login }
    commits(last: 1) { nodes { commit {
      statusCheckRollup { contexts(first: 100) { pageInfo { hasNextPage } nodes {
        __typename
        ... on CheckRun { name databaseId status conclusion startedAt completedAt
          checkSuite { databaseId @RUN } }
        ... on StatusContext { context state } } } }
      checkSuites(first: 100) { pageInfo { hasNextPage } nodes { databaseId conclusion } }
    } } }
  } }
}";
const WORKFLOW_RUN: &str = "workflowRun { databaseId event workflow { databaseId } }";

#[derive(Clone, Debug, Default)]
pub struct NewReview {
    pub title: String,
    pub body: String,
    pub base: String,
    pub draft: bool,
}

pub struct Client<'a> {
    runner: &'a GitRunner,
    cwd: PathBuf,
    program: OsString,
    pub cancel: CancellationToken,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
    pub(super) provider: Provider,
}

impl<'a> Client<'a> {
    pub fn new(runner: &'a GitRunner, cwd: &Path) -> Self {
        Self {
            runner,
            cwd: cwd.to_owned(),
            program: "gh".into(),
            cancel: CancellationToken::new(),
            read_timeout: READ_TIMEOUT,
            write_timeout: WRITE_TIMEOUT,
            provider: Provider::GitHub,
        }
    }

    /// Talk to `provider` through its CLI.
    #[must_use]
    pub fn for_provider(mut self, provider: Provider) -> Self {
        self.provider = provider;
        self.program = match provider {
            Provider::GitLab => "glab".into(),
            _ => "gh".into(),
        };
        self
    }

    #[must_use]
    pub fn with_program(mut self, program: impl Into<OsString>) -> Self {
        self.program = program.into();
        self
    }

    pub(super) async fn call(
        &self,
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
        write: bool,
    ) -> Result<GitOutput, ReviewError> {
        let mut cmd = GitCommand::new(&self.cwd, args)
            .tier(Tier::Interactive)
            .max_stdout(MAX_OUTPUT)
            .timeout(if write {
                self.write_timeout
            } else {
                self.read_timeout
            });
        // A write is never cancelled halfway.
        if write {
            cmd = cmd.write();
        } else {
            cmd = cmd.cancel(self.cancel.clone());
        }
        if let Some(bytes) = stdin {
            cmd = cmd.stdin(bytes);
        }
        let env: &[(&str, &str)] = match self.provider {
            Provider::GitLab => &super::gitlab::ENV,
            _ => &ENV,
        };
        let vars = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        self.runner
            .run_process(
                cmd,
                || true,
                std::future::ready(true),
                None,
                Some((self.program.clone(), vars)),
            )
            .await
            .map_err(|e| match e {
                GitError::GitNotFound => ReviewError::CliMissing,
                GitError::TimedOut(_) => ReviewError::TimedOut,
                GitError::Cancelled => ReviewError::Cancelled,
                _ if self.provider == Provider::GitLab => {
                    ReviewError::Failed("GitLab CLI failed.".into())
                }
                _ => ReviewError::Failed("GitHub CLI failed.".into()),
            })
    }

    async fn ok(
        &self,
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
        write: bool,
    ) -> Result<GitOutput, ReviewError> {
        let out = self.call(args, stdin, write).await?;
        if out.success() {
            Ok(out)
        } else {
            Err(classify(&out))
        }
    }

    /// Whether `gh` is signed in to a custom host, asked without naming that host.
    pub async fn knows_host(&self, host: &str) -> Result<bool, ReviewError> {
        let out = self.call(args(&["auth", "status"]), None, false).await?;
        Ok(host_is_listed(&out.stdout_lossy(), host) || host_is_listed(&out.stderr_lossy(), host))
    }

    /// One GraphQL call: the review for `branch` across its candidate repositories.
    pub async fn read(&self, branch: &Branch) -> Result<BranchReview, ReviewError> {
        if self.provider == Provider::GitLab {
            return self.gitlab_read(branch).await;
        }
        // GitHub has no nested owners.
        if branch.candidates.iter().any(|r| r.owner.contains('/')) {
            return Err(ReviewError::Unsupported);
        }
        let mut result = self.query(branch, true).await;
        if result
            .as_ref()
            .is_err_and(|e| *e == ReviewError::Failed(NO_WORKFLOW_RUN.into()))
        {
            result = self.query(branch, false).await;
        }
        if let Err(ReviewError::RateLimited { .. }) = result {
            return Err(ReviewError::RateLimited {
                resets_at: self.quota_reset(&branch.head_repo.host).await,
            });
        }
        result
    }

    /// `rate_limit` costs no quota.
    async fn quota_reset(&self, host: &str) -> Option<u64> {
        let out = self
            .ok(
                args(&["api", "--hostname", host, "rate_limit"]),
                None,
                false,
            )
            .await
            .ok()?;
        serde_json::from_slice::<Value>(&out.stdout).ok()?["resources"]["graphql"]["reset"].as_u64()
    }

    async fn query(
        &self,
        branch: &Branch,
        workflow_run: bool,
    ) -> Result<BranchReview, ReviewError> {
        let host = &branch.head_repo.host;
        let mut variables = String::from("$head: String!");
        let mut selections = String::new();
        let mut fields = vec![format!("head={}", branch.head)];
        for (i, repo) in branch.candidates.iter().enumerate() {
            variables.push_str(&format!(", $owner{i}: String!, $name{i}: String!"));
            selections.push_str(&format!(
                " r{i}: repository(owner: $owner{i}, name: $name{i}) {}",
                REPOSITORY.replace("@RUN", if workflow_run { WORKFLOW_RUN } else { "" })
            ));
            fields.push(format!("owner{i}={}", repo.owner));
            fields.push(format!("name{i}={}", repo.name));
        }
        let query =
            format!("query=query({variables}) {{ rateLimit {{ remaining resetAt }}{selections} }}");
        let mut argv = args(&["api", "graphql", "--hostname", host, "-f", &query]);
        for field in fields {
            argv.push("-f".into());
            argv.push(field);
        }
        let out = self.call(argv, None, false).await?;
        parse_read(&out, branch)
    }

    pub async fn create(&self, branch: &Branch, review: &NewReview) -> Result<(), ReviewError> {
        let title = review.title.trim();
        let base = review.base.trim();
        if title.is_empty() || base.is_empty() {
            return Err(ReviewError::Failed(
                "A title and a base branch are required.".into(),
            ));
        }
        let Some(repo) = branch.candidates.first() else {
            return Err(ReviewError::Unsupported);
        };
        if base == branch.head && *repo == branch.head_repo {
            return Err(ReviewError::Failed(
                "Choose a different base branch.".into(),
            ));
        }
        if review.body.len() > MAX_BODY {
            return Err(ReviewError::Failed("The description is too long.".into()));
        }
        if self.provider == Provider::GitLab {
            return self.gitlab_create(branch, repo, review).await;
        }
        let head = if repo.owner.eq_ignore_ascii_case(&branch.head_repo.owner) {
            branch.head.clone()
        } else {
            format!("{}:{}", branch.head_repo.owner, branch.head)
        };
        // `--flag=value` keeps a value that starts with `-` from reading as a flag.
        let mut argv = args(&["pr", "create"]);
        argv.push(format!("--repo={}", repo.slug()));
        argv.push(format!("--base={base}"));
        argv.push(format!("--head={head}"));
        argv.push(format!("--title={title}"));
        argv.push("--body-file=-".into());
        if review.draft {
            argv.push("--draft".into());
        }
        self.ok(argv, Some(review.body.clone().into_bytes()), true)
            .await
            .map(drop)
    }

    pub async fn mark_ready(&self, review: &Review) -> Result<(), ReviewError> {
        if self.provider == Provider::GitLab {
            return self.gitlab_mark_ready(review).await;
        }
        let mut argv = args(&["pr", "ready", &review.number.to_string()]);
        argv.push(format!("--repo={}", review.repo.slug()));
        self.ok(argv, None, true).await.map(drop)
    }

    /// Refused if the base or head moved since `review` was read. `gh` can pin only the head, so
    /// the base is read again first.
    pub async fn merge(&self, review: &Review, method: MergeMethod) -> Result<(), ReviewError> {
        if self.provider == Provider::GitLab {
            return self.gitlab_merge(review, method).await;
        }
        let mut view = args(&["pr", "view", &review.number.to_string()]);
        view.push(format!("--repo={}", review.repo.slug()));
        view.extend(args(&["--json", "baseRefName"]));
        let out = self.ok(view, None, false).await?;
        let base = serde_json::from_slice::<Value>(&out.stdout)
            .ok()
            .and_then(|v| v["baseRefName"].as_str().map(plain));
        if base.as_deref() != Some(review.base.as_str()) {
            return Err(ReviewError::Failed(
                "The base branch changed. Check the review, then try again.".into(),
            ));
        }
        let mut argv = args(&["pr", "merge", &review.number.to_string()]);
        argv.push(format!("--repo={}", review.repo.slug()));
        argv.push(
            match method {
                MergeMethod::Squash => "--squash",
                MergeMethod::Merge | MergeMethod::Plain => "--merge",
                MergeMethod::Rebase => "--rebase",
            }
            .into(),
        );
        argv.push(format!("--match-head-commit={}", review.head_oid));
        self.ok(argv, None, true).await.map(drop)
    }

    /// Reruns failed Actions jobs once per workflow run, and asks other apps again per check.
    pub async fn rerun_failed(&self, review: &Review) -> Result<(), ReviewError> {
        if self.provider == Provider::GitLab {
            return self.gitlab_rerun_failed(review).await;
        }
        let repo: &RemoteRepo = &review.repo;
        let mut endpoints: Vec<String> = Vec::new();
        for check in &review.checks {
            if !matches!(check.status, CheckStatus::Failed | CheckStatus::Cancelled) {
                continue;
            }
            let path = match (check.workflow_run_id, check.check_run_id) {
                (Some(run), _) => format!("actions/runs/{run}/rerun-failed-jobs"),
                (None, Some(id)) => format!("check-runs/{id}/rerequest"),
                (None, None) => continue,
            };
            let endpoint = format!("repos/{}/{}/{path}", repo.owner, repo.name);
            if !endpoints.contains(&endpoint) {
                endpoints.push(endpoint);
            }
        }
        if endpoints.is_empty() {
            return Err(ReviewError::Failed("No failed check can be rerun.".into()));
        }
        for (done, endpoint) in endpoints.iter().take(RERUN_LIMIT).enumerate() {
            let argv = args(&["api", "--hostname", &repo.host, "-X", "POST", endpoint]);
            if let Err(error) = self.ok(argv, None, true).await {
                return Err(if done == 0 {
                    error
                } else {
                    ReviewError::Failed(format!("{error} {done} reruns had already started."))
                });
            }
        }
        Ok(())
    }
}

pub(super) fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

const NO_WORKFLOW_RUN: &str = "no-workflow-run";

pub fn signed_out(code: Option<i32>, lowercase: &str) -> bool {
    code == Some(4)
        || [
            "gh auth login",
            "not logged in",
            "http 401",
            "bad credentials",
        ]
        .iter()
        .any(|phrase| lowercase.contains(phrase))
}

/// Turns a failed `gh` call into a short message without repeating its output.
fn classify(out: &GitOutput) -> ReviewError {
    let text = format!("{}\n{}", out.stderr_lossy(), out.stdout_lossy()).to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    if has(&["rate limit", "rate_limited"]) {
        ReviewError::RateLimited { resets_at: None }
    } else if signed_out(out.code, &text) {
        ReviewError::SignedOut
    } else if has(&[
        "error connecting to",
        "could not resolve host",
        "no such host",
        "dial tcp",
        "network is unreachable",
        "connection refused",
        "tls handshake timeout",
    ]) {
        ReviewError::Offline
    } else if has(&["could not resolve to a repository", "http 404"]) {
        ReviewError::NotFound
    } else if has(&["already exists"]) {
        ReviewError::Failed("A review already exists for this branch.".into())
    } else if has(&["head branch was modified", "head commit"]) {
        ReviewError::Failed("The branch changed. Check the new commits, then try again.".into())
    } else if has(&["http 403", "resource not accessible"]) {
        ReviewError::Failed("This account is not allowed to do that.".into())
    } else {
        ReviewError::Failed("GitHub refused the request.".into())
    }
}

/// `gh` exits non-zero when a response carries GraphQL errors, so the body is read first.
pub(super) fn parse_read(out: &GitOutput, branch: &Branch) -> Result<BranchReview, ReviewError> {
    let body: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    let errors = body["errors"].as_array().map_or(&[][..], Vec::as_slice);
    let run_rejected = !errors.is_empty()
        && errors.iter().all(|e| {
            let message = e["message"].as_str().unwrap_or_default();
            let path = e["path"].as_array();
            (e["type"] == "FORBIDDEN" && path.is_some_and(|p| p.iter().any(|s| s == "workflowRun")))
                || (message.contains("doesn't exist on type")
                    && ["'CheckSuite'", "'WorkflowRun'", "'Workflow'"]
                        .iter()
                        .any(|t| message.contains(t)))
        });
    if run_rejected {
        return Err(ReviewError::Failed(NO_WORKFLOW_RUN.into()));
    }
    let data = &body["data"];
    let repos: Vec<(&Value, &RemoteRepo)> = branch
        .candidates
        .iter()
        .enumerate()
        .map(|(i, repo)| (&data[format!("r{i}")], repo))
        .filter(|(node, _)| node.is_object())
        .collect();
    let Some((base, _)) = repos.first() else {
        return Err(if out.success() {
            ReviewError::Failed("GitHub sent an unreadable answer.".into())
        } else {
            classify(out)
        });
    };
    let default_branch = plain(
        base["defaultBranchRef"]["name"]
            .as_str()
            .unwrap_or_default(),
    );
    let merge_methods = [
        ("squashMergeAllowed", MergeMethod::Squash),
        ("mergeCommitAllowed", MergeMethod::Merge),
        ("rebaseMergeAllowed", MergeMethod::Rebase),
    ]
    .into_iter()
    .filter(|(key, _)| base[*key] == true)
    .map(|(_, method)| method)
    .collect();
    let quota = &data["rateLimit"];
    let quota_resets_at = (quota["remaining"] == 0)
        .then(|| quota["resetAt"].as_str().and_then(epoch_seconds))
        .flatten();
    Ok(BranchReview {
        review: pick(&repos, branch, &default_branch),
        default_branch,
        merge_methods,
        quota_resets_at,
    })
}

/// The newest open review from this branch's head repository; otherwise the newest settled one,
/// unless the branch is the default branch or has moved on since a merge.
fn pick(repos: &[(&Value, &RemoteRepo)], branch: &Branch, default_branch: &str) -> Option<Review> {
    let mine: Vec<Review> = repos
        .iter()
        .flat_map(|(node, repo)| {
            node["pullRequests"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|pr| {
                    pr["headRepositoryOwner"]["login"]
                        .as_str()
                        .is_some_and(|o| o.eq_ignore_ascii_case(&branch.head_repo.owner))
                })
                .filter_map(|pr| parse_review(pr, repo))
        })
        .collect();
    mine.iter()
        .find(|r| r.state == ReviewState::Open)
        .or_else(|| {
            mine.iter().find(|r| {
                branch.head != default_branch
                    && (r.state != ReviewState::Merged || r.head_oid == branch.head_oid)
            })
        })
        .cloned()
}

fn parse_review(pr: &Value, repo: &RemoteRepo) -> Option<Review> {
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let contexts = &commit["statusCheckRollup"]["contexts"];
    Some(Review {
        number: pr["number"].as_u64()?,
        title: plain(pr["title"].as_str()?),
        state: match pr["state"].as_str()? {
            "OPEN" => ReviewState::Open,
            "CLOSED" => ReviewState::Closed,
            "MERGED" => ReviewState::Merged,
            _ => return None,
        },
        draft: pr["isDraft"] == true,
        url: pr["url"].as_str().and_then(|u| safe_url(u, &repo.host)),
        mergeable: match (pr["mergeable"].as_str(), pr["mergeStateStatus"].as_str()) {
            (Some("CONFLICTING"), _) | (_, Some("DIRTY")) => Mergeable::Conflicting,
            (Some("MERGEABLE"), _) => Mergeable::Yes,
            _ => Mergeable::Unknown,
        },
        decision: match pr["reviewDecision"].as_str() {
            Some("APPROVED") => Some(Decision::Approved),
            Some("CHANGES_REQUESTED") => Some(Decision::ChangesRequested),
            Some("REVIEW_REQUIRED") => Some(Decision::ReviewRequired),
            _ => None,
        },
        base: plain(pr["baseRefName"].as_str().unwrap_or_default()),
        head_oid: pr["headRefOid"]
            .as_str()
            .filter(|o| o.bytes().all(|b| b.is_ascii_hexdigit()))?
            .to_owned(),
        repo: repo.clone(),
        provider: Provider::GitHub,
        blocker: None,
        checks: parse_checks(
            contexts["nodes"].as_array().map_or(&[][..], Vec::as_slice),
            commit["checkSuites"]["nodes"]
                .as_array()
                .map_or(&[][..], Vec::as_slice),
        ),
        checks_truncated: contexts["pageInfo"]["hasNextPage"] == true
            || commit["checkSuites"]["pageInfo"]["hasNextPage"] == true,
    })
}

/// Workflow id, event and check name identify "the same check" across runs.
fn run_key(context: &Value) -> Option<(u64, &str, &str)> {
    let run = &context["checkSuite"]["workflowRun"];
    Some((
        run["workflow"]["databaseId"].as_u64()?,
        run["event"].as_str().unwrap_or_default(),
        context["name"].as_str().unwrap_or_default(),
    ))
}

fn parse_checks(contexts: &[Value], suites: &[Value]) -> Vec<Check> {
    // The workflow run behind the newest check run of each key; older runs were superseded
    // (cancel-in-progress, a new push of the same head) and are dropped with their suites.
    let mut newest: std::collections::HashMap<(u64, &str, &str), (u64, u64)> = Default::default();
    for context in contexts {
        if let (Some(key), Some(id), Some(run)) = (
            run_key(context),
            context["databaseId"].as_u64(),
            context["checkSuite"]["workflowRun"]["databaseId"].as_u64(),
        ) {
            let slot = newest.entry(key).or_insert((id, run));
            if id > slot.0 {
                *slot = (id, run);
            }
        }
    }
    let mut seen_suites = std::collections::HashSet::new();
    let mut checks = Vec::new();
    for context in contexts {
        seen_suites.extend(context["checkSuite"]["databaseId"].as_u64());
        let workflow_run_id = context["checkSuite"]["workflowRun"]["databaseId"].as_u64();
        if let Some((_, run)) = run_key(context).and_then(|key| newest.get(&key))
            && workflow_run_id.is_some_and(|id| id != *run)
        {
            continue;
        }
        let check_run = context["__typename"] == "CheckRun";
        let status = if check_run {
            if context["status"] == "COMPLETED" {
                match context["conclusion"].as_str() {
                    Some("SUCCESS") => CheckStatus::Passed,
                    Some("FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE") => CheckStatus::Failed,
                    Some("CANCELLED") => CheckStatus::Cancelled,
                    Some("ACTION_REQUIRED") => CheckStatus::ActionRequired,
                    _ => CheckStatus::Skipped,
                }
            } else {
                CheckStatus::Pending
            }
        } else {
            match context["state"].as_str() {
                Some("SUCCESS") => CheckStatus::Passed,
                Some("FAILURE" | "ERROR") => CheckStatus::Failed,
                _ => CheckStatus::Pending,
            }
        };
        let time = |key: &str| context[key].as_str().and_then(epoch_seconds);
        checks.push(Check {
            name: plain(
                context[if check_run { "name" } else { "context" }]
                    .as_str()
                    .unwrap_or("check"),
            ),
            status,
            duration_secs: time("completedAt")
                .zip(time("startedAt"))
                .and_then(|(end, start)| end.checked_sub(start)),
            check_run_id: context["databaseId"].as_u64(),
            workflow_run_id,
            project_id: None,
        });
    }
    // A suite waiting for approval has no runs yet but still blocks.
    for suite in suites {
        if suite["conclusion"] == "ACTION_REQUIRED"
            && !suite["databaseId"]
                .as_u64()
                .is_some_and(|id| seen_suites.contains(&id))
        {
            checks.push(Check {
                name: "Workflow waiting for approval".into(),
                status: CheckStatus::ActionRequired,
                duration_secs: None,
                check_run_id: None,
                workflow_run_id: None,
                project_id: None,
            });
        }
    }
    checks.sort_by(|a, b| a.status.cmp(&b.status).then_with(|| a.name.cmp(&b.name)));
    checks
}

/// `YYYY-MM-DDTHH:MM:SSZ`, the only shape GitHub sends.
fn epoch_seconds(text: &str) -> Option<u64> {
    let n = |range: std::ops::Range<usize>| text.get(range)?.parse::<u64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, min, s) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if y < 1970 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from 1970-01-01, counting years from March so the leap day is last.
    let y = if m <= 2 { y - 1 } else { y };
    let day_of_year = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = y * 365 + y / 4 - y / 100 + y / 400 + day_of_year - 719_468;
    Some(days * 86_400 + h * 3_600 + min * 60 + s)
}
