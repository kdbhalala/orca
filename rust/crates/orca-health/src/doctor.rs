use super::*;
use serde_json::{Value, json};
use std::{fs, io::Read};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    worktree_path: PathBuf,
    pub ok: bool,
    checks: Vec<Value>,
}
impl Report {
    fn add(&mut self, category: &str, id: &str, status: &str, message: &str, fix: &str) {
        self.ok &= status != "fail";
        let mut check = json!({ "category":category,"id":id,"status":status,"message":message });
        if !fix.is_empty() {
            check["remediation"] = json!(fix)
        }
        self.checks.push(check);
    }
    pub fn text(&self) -> String {
        let mut lines = vec![format!("path: {}", self.worktree_path.display())];
        for check in &self.checks {
            let get = |k: &str| check[k].as_str().unwrap_or_default();
            lines.push(format!(
                "{:4} {}: {}",
                get("status").to_uppercase(),
                get("id"),
                get("message")
            ));
            lines.extend(get("remediation").lines().map(|s| format!("     {s}")));
        }
        let count = |k: &str| self.checks.iter().filter(|v| v["status"] == k).count();
        let w = count("warn");
        lines.push(format!(
            "{} passed, {w} warning{}, {} failed",
            count("pass"),
            if w == 1 { "" } else { "s" },
            count("fail")
        ));
        lines.join("\n")
    }
}
fn read(path: &Path) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 1048576 {
        return None;
    }
    let mut s = String::new();
    fs::File::open(path)
        .ok()?
        .take(1048577)
        .read_to_string(&mut s)
        .ok()?;
    (s.len() <= 1048576).then_some(s)
}
fn requirements(root: &Path) -> Vec<(&'static str, &'static str)> {
    let mut result = Vec::new();
    let has = |f: &str| root.join(f).is_file();
    if let Some(pkg) = read(&root.join("package.json"))
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_object)
    {
        let named = pkg["packageManager"]
            .as_str()
            .and_then(|s| s.split('@').next());
        let mut managers = vec![];
        for (file, manager) in [
            ("pnpm-lock.yaml", "pnpm"),
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
            ("yarn.lock", "yarn"),
            ("package-lock.json", "npm"),
            ("npm-shrinkwrap.json", "npm"),
        ] {
            if named == Some(manager) {
                managers = vec![(manager, "package.json")];
                break;
            }
            if has(file) && !managers.iter().any(|(m, _)| *m == manager) {
                managers.push((manager, file))
            }
        }
        if managers.len() <= 1 {
            let entry = managers.first().copied().unwrap_or(("npm", "package.json"));
            if entry.0 != "bun" {
                result.push(("node", "package.json"))
            }
            result.push(entry)
        }
    }
    for (f, tool) in [
        ("Cargo.toml", "cargo"),
        ("go.mod", "go"),
        ("uv.lock", "uv"),
        ("Gemfile", "bundle"),
    ] {
        if has(f) {
            result.push((tool, f))
        }
    }
    if !has("uv.lock")
        && let Some(f) = ["pyproject.toml", "requirements.txt"]
            .into_iter()
            .find(|f| has(f))
    {
        result.push((if cfg!(windows) { "python" } else { "python3" }, f))
    }
    result
}

#[cfg(unix)]
fn free(root: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(root).ok()?;
    s.f_bavail.checked_mul(s.f_frsize)
}
#[cfg(windows)]
fn free(root: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<_> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    // SAFETY: The path is terminated and available is writable for the duration of the call.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}
impl Host {
    pub fn doctor(&self, path: &Path) -> Report {
        self.inspect(path, false)
    }
    pub fn doctor_with_setup(&self, path: &Path) -> Report {
        self.inspect(path, true)
    }
    fn inspect(&self, path: &Path, execute: bool) -> Report {
        let mut r = Report {
            worktree_path: path.into(),
            ok: true,
            checks: vec![],
        };
        if !path.is_dir() {
            r.add(
                "workspace",
                "workspace.path",
                "fail",
                &format!("Path is not a directory: {}", path.display()),
                "Run the doctor from the workspace checkout, or pass --path.",
            );
            return r;
        }
        let git = self.find("git");
        let mut common = None;
        let mut checkout_error = false;
        if let Some(bin) = &git {
            r.add("tools", "tool.git", "pass", "git is installed.", "");
            let out = self.run(
                bin,
                &[
                    "-c",
                    "core.fsmonitor=false",
                    "rev-parse",
                    "--is-inside-work-tree",
                    "--show-toplevel",
                    "--git-common-dir",
                ],
                Some(path),
            );
            if let Some(o) = out.filter(|o| o.exit_code == Some(0) && !o.stdout_truncated) {
                let text = String::from_utf8_lossy(&o.stdout);
                let mut lines = text.lines();
                if let (Some("true"), Some(top), Some(dir)) =
                    (lines.next(), lines.next(), lines.next())
                    && Path::new(top).is_absolute()
                    && (path.starts_with(top)
                        || path.canonicalize().is_ok_and(|p| p.starts_with(top)))
                {
                    r.worktree_path = top.into();
                    common = Some(path.join(dir));
                }
            } else {
                checkout_error = path.ancestors().any(|p| p.join(".git").exists())
            }
        } else {
            r.add(
                "tools",
                "tool.git",
                "fail",
                "git is not on PATH.",
                "Install git in the environment image.",
            )
        }
        let root = r.worktree_path.clone();
        let needs = requirements(&root);
        for &(tool, file) in &needs {
            let id = format!("tool.{tool}");
            if self.find(tool).is_some() {
                r.add(
                    "tools",
                    &id,
                    "pass",
                    &format!("{tool} is installed (needed by {file})."),
                    "",
                )
            } else {
                r.add(
                    "tools",
                    &id,
                    "fail",
                    &format!("{tool} is not on PATH, but {file} needs it."),
                    &format!("Install {tool} in the environment image or setup script."),
                )
            }
        }
        let agents = self.agents();
        if agents.is_empty() {
            r.add(
                "agents",
                "agent.cli",
                "warn",
                "No coding-agent CLI was found on PATH.",
                "Install the agent you run here (for example claude or codex).",
            )
        }
        let mut others = vec![];
        for a in agents {
            let name = a.spec.display_name;
            let (verb, login) = match a.spec.id {
                "claude" => ("auth", "claude auth login"),
                "codex" => ("login", "codex login --device-auth"),
                _ => {
                    others.push(name);
                    continue;
                }
            };
            let id = format!("agent.{}", a.spec.id);
            let out = self.run(&a.path, &[verb, "status"], None);
            if out.as_ref().is_some_and(|o| signed_in(a.spec.id, o)) {
                r.add(
                    "agents",
                    &id,
                    "pass",
                    &format!("{name} is installed and signed in."),
                    "",
                )
            } else {
                let suffix = if out.is_some_and(|o| o.timed_out) {
                    ", but its sign-in check timed out."
                } else {
                    " but not signed in."
                };
                r.add(
                    "agents",
                    &id,
                    "warn",
                    &format!("{name} is installed{suffix}"),
                    &format!("Run `{login}` in this environment."),
                );
            }
        }
        if !others.is_empty() {
            r.add(
                "agents",
                "agent.cli",
                "pass",
                &format!("Also installed: {}.", others.join(", ")),
                "",
            )
        }
        let mut launched = false;
        if let Some(bin) = git {
            if checkout_error {
                r.add(
                    "git",
                    "git.repo",
                    "fail",
                    "Git cannot read this checkout.",
                    "Fix the repository before agents use it.",
                )
            } else if common.is_none() {
                r.add(
                    "git",
                    "git.repo",
                    "pass",
                    "Not a Git checkout; Git checks skipped.",
                    "",
                )
            } else {
                let git = |args: &[&str]| {
                    self.run(&bin, args, Some(&root))
                        .filter(|o| o.exit_code == Some(0) && !o.stdout_truncated)
                };
                if let Some(paths) = git(&[
                    "rev-parse",
                    "--git-path",
                    "orca/setup-runner.sh",
                    "--git-path",
                    "orca/setup-runner.cmd",
                ]) {
                    launched = String::from_utf8_lossy(&paths.stdout)
                        .lines()
                        .any(|p| root.join(p).is_file())
                }
                self.remote_checks(&bin, &root, &mut r);
            }
        }
        let script = read(&root.join("orca.yaml"))
            .and_then(|s| serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&s).ok())
            .and_then(|v| v["scripts"]["setup"].as_str().map(|s| s.trim().to_owned()))
            .filter(|s| !s.is_empty());
        match script {
            None if needs.is_empty() => {
                r.add(
                    "setup",
                    "setup.script",
                    "pass",
                    "No setup script is configured.",
                    "",
                );
            }
            None => {
                r.add(
                    "setup",
                    "setup.script",
                    "warn",
                    "orca.yaml has no setup script.",
                    "Add scripts.setup to orca.yaml so new workspaces install dependencies.",
                );
            }
            Some(script) if execute => {
                let primary = common.as_deref().and_then(Path::parent).unwrap_or(&root);
                let result = self.setup(&root, primary, &script);
                if result
                    .as_ref()
                    .is_some_and(|o| o.exit_code == Some(0) && !o.timed_out)
                {
                    r.add(
                        "setup",
                        "setup.run",
                        "pass",
                        "Setup script ran and exited 0.",
                        "",
                    );
                } else {
                    let msg = if result.as_ref().is_some_and(|o| o.timed_out) {
                        "Setup script did not finish in time.".to_owned()
                    } else {
                        let code = result
                            .and_then(|o| o.exit_code)
                            .map_or("unknown".into(), |c| c.to_string());
                        format!("Setup script exited with code {code}.")
                    };
                    r.add(
                        "setup",
                        "setup.run",
                        "fail",
                        &msg,
                        "Fix scripts.setup in orca.yaml, then re-run.",
                    );
                }
            }
            Some(_) if launched => {
                r.add("setup", "setup.run", "pass",
                    "Setup script is configured and has run here. Use --run-setup to check its exit code.", "");
            }
            Some(_) => {
                r.add(
                    "setup",
                    "setup.run",
                    "warn",
                    "Setup script is configured but has not run here.",
                    "Re-run the doctor with --run-setup to run it and check the result.",
                );
            }
        }
        const GIB: u64 = 1 << 30;
        if let Some(bytes) = free(&root) {
            let label = format!("{:.1} GB free.", bytes as f64 / GIB as f64);
            if bytes < GIB {
                r.add(
                    "disk",
                    "disk.free",
                    "fail",
                    &format!("Only {label}"),
                    "Grow the disk or clean caches; installs and builds will fail.",
                )
            } else if bytes < 5 * GIB {
                r.add(
                    "disk",
                    "disk.free",
                    "warn",
                    &format!("Only {label}"),
                    "Consider a larger disk; dependency installs can need several GB.",
                )
            } else {
                r.add("disk", "disk.free", "pass", &label, "")
            }
        } else {
            r.add(
                "disk",
                "disk.free",
                "warn",
                "Could not read free disk space.",
                "",
            )
        }
        r
    }
    fn setup(&self, root: &Path, primary: &Path, script: &str) -> Option<ProcessOutput> {
        let bash = !cfg!(windows) || script.starts_with("#!");
        let runner = self.cwd.path().join(if bash {
            "setup-runner.sh"
        } else {
            "setup-runner.cmd"
        });
        let body = if bash {
            format!("set -e\n{}\n", script.replace("\r\n", "\n"))
        } else {
            format!("@echo off\r\n{script}\r\n")
        };
        fs::write(&runner, body).ok()?;
        let mut spec = if bash {
            ProcessSpec::new(self.find("bash")?.to_str()?, [runner.to_str()?])
        } else {
            ProcessSpec::new(runner.to_str()?, [] as [&str; 0])
        };
        spec.cwd = Some(root.into());
        let name = root.file_name()?.to_str()?;
        for (key, value) in [
            ("PATH", self.path.to_str()?),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GCM_INTERACTIVE", "Never"),
            ("ORCA_ROOT_PATH", primary.to_str()?),
            ("CONDUCTOR_ROOT_PATH", primary.to_str()?),
            ("GHOSTX_ROOT_PATH", primary.to_str()?),
            ("ORCA_WORKTREE_PATH", root.to_str()?),
            ("CONDUCTOR_WORKSPACE_PATH", root.to_str()?),
            ("ORCA_WORKSPACE_NAME", name),
            ("CONDUCTOR_WORKSPACE_NAME", name),
        ] {
            spec.env.push((key.into(), value.into()))
        }
        spec.timeout = Some(Duration::from_secs(1800));
        spec.new_session = true;
        spec.max_stdout_bytes = 256 * 1024;
        spec.max_stderr_bytes = 256 * 1024;
        run_bounded_blocking(spec).ok()
    }
}

impl Host {
    fn remote_checks(&self, bin: &Path, root: &Path, r: &mut Report) {
        let local = |args: &[&str]| {
            let o = self.run(bin, args, Some(root))?;
            if o.exit_code != Some(0) || o.stdout_truncated {
                return None;
            }
            let text = String::from_utf8(o.stdout).ok()?;
            let text = text.trim();
            (!text.is_empty() && text != ".").then(|| text.to_owned())
        };
        let config = |key: &str| local(&["config", "--local", "--no-includes", "--get", key]);
        let branch = local(&["symbolic-ref", "--quiet", "--short", "HEAD"]);
        let branch_key = |key: &str| config(&format!("branch.{}.{key}", branch.as_ref()?));
        let remote = branch_key("pushRemote")
            .or_else(|| config("remote.pushDefault"))
            .or_else(|| branch_key("remote"))
            .or_else(|| {
                let names = local(&["remote"])?;
                names
                    .lines()
                    .find(|s| *s == "origin")
                    .or_else(|| names.lines().next())
                    .map(str::to_owned)
            });
        let Some(name) = remote else {
            r.add(
                "git",
                "git.remote",
                "warn",
                "No Git remote is configured.",
                "Add a remote (git remote add origin <url>) so agents can push their work.",
            );
            return;
        };
        let label = match name.as_str() {
            "origin" | "upstream" => &name,
            _ => "configured remote",
        };
        let safe = |url: &str| {
            url.starts_with("https://")
                && !url.contains(['@', '?', '#', '%', '\\'])
                && orca_git::review::parse_remote_url(url).is_some()
        };
        let Some(url) = config(&format!("remote.{name}.url")).filter(|v| safe(v)) else {
            r.add(
                "git",
                "git.fetch",
                "warn",
                "Remote access was not checked.",
                "Use an HTTPS remote without embedded credentials.",
            );
            return;
        };
        // Git never sees checkout config, hooks or helpers during a network operation.
        let network = |args: &[&str], objects: Option<&str>| {
            let mut spec = self.spec(bin, args, None)?;
            spec.clear_env = true;
            for key in ["SystemRoot", "TEMP", "TMP", "TMPDIR", "LANG"] {
                if let Ok(v) = std::env::var(key) {
                    spec.env.push((key.into(), v))
                }
            }
            spec.env
                .push(("HOME".into(), self.cwd.path().to_str()?.into()));
            spec.env.push(("GIT_ALLOW_PROTOCOL".into(), "https".into()));
            spec.env.push((
                "GIT_CEILING_DIRECTORIES".into(),
                self.cwd.path().parent()?.to_str()?.into(),
            ));
            if let Some(objects) = objects {
                spec.env
                    .push(("GIT_OBJECT_DIRECTORY".into(), objects.into()))
            }
            spec.timeout = Some(Duration::from_secs(20));
            run_bounded_blocking(spec)
                .ok()
                .filter(|o| o.exit_code == Some(0) && !o.timed_out)
        };
        if network(&["ls-remote", "--end-of-options", &url, "HEAD"], None).is_none() {
            r.add(
                "git",
                "git.fetch",
                "fail",
                &format!("Cannot reach remote \"{label}\"."),
                "Check network access and Git credentials for this environment.",
            );
            return;
        }
        r.add(
            "git",
            "git.fetch",
            "pass",
            &format!("Remote \"{label}\" is reachable."),
            "",
        );
        let Some(head) = local(&["rev-parse", "--verify", "--quiet", "HEAD"])
            .filter(|h| matches!(h.len(), 40 | 64) && h.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            r.add(
                "git",
                "git.push",
                "warn",
                "No commits yet, so push access was not checked.",
                "Commit once, then re-run the doctor.",
            );
            return;
        };
        let push = config(&format!("remote.{name}.pushurl")).unwrap_or(url);
        let objects = local(&["rev-parse", "--git-path", "objects"]).map(|p| root.join(p));
        let success = safe(&push)
            && network(&["init", "--bare", "--template=", "."], None).is_some()
            && objects
                .as_deref()
                .and_then(Path::to_str)
                .and_then(|dir| {
                    network(
                        &[
                            "push",
                            "--dry-run",
                            "--porcelain",
                            "--end-of-options",
                            &push,
                            &format!("{head}:refs/heads/orca-env-doctor-push-probe"),
                        ],
                        Some(dir),
                    )
                })
                .is_some();
        if success {
            r.add(
                "git",
                "git.push",
                "pass",
                &format!("Push to \"{label}\" is authorized (dry run)."),
                "",
            )
        } else {
            r.add(
                "git",
                "git.push",
                "fail",
                &format!("A dry-run push to \"{label}\" was refused."),
                "Give this environment a Git credential with write access to the repo.",
            )
        }
    }
}
