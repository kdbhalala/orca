//! Runs a temporary `orca-rpc` server with `orca-methods` mounted on synthetic temp fixtures
//! and replays `mobile/rpc-foundation/goldens/` through it using `rpc-golden`.
//!
//! Run with:
//! `cargo test --manifest-path rust/Cargo.toml -p orca-methods --test golden_replay -- --ignored --nocapture`

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use orca_core::models::host::{RuntimeHostDescriptor, SshTargetSummary};
use orca_core::models::workspace::RuntimeWorktreeStatus;
use orca_methods::{Deps, MethodRouter, RepoEntry, WorkspaceCatalog, WorkspaceEntry, register};
use orca_rpc::{MemoryRegistry, Server};
use orca_state::ProfileStateStore;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args([
            "-c",
            "user.name=Test User",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", dir.join("absent-global-config"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(ok, "git {args:?} failed");
}

fn seed_repo(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    fs::write(dir.join("README.md"), "# Golden Fixture\n").unwrap();
    fs::write(dir.join("src/app.ts"), "export const a = 1;\n").unwrap();
    fs::write(dir.join("alpha.ts"), "export const alpha = 1;\n").unwrap();
    fs::write(dir.join("beta.ts"), "export const beta = 2;\n").unwrap();
    fs::write(dir.join("gamma.ts"), "export const gamma = 3;\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "initial"]);
    git(dir, &["branch", "origin/main"]);
    git(dir, &["branch", "origin/dev"]);
    git(dir, &["checkout", "-q", "-b", "feature"]);
    fs::write(dir.join("src/app.ts"), "export const a = 2;\n").unwrap();
    git(dir, &["add", "src/app.ts"]);
    git(dir, &["commit", "-q", "-m", "feature commit"]);
    fs::write(dir.join("src/app.ts"), "export const a = 3;\n").unwrap();
    // Golden `session-create-markdown-name-collision.json` expects untitled.md to exist.
    fs::write(dir.join("untitled.md"), "existing\n").unwrap();
}

const IMPLEMENTED_METHODS: &[&str] = &[
    "host.platform",
    "status.get",
    "ssh.listTargetSummaries",
    "ssh.getState",
    "settings.get",
    "settings.update",
    "ui.get",
    "ui.set",
    "repo.list",
    "repo.show",
    "repo.hooks",
    "repo.baseRefDefault",
    "folderWorkspace.list",
    "projectGroup.list",
    "project.list",
    "worktree.list",
    "worktree.ps",
    "worktree.show",
    "worktree.set",
    "worktree.lineageList",
    "worktree.listRetiredNames",
    "git.status",
    "git.upstreamStatus",
    "git.localBranches",
    "git.refs",
    "git.history",
    "git.checkIgnored",
    "git.branchCompare",
    "git.diff",
    "files.list",
    "files.searchPaths",
    "files.search",
    "files.readDir",
    "files.read",
    "files.readChunk",
    "files.stat",
    "files.pathsExist",
    "files.createFile",
    "files.createDir",
    "files.delete",
    "files.rename",
    "files.copy",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "invokes rpc-golden CLI against mobile/rpc-foundation/goldens"]
async fn replay_goldens_per_method() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..");
    let goldens_dir = repo_root.join("mobile/rpc-foundation/goldens");
    let rpc_golden_bin = repo_root.join("rust/tools/rpc-golden/target/debug/rpc-golden");
    assert!(
        rpc_golden_bin.exists(),
        "build rpc-golden first: cargo build --manifest-path rust/tools/rpc-golden/Cargo.toml"
    );

    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let repo_dir = tmp.path().join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    seed_repo(&repo_dir);

    let catalog = WorkspaceCatalog::new();
    for repo_id in ["repo-1", "repo-9", "repo42"] {
        catalog.add_repo(RepoEntry {
            id: repo_id.into(),
            display_name: Some(repo_id.into()),
            path: repo_dir.clone(),
            connection_id: None,
            worktree_base_ref: Some("origin/main".into()),
            default_base_ref: Some("origin/main".into()),
            extra: Default::default(),
        });
    }
    for (wt_id, repo_id) in [
        ("A", "repo-1"),
        ("wt-files", "repo-1"),
        ("workspace-1", "repo-1"),
        ("repo-1::/w2", "repo-1"),
        ("repo-1::/work/feature", "repo-1"),
        ("repo-9::/w", "repo-9"),
        ("repo42::/p", "repo42"),
    ] {
        let mut wt = WorkspaceEntry::git(wt_id, repo_id, repo_id, wt_id, &repo_dir);
        wt.branch = Some("feature".into());
        wt.base_ref = Some("origin/main".into());
        wt.status = RuntimeWorktreeStatus::Idle;
        catalog.add_workspace(wt);
    }

    let state = ProfileStateStore::open_profile(&data_dir, "local-default")
        .await
        .unwrap();
    let deps = Deps::new("golden-rt", catalog)
        .with_state(state)
        .with_host_descriptor(RuntimeHostDescriptor {
            installation_id: "golden-inst".into(),
            machine_binding: None,
        })
        .with_ssh_targets(vec![SshTargetSummary {
            id: "ssh-1".into(),
            label: "SSH".into(),
        }]);

    let mut router = MethodRouter::new();
    register(&mut router, deps);

    let _server = Server::start(
        &data_dir,
        "golden-rt".into(),
        None,
        router,
        Arc::new(MemoryRegistry::default()),
    )
    .await
    .unwrap();
    let meta_path = data_dir.join("orca-runtime.json");

    let mut total_match = 0usize;
    let mut total_differ = 0usize;
    let mut total_unjudged = 0usize;
    for method in IMPLEMENTED_METHODS {
        let out = Command::new(&rpc_golden_bin)
            .args([
                "replay",
                goldens_dir.to_str().unwrap(),
                "--metadata",
                meta_path.to_str().unwrap(),
                "--level",
                "shape",
                "--only",
                method,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let summary = stdout.lines().last().unwrap_or("").trim();
        let parts: Vec<&str> = summary.split_whitespace().collect();
        let m: usize = parts.first().and_then(|s| s.parse().ok()).unwrap_or(0);
        let d: usize = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
        let u: usize = parts.get(4).and_then(|s| s.parse().ok()).unwrap_or(0);
        if m + d + u > 0 {
            println!("{method:28} match={m:3} differ={d:3} unjudged={u:3}");
            for line in stdout.lines().filter(|l| l.starts_with("DIFF ")) {
                println!("  {line}");
            }
        }
        total_match += m;
        total_differ += d;
        total_unjudged += u;
    }
    println!(
        "TOTAL                        match={total_match:3} differ={total_differ:3} unjudged={total_unjudged:3}"
    );
}
