//! GitLab through the user's `glab`, using only `glab api`. Endpoints are built from numeric ids
//! and percent-encoded names, and bodies go in as JSON on stdin, so no remote or typed text can
//! become a flag.
//!
//! Calls per refresh: project (1, or 2 for a fork), merge request list (1, up to 2), then for a
//! found review: detail, approvals, jobs and bridges (4), plus one per child pipeline.

use serde_json::{Value, json};

use super::github::{Client, MAX_BODY, NewReview, RERUN_LIMIT, args};
use super::{
    Branch, BranchReview, Check, CheckStatus, Decision, MergeMethod, Mergeable, Provider,
    RemoteRepo, Review, ReviewError, ReviewState, plain, safe_url,
};
use crate::GitOutput;

pub(super) const ENV: [(&str, &str); 4] = [
    ("GLAB_CHECK_UPDATE", "false"),
    ("GLAB_SEND_TELEMETRY", "false"),
    ("NO_PROMPT", "1"),
    ("NO_COLOR", "1"),
];

const PAGE: usize = 100;
const CHILD_LIMIT: usize = 20;

/// A host `glab` is configured for, and the path GitLab is mounted under there, if any.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Host {
    pub subfolder: Option<String>,
    /// The port `glab` has for the host. A remote's own port is never sent a request.
    pub port: Option<u16>,
}

/// Looks `repo`'s host up in `glab auth status` output. A configured host with a port matches only
/// that port; one without matches any.
#[must_use]
pub fn glab_host(status: &str, repo: &RemoteRepo) -> Option<Host> {
    let web = repo.web_host();
    let matches =
        |known: &str| known.eq_ignore_ascii_case(&web) || known.eq_ignore_ascii_case(&repo.host);
    let mut found: Option<Host> = None;
    let mut inside = false;
    for line in status.lines() {
        let detail = line.trim();
        if detail.is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            let folder = detail.trim_start_matches(['✓', ' ']);
            let folder = folder
                .strip_prefix("Subfolder:")
                .map(str::trim)
                .or_else(|| {
                    let url = folder.strip_prefix("REST API Endpoint:")?.trim();
                    let (_, path) = url.split_once("://")?.1.split_once('/')?;
                    path.trim_end_matches('/').strip_suffix("api/v4")
                });
            if let (true, Some(host), Some(folder)) = (inside, found.as_mut(), folder) {
                let folder = folder.trim_matches('/');
                host.subfolder = (!folder.is_empty()).then(|| folder.to_owned());
            }
        } else {
            let known = detail.trim_end_matches(':');
            inside = matches(known);
            if inside {
                let port = known.rsplit_once(':').and_then(|(_, p)| p.parse().ok());
                let host = found.get_or_insert_default();
                host.port = host.port.or(port);
            }
        }
    }
    found
}

impl Host {
    /// `repo` as the API sees it: on the port `glab` is configured for, and below the mount an
    /// `http(s)` clone URL includes.
    #[must_use]
    pub fn apply(&self, mut repo: RemoteRepo) -> RemoteRepo {
        repo.port = self.port;
        if let Some(folder) = &self.subfolder
            && repo.http
            && let Some(rest) = repo.owner.strip_prefix(&format!("{folder}/"))
        {
            repo.owner = rest.to_owned();
        }
        repo
    }
}

/// Percent-encodes everything but unreserved characters.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

struct Project {
    id: u64,
    default_branch: String,
    merge_methods: Vec<MergeMethod>,
}

fn unreadable() -> ReviewError {
    ReviewError::Failed("GitLab sent an unreadable answer.".into())
}

fn parse_project(value: &Value) -> Option<Project> {
    let merge = if value["merge_method"].as_str().is_none_or(|m| m == "merge") {
        MergeMethod::Merge
    } else {
        MergeMethod::Plain
    };
    let merge_methods = match value["squash_option"].as_str() {
        Some("never") => vec![merge],
        Some("always") => vec![MergeMethod::Squash],
        Some("default_on") => vec![MergeMethod::Squash, merge],
        _ => vec![merge, MergeMethod::Squash],
    };
    Some(Project {
        id: value["id"].as_u64()?,
        default_branch: plain(value["default_branch"].as_str().unwrap_or_default()),
        merge_methods,
    })
}

/// Turns a failed `glab` call into a short message without repeating its output.
fn classify(out: &GitOutput) -> ReviewError {
    let text = format!("{}\n{}", out.stderr_lossy(), out.stdout_lossy()).to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    let refused = |reason: &str| ReviewError::Failed(reason.into());
    if has(&["http 429", "429 too many requests", "rate limit"]) {
        ReviewError::RateLimited { resets_at: None }
    } else if has(&[
        "http 401",
        "401 unauthorized",
        "invalid_token",
        "token is expired",
        "glab auth login",
        "not logged in",
        "no token",
    ]) {
        ReviewError::SignedOut
    } else if has(&[
        "could not resolve host",
        "no such host",
        "dial tcp",
        "network is unreachable",
        "connection refused",
        "tls handshake timeout",
    ]) {
        ReviewError::Offline
    } else if has(&["already exists"]) {
        refused("A review already exists for this branch.")
    } else if has(&["sha does not match", "http 409"]) {
        refused("The branch changed. Check the new commits, then try again.")
    } else if has(&["http 404", "project not found"]) {
        ReviewError::NotFound
    } else if has(&["http 403", "forbidden", "insufficient_scope"]) {
        refused("This account is not allowed to do that.")
    } else if has(&["http 405", "http 406"]) {
        refused("GitLab does not allow this merge yet.")
    } else {
        refused("GitLab refused the request.")
    }
}

impl Client<'_> {
    /// `glab auth status` without a host name, so an unknown host is never contacted.
    pub async fn gitlab_host(&self, repo: &RemoteRepo) -> Result<Option<Host>, ReviewError> {
        let out = self.call(args(&["auth", "status"]), None, false).await?;
        Ok(glab_host(
            &format!("{}\n{}", out.stdout_lossy(), out.stderr_lossy()),
            repo,
        ))
    }

    async fn api(
        &self,
        repo: &RemoteRepo,
        method: &str,
        endpoint: &str,
        body: Option<&Value>,
    ) -> Result<Value, ReviewError> {
        let mut argv = args(&["api", "--hostname", &repo.web_host(), "-X", method]);
        if body.is_some() {
            argv.extend(args(&[
                "-H",
                "Content-Type: application/json",
                "--input",
                "-",
            ]));
        }
        argv.push(endpoint.to_owned());
        let stdin = body.map(|b| b.to_string().into_bytes());
        let out = self.call(argv, stdin, method != "GET").await?;
        if !out.success() {
            return Err(classify(&out));
        }
        if method != "GET" {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out.stdout).map_err(|_| unreadable())
    }

    async fn get(&self, repo: &RemoteRepo, endpoint: &str) -> Result<Value, ReviewError> {
        self.api(repo, "GET", endpoint, None).await
    }

    async fn project(&self, repo: &RemoteRepo) -> Result<Project, ReviewError> {
        let value = self
            .get(repo, &format!("projects/{}", encode(&repo.path())))
            .await?;
        parse_project(&value).ok_or_else(unreadable)
    }

    pub(super) async fn gitlab_read(&self, branch: &Branch) -> Result<BranchReview, ReviewError> {
        let head = self.project(&branch.head_repo).await?;
        let mut first: Option<(String, Vec<MergeMethod>)> = None;
        for repo in &branch.candidates {
            let other;
            let project = if *repo == branch.head_repo {
                &head
            } else {
                // A fork without access to its parent still shows its own merge requests.
                other = match self.project(repo).await {
                    Ok(project) => project,
                    Err(ReviewError::NotFound) => continue,
                    Err(error) => return Err(error),
                };
                &other
            };
            first.get_or_insert_with(|| {
                (
                    project.default_branch.clone(),
                    project.merge_methods.clone(),
                )
            });
            let list = self
                .get(
                    repo,
                    &format!(
                        "projects/{}/merge_requests?source_branch={}&state=all&order_by=updated_at\
                         &sort=desc&per_page=20",
                        project.id,
                        encode(&branch.head)
                    ),
                )
                .await?;
            let list = list.as_array().ok_or_else(unreadable)?;
            let Some(iid) = pick(list, branch, head.id, &project.default_branch) else {
                continue;
            };
            let review = self.review(repo, project.id, iid).await?;
            return Ok(BranchReview {
                review: Some(review),
                default_branch: project.default_branch.clone(),
                merge_methods: project.merge_methods.clone(),
                quota_resets_at: None,
            });
        }
        let (default_branch, merge_methods) = first.ok_or(ReviewError::NotFound)?;
        Ok(BranchReview {
            review: None,
            default_branch,
            merge_methods,
            quota_resets_at: None,
        })
    }

    async fn review(
        &self,
        repo: &RemoteRepo,
        project: u64,
        iid: u64,
    ) -> Result<Review, ReviewError> {
        let path = format!("projects/{project}/merge_requests/{iid}");
        let detail = self
            .get(repo, &format!("{path}?with_merge_status_recheck=true"))
            .await?;
        // Approvals are an extra: a token or edition without them still shows the review.
        let approvals = match self.get(repo, &format!("{path}/approvals")).await {
            Ok(value) => value,
            Err(ReviewError::Failed(_) | ReviewError::NotFound) => Value::Null,
            Err(error) => return Err(error),
        };
        let pipeline = &detail["head_pipeline"];
        let (checks, truncated) = match (pipeline["project_id"].as_u64(), pipeline["id"].as_u64()) {
            (Some(project), Some(id)) => self.jobs(repo, project, id).await?,
            _ => (Vec::new(), false),
        };
        parse_review(&detail, &approvals, repo, checks, truncated).ok_or_else(unreadable)
    }

    /// The head pipeline's jobs and, one level down, its child pipelines'.
    async fn jobs(
        &self,
        repo: &RemoteRepo,
        project: u64,
        pipeline: u64,
    ) -> Result<(Vec<Check>, bool), ReviewError> {
        let path = format!("projects/{project}/pipelines/{pipeline}");
        let jobs = self
            .get(repo, &format!("{path}/jobs?per_page={PAGE}"))
            .await?;
        let jobs = jobs.as_array().ok_or_else(unreadable)?;
        // A forbidden bridge or child listing leaves the parent's jobs.
        let bridges = match self
            .get(repo, &format!("{path}/bridges?per_page={PAGE}"))
            .await
        {
            Ok(value) => value.as_array().cloned().unwrap_or_default(),
            Err(ReviewError::Failed(_) | ReviewError::NotFound) => Vec::new(),
            Err(error) => return Err(error),
        };
        let mut truncated = jobs.len() >= PAGE || bridges.len() >= PAGE;
        let mut checks: Vec<Check> = jobs.iter().map(|j| parse_job(j, project)).collect();
        let mut children = 0;
        for bridge in &bridges {
            let down = &bridge["downstream_pipeline"];
            let mut names = Vec::new();
            if let (Some(child_project), Some(id)) =
                (down["project_id"].as_u64(), down["id"].as_u64())
            {
                if children == CHILD_LIMIT {
                    truncated = true;
                } else {
                    children += 1;
                    let endpoint =
                        format!("projects/{child_project}/pipelines/{id}/jobs?per_page={PAGE}");
                    match self.get(repo, &endpoint).await {
                        Ok(value) => {
                            let jobs = value.as_array().map_or(&[][..], Vec::as_slice);
                            truncated |= jobs.len() >= PAGE;
                            for job in jobs {
                                let check = parse_job(job, child_project);
                                names.push(check.name.clone());
                                checks.push(check);
                            }
                        }
                        Err(ReviewError::Failed(_) | ReviewError::NotFound) => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            let mut row = parse_job(bridge, project);
            // A bridge cannot be retried as a job, and its status is its child pipeline's.
            row.check_run_id = None;
            if let Some(status) = down["status"].as_str() {
                row.status = job_status(status, bridge["allow_failure"] == true);
            }
            if !names.contains(&row.name) {
                checks.push(row);
            }
        }
        checks.sort_by(|a, b| a.status.cmp(&b.status).then_with(|| a.name.cmp(&b.name)));
        Ok((checks, truncated))
    }

    pub(super) async fn gitlab_create(
        &self,
        branch: &Branch,
        target: &RemoteRepo,
        review: &NewReview,
    ) -> Result<(), ReviewError> {
        debug_assert!(review.body.len() <= MAX_BODY);
        let source = self.project(&branch.head_repo).await?;
        let target_id = if *target == branch.head_repo {
            source.id
        } else {
            self.project(target).await?.id
        };
        let title = review.title.trim();
        let title = if review.draft {
            format!("Draft: {title}")
        } else {
            title.to_owned()
        };
        let body = json!({
            "source_branch": branch.head,
            "target_branch": review.base.trim(),
            "target_project_id": target_id,
            "title": title,
            "description": review.body,
        });
        let endpoint = format!("projects/{}/merge_requests", source.id);
        self.api(target, "POST", &endpoint, Some(&body))
            .await
            .map(drop)
    }

    /// The merge request as it is now, and the endpoint it lives at.
    async fn current(&self, review: &Review) -> Result<(Value, String), ReviewError> {
        let path = format!(
            "projects/{}/merge_requests/{}",
            encode(&review.repo.path()),
            review.number
        );
        Ok((self.get(&review.repo, &path).await?, path))
    }

    /// Draft state is the title prefix, on every GitLab version.
    pub(super) async fn gitlab_mark_ready(&self, review: &Review) -> Result<(), ReviewError> {
        let (detail, path) = self.current(review).await?;
        let title = detail["title"].as_str().ok_or_else(unreadable)?;
        let Some(title) = ready_title(title) else {
            return Ok(());
        };
        self.api(&review.repo, "PUT", &path, Some(&json!({"title": title})))
            .await
            .map(drop)
    }

    /// Refused if the base moved since `review` was read; GitLab itself refuses a moved head.
    pub(super) async fn gitlab_merge(
        &self,
        review: &Review,
        method: MergeMethod,
    ) -> Result<(), ReviewError> {
        let (detail, path) = self.current(review).await?;
        if detail["target_branch"].as_str().map(plain).as_deref() != Some(review.base.as_str()) {
            return Err(ReviewError::Failed(
                "The base branch changed. Check the review, then try again.".into(),
            ));
        }
        let body = json!({"sha": review.head_oid, "squash": method == MergeMethod::Squash});
        self.api(&review.repo, "PUT", &format!("{path}/merge"), Some(&body))
            .await
            .map(drop)
    }

    pub(super) async fn gitlab_rerun_failed(&self, review: &Review) -> Result<(), ReviewError> {
        let jobs: Vec<(u64, u64)> = review
            .checks
            .iter()
            .filter(|c| c.rerunnable(Provider::GitLab))
            .filter_map(|c| c.project_id.zip(c.check_run_id))
            .take(RERUN_LIMIT)
            .collect();
        if jobs.is_empty() {
            return Err(ReviewError::Failed("No failed job can be retried.".into()));
        }
        for (done, (project, job)) in jobs.into_iter().enumerate() {
            let endpoint = format!("projects/{project}/jobs/{job}/retry");
            if let Err(error) = self.api(&review.repo, "POST", &endpoint, None).await {
                return Err(if done == 0 {
                    error
                } else {
                    ReviewError::Failed(format!(
                        "{} {done} retries had already started.",
                        error.message(Provider::GitLab)
                    ))
                });
            }
        }
        Ok(())
    }
}

/// The title without its draft marker, or `None` if it has none.
fn ready_title(title: &str) -> Option<&str> {
    let lower = title.to_ascii_lowercase();
    [
        "draft:", "wip:", "[draft]", "[wip]", "(draft)", "(wip)", "draft -", "wip -",
    ]
    .iter()
    .find(|p| lower.starts_with(**p))
    .map(|p| title[p.len()..].trim_start())
}

/// The newest open merge request from the head project; otherwise the newest settled one, unless
/// the branch is the default branch or has moved on since a merge.
fn pick(list: &[Value], branch: &Branch, source: u64, default_branch: &str) -> Option<u64> {
    let mine = || {
        list.iter().filter(|mr| {
            mr["source_project_id"].as_u64() == Some(source)
                && mr["source_branch"].as_str() == Some(branch.head.as_str())
        })
    };
    let open = |mr: &&Value| matches!(mr["state"].as_str(), Some("opened" | "locked"));
    mine()
        .find(open)
        .or_else(|| {
            mine().find(|mr| {
                branch.head != default_branch
                    && (mr["state"] != "merged"
                        || mr["sha"].as_str() == Some(branch.head_oid.as_str()))
            })
        })
        .and_then(|mr| mr["iid"].as_u64())
}

fn job_status(status: &str, allow_failure: bool) -> CheckStatus {
    match status {
        "success" => CheckStatus::Passed,
        "failed" if allow_failure => CheckStatus::Warning,
        "failed" => CheckStatus::Failed,
        "canceled" | "canceling" => CheckStatus::Cancelled,
        "action_required" => CheckStatus::ActionRequired,
        // A manual job waits for a person and blocks nothing by itself.
        "skipped" | "manual" => CheckStatus::Skipped,
        _ => CheckStatus::Pending,
    }
}

fn parse_job(job: &Value, project: u64) -> Check {
    Check {
        name: plain(job["name"].as_str().unwrap_or("job")),
        status: job_status(
            job["status"].as_str().unwrap_or_default(),
            job["allow_failure"] == true,
        ),
        duration_secs: job["duration"]
            .as_f64()
            .filter(|d| d.is_finite() && *d >= 0.0)
            .map(|d| d.round() as u64),
        check_run_id: job["id"].as_u64(),
        workflow_run_id: None,
        project_id: Some(project),
    }
}

/// Why `detailed_merge_status` stands in the way; only a positive answer offers the merge.
fn blocker(status: &str) -> Option<&'static str> {
    Some(match status {
        "mergeable" | "can_be_merged" => return None,
        "not_approved" => "An approving review is required.",
        "requested_changes" => "Changes were requested.",
        "discussions_not_resolved" => "Resolve the open threads before merging.",
        "ci_must_pass" | "security_policy_pipeline_check" => {
            "The pipeline must pass before merging."
        }
        "ci_still_running" => "The pipeline is still running.",
        "need_rebase" => "Rebase the branch before merging.",
        "conflict" | "broken_status" => "Resolve the merge conflicts before merging.",
        "checking" | "unchecked" | "preparing" | "approvals_syncing" => {
            "GitLab is still checking whether this can merge."
        }
        _ => "GitLab does not allow this merge yet.",
    })
}

fn parse_review(
    mr: &Value,
    approvals: &Value,
    repo: &RemoteRepo,
    checks: Vec<Check>,
    checks_truncated: bool,
) -> Option<Review> {
    // Servers before 15.6 send only the legacy field.
    let status = mr["detailed_merge_status"]
        .as_str()
        .or_else(|| mr["merge_status"].as_str())
        .unwrap_or_default();
    let mergeable = if mr["has_conflicts"] == true || status == "conflict" {
        Mergeable::Conflicting
    } else if blocker(status).is_none() {
        Mergeable::Yes
    } else {
        Mergeable::Unknown
    };
    let decision = if status == "requested_changes" {
        Some(Decision::ChangesRequested)
    } else if approvals["approvals_left"].as_u64().is_some_and(|n| n > 0) {
        Some(Decision::ReviewRequired)
    } else if approvals["approved_by"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
    {
        Some(Decision::Approved)
    } else {
        None
    };
    Some(Review {
        number: mr["iid"].as_u64()?,
        title: plain(mr["title"].as_str()?),
        state: match mr["state"].as_str()? {
            "opened" | "locked" => ReviewState::Open,
            "closed" => ReviewState::Closed,
            "merged" => ReviewState::Merged,
            _ => return None,
        },
        draft: mr["draft"] == true || mr["work_in_progress"] == true,
        url: mr["web_url"].as_str().and_then(|url| web_url(url, repo)),
        mergeable,
        decision,
        base: plain(mr["target_branch"].as_str().unwrap_or_default()),
        head_oid: mr["sha"]
            .as_str()
            .filter(|o| !o.is_empty() && o.bytes().all(|b| b.is_ascii_hexdigit()))?
            .to_owned(),
        repo: repo.clone(),
        checks,
        checks_truncated,
        provider: Provider::GitLab,
        blocker: blocker(status),
    })
}

/// An `https` link on the detected host. An ssh remote does not tell the web port, so any is taken.
fn web_url(url: &str, repo: &RemoteRepo) -> Option<String> {
    let authority = url
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    let port_of_host = repo.port.is_none()
        && authority.rsplit_once(':').is_some_and(|(host, port)| {
            host.eq_ignore_ascii_case(&repo.host) && port.parse::<u16>().is_ok()
        });
    let expected = if port_of_host {
        authority.to_owned()
    } else {
        repo.web_host()
    };
    safe_url(url, &expected)
}

#[cfg(test)]
#[path = "gitlab_tests.rs"]
mod tests;
