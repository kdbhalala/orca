use serde_json::json;

use super::*;
use crate::GitRunner;
use crate::review::{parse_remote_url, provider_for_host};

fn repo(url: &str) -> RemoteRepo {
    parse_remote_url(url).expect("remote")
}

#[test]
fn nested_groups_ports_and_hosts_glab_knows() {
    let cases = [
        (
            "git@gitlab.com:group/sub/app.git",
            "gitlab.com",
            "gitlab.com",
        ),
        (
            "ssh://git@altssh.gitlab.com:443/group/sub/app",
            "gitlab.com",
            "gitlab.com",
        ),
        (
            "https://git.corp.example:8443/group/sub/app.git",
            "git.corp.example",
            "git.corp.example:8443",
        ),
        (
            "ssh://git@git.corp.example:2222/group/sub/app.git",
            "git.corp.example",
            "git.corp.example",
        ),
    ];
    for (url, host, web) in cases {
        let got = repo(url);
        assert_eq!(
            (
                got.host.as_str(),
                got.web_host().as_str(),
                got.path().as_str()
            ),
            (host, web, "group/sub/app"),
            "{url}"
        );
    }
    assert_eq!(parse_remote_url("git@gitlab.com:group/../app"), None);
    assert_eq!(parse_remote_url("git@github.com:a/b/c"), None);
    assert_eq!(provider_for_host("git.corp.example"), Provider::AskCli);

    let status =
        "git.corp.example:8443\n  x Failed\n  ✓ Subfolder: gitlab\nother.example\n  Logged in\n";
    let https = repo("https://git.corp.example:8443/gitlab/group/app.git");
    let host = glab_host(status, &https).expect("same port");
    let applied = host.apply(https);
    assert_eq!(applied.path(), "group/app");
    assert_eq!(applied.web_host(), "git.corp.example:8443");
    let hostile = repo("https://git.corp.example:9999/group/app.git");
    let portless = glab_host("git.corp.example\n", &hostile).expect("any port");
    assert_eq!(portless.apply(hostile).web_host(), "git.corp.example");
    assert_eq!(
        glab_host(status, &repo("https://git.corp.example:9/g/a")),
        None
    );
    assert_eq!(glab_host(status, &repo("git@corp.example:g/a.git")), None);
    assert!(glab_host(status, &repo("git@other.example:g/a.git")).is_some());
}

#[test]
fn job_states_keep_allowed_failures_apart() {
    for (status, allowed, want) in [
        ("success", false, CheckStatus::Passed),
        ("failed", false, CheckStatus::Failed),
        ("failed", true, CheckStatus::Warning),
        ("canceled", false, CheckStatus::Cancelled),
        ("manual", false, CheckStatus::Skipped),
        ("skipped", false, CheckStatus::Skipped),
        ("running", false, CheckStatus::Pending),
        ("waiting_for_resource", false, CheckStatus::Pending),
    ] {
        assert_eq!(job_status(status, allowed), want, "{status}");
    }
}

#[test]
fn a_merge_request_is_read_from_the_head_project_only() {
    let mr = json!({
        "iid": 12, "title": "Add\u{202e} exporter", "state": "opened", "draft": false,
        "web_url": "https://git.corp.example:8443/g/app/-/merge_requests/12",
        "sha": "abc123", "target_branch": "main", "detailed_merge_status": "not_approved",
        "has_conflicts": false
    });
    let ssh = repo("git@git.corp.example:g/app.git");
    let review =
        parse_review(&mr, &json!({"approvals_left": 1}), &ssh, Vec::new(), false).expect("review");
    assert_eq!(review.label(), "!12");
    assert_eq!(review.title, "Add exporter");
    assert_eq!(review.decision, Some(Decision::ReviewRequired));
    assert_eq!(
        review.merge_blocker(),
        Some("An approving review is required.")
    );
    assert!(review.url.is_some());
    let mut evil = mr.clone();
    evil["web_url"] = json!("https://git.corp.example.evil.test/x");
    let review = parse_review(&evil, &json!(null), &ssh, Vec::new(), false).expect("review");
    assert_eq!(review.url, None);

    let branch = Branch {
        name: "topic".into(),
        head: "topic".into(),
        head_oid: "abc123".into(),
        head_remote: "origin".into(),
        head_repo: ssh.clone(),
        candidates: vec![ssh],
        pushed: true,
        subject: String::new(),
    };
    let row = |iid: u64, state: &str, source: u64, sha: &str| json!({"iid": iid, "state": state, "source_project_id": source, "source_branch": "topic", "sha": sha});
    let list = [
        row(1, "opened", 99, "abc123"),
        row(2, "merged", 5, "old"),
        row(3, "closed", 5, "old"),
    ];
    assert_eq!(
        pick(&list, &branch, 5, "main"),
        Some(3),
        "a moved merge is stale"
    );
    assert_eq!(pick(&list, &branch, 99, "main"), Some(1));
}

/// A fake `glab` that logs each call, answers reads with a moved base, and stalls or refuses writes.
#[cfg(unix)]
fn fake(dir: &std::path::Path, write: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let glab = dir.join("glab");
    let script = format!(
        "#!/bin/sh\nd='{}'\necho \"$@\" >> \"$d/calls\"\ncase \"$*\" in\n*'-X GET'*) echo \"{{\\\"target_branch\\\":\\\"$(cat \"$d/base\")\\\"}}\" ;;\n*) cat > \"$d/body\"; {write} ;;\nesac\n",
        dir.display()
    );
    std::fs::write(&glab, script).expect("script");
    std::fs::set_permissions(&glab, std::fs::Permissions::from_mode(0o755)).expect("mode");
    std::fs::write(dir.join("base"), "main").expect("base");
    glab
}

#[cfg(unix)]
fn open_review() -> Review {
    let mr = json!({"iid": 12, "title": "t", "state": "opened", "sha": "abc123",
                    "target_branch": "main", "detailed_merge_status": "mergeable"});
    let repo = repo("git@gitlab.com:g/sub/app.git");
    parse_review(&mr, &json!(null), &repo, Vec::new(), false).expect("review")
}

#[cfg(unix)]
#[tokio::test]
async fn a_merge_is_bound_to_the_seen_head_and_base_and_is_not_repeated() {
    let dir = tempfile::tempdir().expect("dir");
    let glab = fake(
        dir.path(),
        "echo 'SHA does not match HEAD of source branch (HTTP 409)' >&2; exit 1",
    );
    let runner = GitRunner::default();
    let client = Client::new(&runner, dir.path())
        .for_provider(Provider::GitLab)
        .with_program(&glab);
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap_or_default();
    let error = client
        .merge(&open_review(), MergeMethod::Squash)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("branch changed"), "{error}");
    let body: serde_json::Value = serde_json::from_str(&read("body")).expect("json");
    assert_eq!(body, json!({"sha": "abc123", "squash": true}));
    assert!(read("calls").contains("projects/g%2Fsub%2Fapp/merge_requests/12/merge"));

    std::fs::write(dir.path().join("base"), "release").expect("base");
    std::fs::remove_file(dir.path().join("calls")).expect("calls");
    assert!(
        client
            .merge(&open_review(), MergeMethod::Merge)
            .await
            .is_err()
    );
    assert!(!read("calls").contains("-X PUT"), "{}", read("calls"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_create_that_times_out_runs_once_with_hostile_text_as_data() {
    let dir = tempfile::tempdir().expect("dir");
    let glab = fake(dir.path(), "exec sleep 30");
    // The project read answers with an id.
    let script = std::fs::read_to_string(&glab).expect("script").replace(
        "case \"$*\" in\n",
        "case \"$*\" in\n*'projects/g%2Fsub%2Fapp') echo '{\"id\":5}'; exit ;;\n",
    );
    std::fs::write(&glab, script).expect("script");
    let runner = GitRunner::default();
    let mut client = Client::new(&runner, dir.path())
        .for_provider(Provider::GitLab)
        .with_program(&glab);
    client.write_timeout = std::time::Duration::from_secs(5);
    let repo = repo("git@gitlab.com:g/sub/app.git");
    let branch = Branch {
        name: "-x".into(),
        head: "-x".into(),
        head_oid: "abc".into(),
        head_remote: "origin".into(),
        head_repo: repo.clone(),
        candidates: vec![repo],
        pushed: true,
        subject: String::new(),
    };
    let new = NewReview {
        title: "--web $(touch pwned)".into(),
        body: "@/etc/passwd `id`".into(),
        base: "main".into(),
        draft: true,
    };
    assert_eq!(
        client.create(&branch, &new).await,
        Err(ReviewError::TimedOut)
    );
    let calls = std::fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert_eq!(calls.matches("-X POST").count(), 1, "{calls}");
    assert!(!calls.contains("pwned"), "{calls}");
    let body: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("body")).expect("body"))
            .expect("json");
    assert_eq!(body["title"], "Draft: --web $(touch pwned)");
    assert_eq!(body["description"], "@/etc/passwd `id`");
    assert_eq!(body["source_branch"], "-x");
}
