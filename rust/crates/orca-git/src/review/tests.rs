use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::{GitOutput, GitRunner};

fn repo(owner: &str) -> RemoteRepo {
    RemoteRepo {
        host: "github.com".into(),
        owner: owner.into(),
        name: "widgets".into(),
        port: None,
        http: false,
    }
}

fn branch() -> Branch {
    Branch {
        name: "topic".into(),
        head: "topic".into(),
        head_oid: "abc123".into(),
        head_remote: "origin".into(),
        head_repo: repo("forker"),
        candidates: vec![repo("acme"), repo("forker")],
        pushed: true,
        subject: "Add widgets".into(),
    }
}

#[test]
fn remote_urls_keep_host_owner_and_name_only() {
    for url in [
        "git@github.com:acme/widgets.git",
        "ssh://git@ssh.github.com:443/acme/widgets.git",
        "https://user:secret@github.com/acme/widgets",
        "https://GitHub.com/acme/widgets/",
    ] {
        let got = parse_remote_url(url).map(|r| (r.host, r.owner, r.name));
        let want = repo("acme");
        assert_eq!(got, Some((want.host, want.owner, want.name)), "{url}");
    }
    assert_eq!(
        parse_remote_url("git@git.corp.example:team/app.git").map(|r| r.slug()),
        Some("git.corp.example/team/app".into())
    );
    for url in [
        "/srv/repos/widgets.git",
        "C:\\repos\\widgets",
        "file:///srv/a/b",
        "https://github.com/acme",
        "https://github.com/acme/widgets/extra",
        "git@github.com:-oProxyCommand=x/widgets",
        "https://github.com/acme/..",
    ] {
        assert_eq!(parse_remote_url(url), None, "{url}");
    }
    assert_eq!(provider_for_host("acme.ghe.com"), Provider::GitHub);
    assert_eq!(provider_for_host("gitlab.com"), Provider::GitLab);
    assert_eq!(provider_for_host("git.corp.example"), Provider::AskCli);
    let status = "github.com\n  ✓ Logged in\ngit.corp.example\n  X Failed to log in\n";
    assert!(host_is_listed(status, "git.corp.example"));
    assert!(!host_is_listed(status, "corp.example"));
}

#[test]
fn remote_text_and_links_are_neutralised() {
    assert_eq!(plain("a\u{202e}b\u{7}\nc\u{2066}"), "ab c");
    assert!(safe_url("https://github.com/a/b/pull/1", "github.com").is_some());
    for url in [
        "http://github.com/a",
        "https://github.com.evil.test/a",
        "https://github.com@evil.test/a",
        "https://evil.test/https://github.com",
    ] {
        assert_eq!(safe_url(url, "github.com"), None, "{url}");
    }
}

fn pr(number: u64, state: &str, owner: &str, contexts: Value) -> Value {
    json!({
        "number": number, "title": format!("Change {number}"), "state": state,
        "url": format!("https://github.com/acme/widgets/pull/{number}"),
        "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
        "reviewDecision": null, "baseRefName": "main", "headRefOid": "abc123",
        "headRepositoryOwner": {"login": owner},
        "commits": {"nodes": [{"commit": {
            "statusCheckRollup": {"contexts": {"pageInfo": {"hasNextPage": false}, "nodes": contexts}},
            "checkSuites": {"pageInfo": {"hasNextPage": false}, "nodes": [
                {"databaseId": 9, "conclusion": "ACTION_REQUIRED"}
            ]}
        }}]}
    })
}

fn run(name: &str, id: u64, workflow_run: u64, conclusion: &str) -> Value {
    json!({
        "__typename": "CheckRun", "name": name, "databaseId": id,
        "status": "COMPLETED", "conclusion": conclusion,
        "startedAt": "2026-02-28T23:59:30Z", "completedAt": "2026-03-01T00:01:00Z",
        "checkSuite": {"databaseId": workflow_run, "workflowRun":
            {"databaseId": workflow_run, "event": "push", "workflow": {"databaseId": 7}}}
    })
}

fn response(prs: Vec<Value>, default_branch: &str) -> GitOutput {
    let repository = |nodes: Vec<Value>| {
        json!({"mergeCommitAllowed": false, "squashMergeAllowed": true, "rebaseMergeAllowed": true,
               "defaultBranchRef": {"name": default_branch}, "pullRequests": {"nodes": nodes}})
    };
    let body = json!({"data": {
        "rateLimit": {"remaining": 0, "resetAt": "2026-03-01T00:00:00Z"},
        "r0": repository(prs), "r1": repository(vec![])
    }});
    GitOutput {
        code: Some(0),
        stdout: body.to_string().into_bytes(),
        stderr: Vec::new(),
        truncated: false,
        queue_wait: Duration::ZERO,
    }
}

#[test]
fn reads_the_open_fork_review_with_current_checks_failed_first() {
    let contexts = json!([
        run("build", 10, 100, "CANCELLED"),
        run("build", 20, 200, "SUCCESS"),
        {"__typename": "StatusContext", "context": "lint", "state": "ERROR"},
    ]);
    let prs = vec![
        pr(1, "MERGED", "forker", json!([])),
        pr(2, "OPEN", "someone-else", json!([])),
        pr(3, "OPEN", "Forker", contexts),
    ];
    let read = github::parse_read(&response(prs, "main"), &branch()).unwrap();
    assert_eq!(
        read.merge_methods,
        [MergeMethod::Squash, MergeMethod::Rebase]
    );
    assert_eq!(read.quota_resets_at, Some(1_772_323_200));
    let review = read.review.unwrap();
    assert_eq!(review.number, 3);
    let checks: Vec<_> = review
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.status, c.duration_secs))
        .collect();
    assert_eq!(
        checks,
        [
            ("lint", CheckStatus::Failed, None),
            (
                "Workflow waiting for approval",
                CheckStatus::ActionRequired,
                None
            ),
            ("build", CheckStatus::Passed, Some(90)),
        ]
    );
}

#[test]
fn settled_reviews_show_only_while_they_describe_the_branch() {
    let shown = |prs, default: &str, branch: &Branch| {
        github::parse_read(&response(prs, default), branch)
            .unwrap()
            .review
            .map(|r| r.number)
    };
    let merged = || vec![pr(1, "MERGED", "forker", json!([]))];
    assert_eq!(shown(merged(), "main", &branch()), Some(1));
    let mut moved = branch();
    moved.head_oid = "def456".into();
    assert_eq!(shown(merged(), "main", &moved), None);
    assert_eq!(shown(merged(), "topic", &branch()), None);
}

#[test]
fn schedule_paces_backs_off_and_drops_stale_results() {
    let secs = Duration::from_secs;
    let mut s = Schedule::default();
    let first = s.start(0).unwrap();
    assert_eq!(s.start(0), None, "equal reads coalesce");
    assert!(s.finish(first, secs(0), 0, &Ok(true), None));
    assert_eq!(s.delay(secs(1), 0), Some(secs(14)));
    let stale = s.start(0).unwrap();
    s.reset();
    assert!(!s.finish(stale, secs(1), 0, &Ok(false), None));
    for wait in [60, 120, 240] {
        let ticket = s.start(0).unwrap();
        assert!(s.finish(ticket, secs(0), 0, &Err(ReviewError::Offline), None));
        assert_eq!(s.delay(secs(0), 0), Some(secs(wait)));
    }
    let ticket = s.start(0).unwrap();
    let limited = Err(ReviewError::RateLimited {
        resets_at: Some(5_000),
    });
    assert!(s.finish(ticket, secs(0), 1_000, &limited, None));
    s.reset();
    assert_eq!(
        s.start(4_999),
        None,
        "the quota outlives a workspace change"
    );
    assert_eq!(s.delay(secs(0), 1_000), Some(secs(4_000)));
    assert!(s.start(5_000).is_some());
}

#[tokio::test]
async fn a_branch_cut_from_the_default_branch_is_not_that_branch() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_CONFIG_GLOBAL", dir.path().join("none"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}");
    };
    git(&["init", "-q"]);
    git(&["symbolic-ref", "HEAD", "refs/heads/topic"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "-qm",
        "first",
        "--allow-empty",
    ]);
    git(&["remote", "add", "origin", "git@github.com:acme/widgets.git"]);
    git(&["config", "branch.topic.remote", "origin"]);
    let runner = GitRunner::default();
    for (tracked, head) in [("main", "topic"), ("shared-work", "shared-work")] {
        git(&[
            "config",
            "branch.topic.merge",
            &format!("refs/heads/{tracked}"),
        ]);
        let branch = read_branch(&runner, dir.path()).await.unwrap();
        assert_eq!(branch.head, head);
    }
}

/// A fake `gh` that logs its arguments and body, then stalls on writes.
#[cfg(unix)]
#[tokio::test]
async fn a_write_that_times_out_runs_once_with_hostile_text_as_data() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    let script = format!(
        "#!/bin/sh\nd='{}'\nprintf '%s\\n' \"$@\" >> \"$d/args\"\necho x >> \"$d/calls\"\ncat > \"$d/body\"\nexec sleep 30\n",
        dir.path().display()
    );
    std::fs::write(&gh, script).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runner = GitRunner::default();
    let mut client = Client::new(&runner, dir.path()).with_program(&gh);
    client.write_timeout = Duration::from_secs(5);
    let new = NewReview {
        title: "--web $(touch pwned)".into(),
        body: "@/etc/passwd `id`".into(),
        base: "main".into(),
        draft: true,
    };
    let error = client.create(&branch(), &new).await.unwrap_err();
    assert_eq!(error, ReviewError::TimedOut);
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    assert_eq!(read("calls"), "x\n");
    assert_eq!(read("body"), "@/etc/passwd `id`");
    let args = read("args");
    assert!(args.contains("--title=--web $(touch pwned)\n"), "{args}");
    assert!(args.contains("--head=forker:topic\n"), "{args}");
    assert!(!dir.path().join("pwned").exists());
}
