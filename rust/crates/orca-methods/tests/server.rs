//! Integration tests for `orca-methods` mounted on a real `orca-rpc::Server`.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use orca_core::models::host::{RuntimeHostDescriptor, SshTargetSummary};
use orca_core::models::workspace::{FolderWorkspace, ProjectGroup, RuntimeWorktreeStatus};
use orca_methods::{Deps, MethodRouter, RepoEntry, WorkspaceCatalog, WorkspaceEntry, register};
use orca_rpc::{MemoryRegistry, Server};
use orca_state::ProfileStateStore;
use serde_json::{Value, json};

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

struct TestFixture {
    _tmp: tempfile::TempDir,
    _server: Server,
    endpoint: String,
    token: String,
    repo_dir: std::path::PathBuf,
    folder_dir: std::path::PathBuf,
}

impl TestFixture {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let repo_dir = tmp.path().join("repo");
        let folder_dir = tmp.path().join("folder");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(repo_dir.join("src")).unwrap();
        fs::create_dir_all(&folder_dir).unwrap();

        git(&repo_dir, &["init", "-q"]);
        git(&repo_dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        fs::write(repo_dir.join("README.md"), "# Hello Orca\n").unwrap();
        fs::write(repo_dir.join("src/app.ts"), "export const x = 42;\n").unwrap();
        fs::write(repo_dir.join(".gitignore"), "ignored.log\n").unwrap();
        fs::write(repo_dir.join("ignored.log"), "secret\n").unwrap();
        fs::write(repo_dir.join("bin.dat"), b"abc\0def").unwrap();
        git(&repo_dir, &["add", "README.md", "src/app.ts", ".gitignore"]);
        git(&repo_dir, &["commit", "-q", "-m", "initial commit"]);
        git(&repo_dir, &["branch", "feature"]);
        git(&repo_dir, &["checkout", "-q", "feature"]);
        fs::write(repo_dir.join("src/app.ts"), "export const x = 99;\n").unwrap();
        git(&repo_dir, &["add", "src/app.ts"]);
        git(&repo_dir, &["commit", "-q", "-m", "update x"]);
        fs::write(repo_dir.join("src/app.ts"), "export const x = 100;\n").unwrap();
        fs::write(repo_dir.join("untracked.txt"), "new file\n").unwrap();

        fs::write(folder_dir.join("notes.md"), "folder workspace\n").unwrap();

        let catalog = WorkspaceCatalog::new();
        catalog.add_repo(RepoEntry {
            id: "repo-1".into(),
            display_name: Some("Fixture Repo".into()),
            path: repo_dir.clone(),
            connection_id: None,
            worktree_base_ref: Some("main".into()),
            default_base_ref: Some("main".into()),
            extra: Default::default(),
        });
        let mut wt = WorkspaceEntry::git("repo-1::wt", "repo-1", "Fixture Repo", "Main", &repo_dir);
        wt.branch = Some("feature".into());
        wt.base_ref = Some("main".into());
        wt.status = RuntimeWorktreeStatus::Idle;
        catalog.add_workspace(wt);
        catalog.add_workspace(WorkspaceEntry::folder(
            "folder-1",
            "grp-1",
            "Notes Folder",
            &folder_dir,
        ));
        catalog.add_folder_workspace(FolderWorkspace {
            id: "folder-1".into(),
            project_group_id: "grp-1".into(),
            project_id: None,
            name: "Notes Folder".into(),
            folder_path: folder_dir.to_string_lossy().into_owned(),
            connection_id: Some(None),
            execution_host_id: None,
            is_archived: false,
            is_unread: false,
            is_pinned: false,
            extra: Default::default(),
        });
        catalog.add_project_group(ProjectGroup {
            id: "grp-1".into(),
            name: "Default".into(),
            parent_path: None,
            parent_group_id: None,
            created_from: "manual".into(),
            is_collapsed: false,
            extra: Default::default(),
        });

        let state = ProfileStateStore::open_profile(&data_dir, "local-default")
            .await
            .unwrap();
        let deps = Deps::new("test-rt", catalog)
            .with_state(state.clone())
            .with_host_descriptor(RuntimeHostDescriptor {
                installation_id: "inst-1".into(),
                machine_binding: None,
            })
            .with_ssh_targets(vec![SshTargetSummary {
                id: "ssh-1".into(),
                label: "Remote".into(),
            }]);

        let mut router = MethodRouter::new();
        register(&mut router, deps);

        let server = Server::start(
            &data_dir,
            "test-rt".into(),
            None,
            router,
            Arc::new(MemoryRegistry::default()),
        )
        .await
        .unwrap();

        let meta: Value =
            serde_json::from_slice(&fs::read(data_dir.join("orca-runtime.json")).unwrap()).unwrap();
        let endpoint = meta["transports"][0]["endpoint"]
            .as_str()
            .unwrap()
            .to_owned();
        let token = meta["authToken"].as_str().unwrap().to_owned();

        Self {
            _tmp: tmp,
            _server: server,
            endpoint,
            token,
            repo_dir,
            folder_dir,
        }
    }

    fn call(&self, method: &str, params: Value) -> Value {
        let req = json!({
            "id": "r1",
            "authToken": self.token,
            "method": method,
            "params": params,
        });
        let (mut rd, mut wr) = open_local(&self.endpoint);
        writeln!(wr, "{req}").unwrap();
        wr.flush().unwrap();
        let mut line = String::new();
        rd.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

#[cfg(unix)]
fn open_local(path: &str) -> (Box<dyn BufRead>, Box<dyn Write>) {
    let s = std::os::unix::net::UnixStream::connect(path).unwrap();
    (
        Box::new(BufReader::new(s.try_clone().unwrap())),
        Box::new(s),
    )
}

#[cfg(windows)]
fn open_local(path: &str) -> (Box<dyn BufRead>, Box<dyn Write>) {
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    (
        Box::new(BufReader::new(f.try_clone().unwrap())),
        Box::new(f),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_phase1_methods() {
    let fx = TestFixture::new().await;

    // Host & status
    let plat = fx.call("host.platform", Value::Null);
    assert_eq!(plat["ok"], true);
    assert!(plat["result"]["platform"].is_string());

    let probe = fx.call("status.get", json!({ "probe": true }));
    assert_eq!(probe["ok"], true);
    assert_eq!(probe["result"]["runtimeId"], "test-rt");

    let status = fx.call("status.get", Value::Null);
    assert_eq!(status["ok"], true);
    assert_eq!(
        status["result"]["hostDescriptor"]["installationId"],
        "inst-1"
    );

    let ssh = fx.call("ssh.listTargetSummaries", Value::Null);
    assert_eq!(ssh["ok"], true);
    assert_eq!(ssh["result"]["targets"][0]["id"], "ssh-1");

    // Settings & UI persisted via orca-state
    let s0 = fx.call("settings.get", Value::Null);
    assert_eq!(s0["ok"], true);
    let s1 = fx.call(
        "settings.update",
        json!({ "defaultTuiAgent": "codex", "disabledTuiAgents": ["claude"] }),
    );
    assert_eq!(s1["ok"], true);
    let s2 = fx.call("settings.get", Value::Null);
    assert_eq!(s2["result"]["settings"]["defaultTuiAgent"], "codex");

    let u0 = fx.call("ui.get", Value::Null);
    assert_eq!(u0["ok"], true);
    assert_eq!(u0["result"]["ui"], json!({}));
    let u1 = fx.call("ui.set", json!({ "sidebarOpen": false, "theme": "dark" }));
    assert_eq!(u1["ok"], true);
    assert_eq!(u1["result"]["ui"]["sidebarOpen"], false);
    let u2 = fx.call("ui.set", json!({ "theme": Value::Null }));
    assert_eq!(u2["ok"], true);
    assert!(u2["result"]["ui"].get("theme").is_none());
    let u3 = fx.call("ui.get", Value::Null);
    assert_eq!(u3["result"]["ui"]["sidebarOpen"], false);

    // Workspaces & repos
    assert_eq!(
        fx.call("repo.list", Value::Null)["result"]["repos"][0]["id"],
        "repo-1"
    );
    assert_eq!(
        fx.call("repo.baseRefDefault", json!({ "repo": "id:repo-1" }))["result"]["defaultBaseRef"],
        "main"
    );
    assert_eq!(
        fx.call("repo.hooks", json!({ "repo": "id:repo-1" }))["result"]["hasHooksFile"],
        false
    );
    assert_eq!(
        fx.call("folderWorkspace.list", Value::Null)["result"]["folderWorkspaces"][0]["id"],
        "folder-1"
    );
    assert_eq!(
        fx.call("projectGroup.list", Value::Null)["result"]["groups"][0]["id"],
        "grp-1"
    );
    assert_eq!(
        fx.call("worktree.list", json!({ "repo": "id:repo-1" }))["result"]["totalCount"],
        1
    );
    assert_eq!(
        fx.call("worktree.ps", json!({ "limit": 100 }))["result"]["totalCount"],
        2
    );
    assert_eq!(
        fx.call("worktree.show", json!({ "worktree": "id:repo-1::wt" }))["result"]["worktree"]["displayName"],
        "Main"
    );
    assert_eq!(
        fx.call(
            "worktree.set",
            json!({ "worktree": "id:repo-1::wt", "linkedPR": 42 })
        )["result"]["ok"],
        true
    );
    assert_eq!(
        fx.call("worktree.show", json!({ "worktree": "id:repo-1::wt" }))["result"]["worktree"]["linkedPR"],
        42
    );

    // Git
    let gs = fx.call("git.status", json!({ "worktree": "id:repo-1::wt" }));
    assert_eq!(gs["ok"], true, "git.status failed: {gs}");
    assert_eq!(gs["result"]["branch"], "feature");
    let entries = gs["result"]["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["path"] == "src/app.ts"));
    assert!(entries.iter().any(|e| e["path"] == "untracked.txt"));

    let folder_git = fx.call("git.status", json!({ "worktree": "id:folder-1" }));
    assert_eq!(folder_git["ok"], false);
    assert_eq!(folder_git["error"]["code"], "invalid_argument");

    let branches = fx.call("git.localBranches", json!({ "worktree": "id:repo-1::wt" }));
    assert_eq!(branches["ok"], true);
    let bnames: Vec<_> = branches["result"]["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(bnames.contains(&"main") && bnames.contains(&"feature"));

    let hist = fx.call(
        "git.history",
        json!({ "worktree": "id:repo-1::wt", "limit": 5 }),
    );
    assert_eq!(hist["ok"], true);
    assert_eq!(hist["result"]["commits"].as_array().unwrap().len(), 2);

    let cmp = fx.call(
        "git.branchCompare",
        json!({ "worktree": "id:repo-1::wt", "baseRef": "main" }),
    );
    assert_eq!(cmp["ok"], true, "branchCompare failed: {cmp}");
    assert_eq!(cmp["result"]["summary"]["commitsAhead"], 1);
    assert_eq!(cmp["result"]["entries"][0]["path"], "src/app.ts");

    let ign = fx.call(
        "git.checkIgnored",
        json!({ "worktree": "id:repo-1::wt", "paths": ["ignored.log", "README.md"] }),
    );
    assert_eq!(ign["ok"], true);
    assert_eq!(ign["result"], json!(["ignored.log"]));

    // Files
    let fl = fx.call("files.list", json!({ "worktree": "id:repo-1::wt" }));
    assert_eq!(fl["ok"], true);
    assert!(
        fl["result"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["relativePath"] == "README.md")
    );

    let rd_all = fx.call(
        "files.readDir",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "" }),
    );
    assert_eq!(rd_all["ok"], true);
    assert!(rd_all["result"].is_array());
    assert_eq!(rd_all["result"][0]["isDirectory"], true);

    let rd_page = fx.call(
        "files.readDir",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "", "limit": 2 }),
    );
    assert_eq!(rd_page["ok"], true);
    assert_eq!(rd_page["result"]["entries"].as_array().unwrap().len(), 2);
    assert_eq!(rd_page["result"]["hasMore"], true);

    let read = fx.call(
        "files.read",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "README.md" }),
    );
    assert_eq!(read["ok"], true);
    assert_eq!(read["result"]["content"], "# Hello Orca\n");

    let bin = fx.call(
        "files.read",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "bin.dat" }),
    );
    assert_eq!(bin["ok"], false);

    let traversal = fx.call(
        "files.read",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "../folder/notes.md" }),
    );
    assert_eq!(traversal["ok"], false);
    assert_eq!(traversal["error"]["code"], "invalid_argument");

    let chunk = fx.call(
        "files.readChunk",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "README.md", "offset": 2, "length": 5 }),
    );
    assert_eq!(chunk["result"]["content"], "Hello");

    let stat = fx.call(
        "files.stat",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "README.md" }),
    );
    assert_eq!(stat["result"]["isDirectory"], false);
    assert!(stat["result"]["size"].as_u64().unwrap() > 0);

    let exists = fx.call(
        "files.pathsExist",
        json!({ "worktree": "id:repo-1::wt", "relativePaths": ["README.md", "nope.txt"] }),
    );
    assert_eq!(exists["result"][0]["exists"], true);
    assert_eq!(exists["result"][1]["exists"], false);

    let sp = fx.call(
        "files.searchPaths",
        json!({ "worktree": "id:repo-1::wt", "query": "app", "limit": 10 }),
    );
    assert_eq!(sp["ok"], true);
    assert!(
        sp["result"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["relativePath"] == "src/app.ts")
    );

    // Mutations matching golden session-create-markdown-name-collision.json
    let c1 = fx.call(
        "files.createFile",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "untitled.md" }),
    );
    assert_eq!(c1["ok"], true);
    assert_eq!(c1["result"]["created"], true);
    let c2 = fx.call(
        "files.createFile",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "untitled.md" }),
    );
    assert_eq!(c2["ok"], false);
    assert_eq!(c2["error"]["code"], "file_exists");

    assert_eq!(
        fx.call("files.rename", json!({ "worktree": "id:repo-1::wt", "oldRelativePath": "untitled.md", "newRelativePath": "renamed.md" }))["ok"],
        true
    );
    assert_eq!(
        fx.call("files.copy", json!({ "worktree": "id:repo-1::wt", "sourceRelativePath": "renamed.md", "destinationRelativePath": "copied.md" }))["ok"],
        true
    );
    assert_eq!(
        fx.call(
            "files.delete",
            json!({ "worktree": "id:repo-1::wt", "relativePath": "copied.md" })
        )["ok"],
        true
    );
    assert_eq!(
        fx.call(
            "files.delete",
            json!({ "worktree": "id:repo-1::wt", "relativePath": "renamed.md" })
        )["ok"],
        true
    );

    // Watcher stubs pending T25
    assert_eq!(
        fx.call("files.watch", json!({ "worktree": "id:repo-1::wt" }))["error"]["code"],
        "method_not_supported"
    );
    assert_eq!(
        fx.call("files.unwatch", json!({ "subscriptionId": "s1" }))["error"]["code"],
        "method_not_supported"
    );

    // Folder workspace file read still works
    let f_read = fx.call(
        "files.read",
        json!({ "worktree": "id:folder-1", "relativePath": "notes.md" }),
    );
    assert_eq!(f_read["result"]["content"], "folder workspace\n");

    // Touch fields to avoid dead_code warnings
    let _ = (&fx.repo_dir, &fx.folder_dir);

    // Confirm settings, ui, and worktreeMeta were actually written to profile-state.db.
    let reopen = ProfileStateStore::open_read_only(
        orca_state::profile_state_db_file(&fx._tmp.path().join("data"), "local-default"),
        "local-default",
        true,
    )
    .await
    .unwrap();
    let (_, persisted_settings) = reopen.read_settings().await.unwrap();
    assert_eq!(
        persisted_settings.unwrap().default_tui_agent.as_deref(),
        Some("codex")
    );
    let (_, persisted_ui) = reopen.read_domain_json("ui").await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&persisted_ui).unwrap()["sidebarOpen"],
        false
    );
    let (_, persisted_meta) = reopen
        .read_domain_json("worktreeMeta")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&persisted_meta).unwrap()["repo-1::wt"]["linkedPR"],
        42
    );
    reopen.close().await.unwrap();

    // Benchmark: git.status & worktree.list round-trip latency (target < 5 ms local)
    let _ = fx.call("git.status", json!({ "worktree": "id:repo-1::wt" }));
    let _ = fx.call("worktree.list", json!({ "repo": "id:repo-1" }));
    let mut git_times = Vec::with_capacity(20);
    let mut wt_times = Vec::with_capacity(20);
    for _ in 0..20 {
        let t = Instant::now();
        assert_eq!(
            fx.call("git.status", json!({ "worktree": "id:repo-1::wt" }))["ok"],
            true
        );
        git_times.push(t.elapsed().as_secs_f64() * 1000.0);

        let t = Instant::now();
        assert_eq!(
            fx.call("worktree.list", json!({ "repo": "id:repo-1" }))["ok"],
            true
        );
        wt_times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    git_times.sort_by(f64::total_cmp);
    wt_times.sort_by(f64::total_cmp);
    eprintln!(
        "bench: git.status median={:.2}ms p95={:.2}ms | worktree.list median={:.2}ms p95={:.2}ms",
        git_times[10], git_times[19], wt_times[10], wt_times[19]
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_symlink_ancestor_and_leaf_escape_on_write_and_copy() {
    let fx = TestFixture::new().await;
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.txt");
    fs::write(&victim, "original").unwrap();

    // Symlinked ancestor pointing outside the workspace (non-existent child subdir under it).
    let link_dir = fx.repo_dir.join("escape-dir");
    std::os::unix::fs::symlink(outside.path(), &link_dir).unwrap();
    let create_nested = fx.call(
        "files.createFile",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "escape-dir/sub/pwn.txt" }),
    );
    assert_eq!(create_nested["ok"], false);
    assert_eq!(create_nested["error"]["code"], "invalid_argument");
    assert!(!outside.path().join("sub/pwn.txt").exists());

    // Symlinked leaf pointing at an existing file outside the workspace.
    let link_leaf = fx.repo_dir.join("escape-leaf.txt");
    std::os::unix::fs::symlink(&victim, &link_leaf).unwrap();
    let copy_leaf = fx.call(
        "files.copy",
        json!({
            "worktree": "id:repo-1::wt",
            "sourceRelativePath": "README.md",
            "destinationRelativePath": "escape-leaf.txt"
        }),
    );
    assert_eq!(copy_leaf["ok"], false);
    assert_eq!(copy_leaf["error"]["code"], "invalid_argument");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "original");

    // In-workspace symlink leaf must also be rejected on copy.
    let in_ws_link = fx.repo_dir.join("local-link.txt");
    std::os::unix::fs::symlink(fx.repo_dir.join("README.md"), &in_ws_link).unwrap();
    let copy_local_link = fx.call(
        "files.copy",
        json!({
            "worktree": "id:repo-1::wt",
            "sourceRelativePath": "untracked.txt",
            "destinationRelativePath": "local-link.txt"
        }),
    );
    assert_eq!(copy_local_link["ok"], false);
    assert_eq!(copy_local_link["error"]["code"], "invalid_argument");
    assert_eq!(
        fs::read_to_string(fx.repo_dir.join("README.md")).unwrap(),
        "# Hello Orca\n"
    );

    // Dangling symlink ancestor must also be rejected.
    let dangling = fx.repo_dir.join("dangling");
    std::os::unix::fs::symlink(outside.path().join("missing-dir"), &dangling).unwrap();
    let create_dangling = fx.call(
        "files.createDir",
        json!({ "worktree": "id:repo-1::wt", "relativePath": "dangling/child" }),
    );
    assert_eq!(create_dangling["ok"], false);
    assert_eq!(create_dangling["error"]["code"], "invalid_argument");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_git_history_base_ref_starting_with_dash() {
    let fx = TestFixture::new().await;
    let res = fx.call(
        "git.history",
        json!({ "worktree": "id:repo-1::wt", "baseRef": "--output=/tmp/should-not-exist" }),
    );
    assert_eq!(res["ok"], false);
    assert_eq!(res["error"]["code"], "invalid_argument");
}

#[tokio::test]
async fn quick_command_edits_preserve_other_settings_and_hidden_commands() {
    use orca_rpc::{Caller, Device, Scope};
    let tmp = tempfile::tempdir().unwrap();
    let store = ProfileStateStore::open_profile(tmp.path(), "quick-commands")
        .await
        .unwrap();
    let (rev, _) = store.read_settings().await.unwrap();
    let hidden = json!({"id":"private","label":"long","action":"agent-prompt","agent":"codex","prompt":"a".repeat(6001)});
    let settings = serde_json::from_value(
        json!({"defaultTuiAgent":"claude","terminalQuickCommands":[hidden]}),
    )
    .unwrap();
    store.write_settings(rev, &settings).await.unwrap();
    let mut router = MethodRouter::new();
    register(
        &mut router,
        Deps::new("test", WorkspaceCatalog::new()).with_state(store.clone()),
    );
    let mobile = Caller::Paired(Device {
        id: "phone".into(),
        scope: Scope::Mobile,
    });
    let edit = |id: &str| json!({"mutation":{"type":"upsert","command":{"id":id,"label":" build ","command":"pnpm build","appendEnter":true}}});
    let method = "settings.updateTerminalQuickCommands";
    assert!(
        router
            .dispatch(method, edit("private"), mobile.clone())
            .await
            .is_err()
    );
    let reply = router
        .dispatch(method, edit("build"), mobile)
        .await
        .unwrap();
    let build = json!({"id":"build","label":"build","command":"pnpm build","appendEnter":true});
    assert_eq!(reply, json!({"terminalQuickCommands":[build]}));
    let (_, saved) = store.read_settings().await.unwrap();
    assert_eq!(
        serde_json::to_value(saved).unwrap(),
        json!({"defaultTuiAgent":"claude","terminalQuickCommands":[hidden,build]})
    );
}
