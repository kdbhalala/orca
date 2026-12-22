#![cfg(unix)]
use orca_git::{GitCommand, GitRunner};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[tokio::test]
async fn passive_reads_ignore_repository_fsmonitor() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-q"]);
    fs::write(root.join("file"), "initial").unwrap();
    git(&["add", "file"]);
    let script = root.join("monitor");
    fs::write(&script, "#!/bin/sh\ntouch monitor-ran\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    git(&["config", "core.fsmonitor", script.to_str().unwrap()]);
    let marker = root.join("monitor-ran");
    git(&["status", "--porcelain"]);
    assert!(marker.exists());
    fs::remove_file(&marker).unwrap();
    fs::write(
        root.join(".gitattributes"),
        "file filter=probe diff=probe\n",
    )
    .unwrap();
    git(&["config", "filter.probe.clean", "touch clean-ran && cat"]);
    git(&["config", "diff.probe.textconv", "touch textconv-ran && cat"]);
    git(&["config", "diff.external", "touch external-ran"]);
    let runner = GitRunner::default();
    for args in [
        &["status", "--porcelain=v2"][..],
        &["diff", "--no-ext-diff", "--no-textconv"],
    ] {
        fs::write(root.join("file"), "changed content").unwrap();
        let out = runner.run(GitCommand::new(root, args)).await.unwrap();
        assert!(out.success(), "{out:?}");
        assert!(!marker.exists());
        for name in ["clean-ran", "external-ran", "textconv-ran"] {
            let path = root.join(name);
            eprintln!("{} {name} {}", args[0], path.exists());
            if path.exists() {
                fs::remove_file(path).unwrap();
            }
        }
    }
}
