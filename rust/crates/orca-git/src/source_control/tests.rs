use super::*;
use diff::{Limits, Parser};
#[cfg(unix)]
use hooks::{Hook, Phase, Policy, Workspace};
use std::fs;

#[test]
fn chunks_keep_non_utf8_and_no_newline_markers() {
    let patch=b"diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-old\n+\xff\n\\ No newline at end of file\n";
    for n in 1..=patch.len() {
        let mut parser = Parser::new(Limits::default());
        for chunk in patch.chunks(n) {
            parser.feed(chunk)
        }
        let diff = parser.finish();
        assert_eq!(diff.patch(0, 0).unwrap(), patch);
        assert_eq!(diff.files()[0].hunks[0].old, 1..2);
    }
    for limits in [
        Limits {
            bytes: patch.len() - 1,
            lines: 100,
        },
        Limits {
            bytes: 999,
            lines: 6,
        },
    ] {
        let mut parser = Parser::new(limits);
        parser.feed(patch);
        let diff = parser.finish();
        assert!(diff.truncated() && diff.patch(0, 0).is_none());
    }
}

#[tokio::test]
async fn partial_index_round_trip_preserves_unselected_hunk() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let runner = GitRunner::default();
    runner
        .run(GitCommand::new(root, ["init", "-q"]).write())
        .await
        .unwrap()
        .into_ok()
        .unwrap();
    let sc = SourceControl::new(&runner, root);
    for (key, value) in [
        ("user.name", "fixture"),
        ("user.email", "a@example.test"),
        ("commit.gpgsign", "false"),
    ] {
        sc.run(sc.cmd(&["config", key, value]).write())
            .await
            .unwrap();
    }
    let file = root.join("-file");
    let initial = (1..=30).map(|i| format!("line {i}\n")).collect::<String>();
    fs::write(&file, &initial).unwrap();
    sc.files(&["-file"], true).await.unwrap();
    sc.execute(Action::Commit {
        message: "initial",
        amend: false,
    })
    .await
    .unwrap();
    let edit = initial
        .replace("line 1\n", "first\n")
        .replace("line 30\n", "last\n");
    fs::write(&file, &edit).unwrap();
    let capped = sc
        .diff(
            None,
            false,
            Limits {
                bytes: 48,
                lines: 8,
            },
        )
        .await
        .unwrap();
    assert!(capped.truncated());
    let diff = sc
        .diff(Some("-file"), false, Limits::default())
        .await
        .unwrap();
    assert_eq!(diff.files()[0].hunks.len(), 2);
    sc.hunk(&diff, 0, 1, true).await.unwrap();
    let staged = sc.run(sc.cmd(&["show", ":-file"])).await.unwrap();
    assert_eq!(
        staged.stdout_lossy(),
        initial.replace("line 30\n", "last\n")
    );
    let index = sc.diff(None, true, Limits::default()).await.unwrap();
    sc.hunk(&index, 0, 0, false).await.unwrap();
    assert_eq!(
        sc.run(sc.cmd(&["show", ":-file"]))
            .await
            .unwrap()
            .stdout_lossy(),
        initial
    );
    assert_eq!(fs::read_to_string(file).unwrap(), edit);
    assert!(matches!(
        sc.execute(Action::Commit {
            message: "empty",
            amend: false
        })
        .await,
        Err(Error::Exit {
            kind: Failure::Empty,
            code: Some(1),
            ..
        })
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn unapproved_or_failed_shared_hook_cannot_run_local_followup() {
    let yaml = "scripts:\n  setup: |\n    echo \"$ORCA_WORKSPACE_ID\" > id\n    false\n";
    let resolve = |approved| {
        Hook::resolve(
            Phase::Setup,
            Some("touch unexpected"),
            yaml,
            approved,
            Some(Policy::Both),
        )
    };
    assert!(resolve(Some("previous")).is_err());
    let hook = resolve(Some(yaml)).unwrap().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let runner = GitRunner::default();
    let sc = SourceControl::new(&runner, tmp.path());
    let w = Workspace {
        root: "root",
        path: "folder",
        name: "name",
        id: "42",
    };
    assert!(sc.run_hook(&hook, &w).await.is_err());
    assert_eq!(fs::read_to_string(tmp.path().join("id")).unwrap(), "42\n");
    assert!(!tmp.path().join("unexpected").exists());
}

#[tokio::test]
async fn conflict_resolution_is_limited_to_the_unmerged_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let runner = GitRunner::default();
    runner
        .run(GitCommand::new(root, ["init", "-q"]).write())
        .await
        .unwrap()
        .into_ok()
        .unwrap();
    let sc = SourceControl::new(&runner, root);
    for args in [
        vec!["config", "user.name", "fixture"],
        vec!["config", "user.email", "a@example.test"],
        vec!["config", "commit.gpgsign", "false"],
        vec!["symbolic-ref", "HEAD", "refs/heads/main"],
    ] {
        sc.run(sc.cmd(&args).write()).await.unwrap();
    }
    let file = root.join("file");
    for (branch, message) in [("", "base"), ("feature", "theirs"), ("main", "ours")] {
        if !branch.is_empty() {
            let args = if branch == "feature" {
                vec!["checkout", "-b", branch]
            } else {
                vec!["checkout", branch]
            };
            sc.run(sc.cmd(&args).write()).await.unwrap();
        }
        fs::write(&file, message).unwrap();
        sc.files(&["file"], true).await.unwrap();
        sc.execute(Action::Commit {
            message,
            amend: false,
        })
        .await
        .unwrap();
    }
    assert!(matches!(
        sc.execute(Action::CherryPick("feature")).await,
        Err(Error::Exit {
            kind: Failure::Conflict,
            ..
        })
    ));
    sc.resolve("file", Resolution::Theirs).await.unwrap();
    assert!(sc.resolve("file", Resolution::Delete).await.is_err());
    sc.execute(Action::Continue(Operation::CherryPick))
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), "theirs");
}
