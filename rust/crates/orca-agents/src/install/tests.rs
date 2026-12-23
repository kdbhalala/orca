use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;

use serde_json::Value;

use super::worker::Runner;
use super::{Action, Choices, HookHome, InstallError, State, claude, codex, guard, plan, trust};

const CLI: Option<(u32, u32, u32)> = Some((2, 1, 300));

const SETTINGS: &str = r#"{
  "model": "opus",
  "zeta": {"b": 2, "a": 1},
  "hooks": {
    "Notification": [{"hooks": [{"type": "command", "command": "say hi"}]}],
    "Stop": [{"matcher": "x", "hooks": [{"type": "command", "command": "mine"}]}]
  },
  "statusLine": {"type": "command", "command": "my-line"}
}
"#;

const TOML: &str = "# my config\nmodel = \"o\"   # keep\n\n[hooks.state.\"/x:stop:0:0\"]\ntrusted_hash = \"mine\"\n";

fn home() -> (tempfile::TempDir, HookHome) {
    let dir = tempfile::tempdir().expect("temp dir");
    let home = HookHome::new(dir.path().canonicalize().expect("path"), None);
    fs::create_dir_all(&home.claude_dir).expect("dir");
    fs::create_dir_all(&home.codex_dir).expect("dir");
    (dir, home)
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).expect("read")
}

fn pretty(json: &str) -> String {
    let value: Value = serde_json::from_str(json).expect("json");
    serde_json::to_string_pretty(&value).expect("json") + "\n"
}

#[test]
fn test_builds_refuse_the_real_home() {
    let real = super::account_home().expect("account home");
    let home = HookHome::new(real.clone(), None);
    assert!(home.check_writable().is_err());
    let outside = tempfile::tempdir().expect("temp dir");
    let elsewhere = HookHome::new(outside.path().to_owned(), Some(real.join(".claude")));
    assert!(elsewhere.check_writable().is_err());
    assert!(guard(&HookHome::new(outside.path().to_owned(), None), Some(&real)).is_ok());
    assert!(guard(&HookHome::new(outside.path().to_owned(), None), None).is_err());
}

#[test]
fn claude_keeps_user_content_through_install_and_remove() {
    let (_dir, home) = home();
    let path = claude::config_path(&home);
    let original = pretty(SETTINGS);
    fs::write(&path, &original).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
    claude::install(&home, CLI).expect("install");
    assert_eq!(
        claude::status(&home, CLI).expect("status").0,
        State::Installed
    );
    let installed = text(&path);
    let modified = fs::metadata(&path).expect("meta").modified().expect("time");
    claude::install(&home, CLI).expect("again");
    assert_eq!(text(&path), installed);
    assert_eq!(
        fs::metadata(&path).expect("meta").modified().expect("time"),
        modified
    );
    assert_eq!(
        fs::metadata(&path).expect("meta").permissions().mode() & 0o777,
        0o600
    );
    claude::remove(&home).expect("remove");
    assert_eq!(text(&path), original);
}

#[test]
fn broken_files_are_not_touched() {
    let (_dir, home) = home();
    for (path, content) in [
        (claude::config_path(&home), "{ // comment\n}"),
        (codex::config_path(&home), "not json"),
    ] {
        fs::write(&path, content).expect("write");
    }
    assert!(matches!(
        claude::install(&home, CLI),
        Err(InstallError::Unparsable(_))
    ));
    assert!(claude::remove(&home).is_err());
    assert!(codex::install(&home).is_err());
    assert_eq!(text(&claude::config_path(&home)), "{ // comment\n}");
    assert_eq!(text(&codex::config_path(&home)), "not json");
    assert!(!home.home.join(".orca").exists());

    fs::write(codex::config_path(&home), "{}").expect("write");
    for toml in ["a = [", "hooks = { state = {} }\n"] {
        fs::write(home.codex_dir.join("config.toml"), toml).expect("write");
        assert!(codex::install(&home).is_err());
        assert_eq!(text(&home.codex_dir.join("config.toml")), toml);
        assert_eq!(text(&codex::config_path(&home)), "{}");
    }
}

#[test]
fn codex_approves_its_entry_and_keeps_the_users() {
    let (_dir, home) = home();
    let hooks = codex::config_path(&home);
    let toml = home.codex_dir.join("config.toml");
    let original =
        pretty(r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"mine"}]}]}}"#);
    fs::write(&hooks, &original).expect("write");
    fs::write(&toml, TOML).expect("write");
    codex::install(&home).expect("install");
    assert_eq!(codex::status(&home).expect("status").0, State::Installed);
    let (installed, approved) = (text(&hooks), text(&toml));
    assert!(approved.starts_with(TOML), "{approved}");
    codex::install(&home).expect("again");
    assert_eq!((text(&hooks), text(&toml)), (installed, approved));
    codex::remove(&home).expect("remove");
    assert_eq!(text(&hooks), original);
    assert_eq!(text(&toml).trim_end(), TOML.trim_end());
}

#[test]
fn codex_moves_a_user_approval_that_removal_shifts() {
    let (_dir, home) = home();
    codex::install(&home).expect("install");
    let hooks = codex::config_path(&home);
    let mut config: Value = serde_json::from_str(&text(&hooks)).expect("json");
    config["hooks"]["Stop"]
        .as_array_mut()
        .expect("groups")
        .push(serde_json::json!({"hooks":[{"type":"command","command":"mine"}]}));
    fs::write(&hooks, config.to_string()).expect("write");
    let toml = home.codex_dir.join("config.toml");
    let key = |group| format!("{}:stop:{group}:0", hooks.display());
    let held = text(&toml) + &format!("\n[hooks.state.\"{}\"]\ntrusted_hash = \"mine\"\n", key(1));
    fs::write(&toml, held).expect("write");
    codex::remove(&home).expect("remove");
    let states = trust::read(&toml).expect("states");
    assert_eq!(states.len(), 1);
    assert_eq!(states[&key(0)].trusted_hash.as_deref(), Some("mine"));
}

#[test]
fn hashes_match_the_typescript_app() {
    for event in plan()["codex"].as_array().expect("events") {
        let label = event["label"].as_str().expect("label");
        assert_eq!(trust::hash(label, &event["hook"]), event["hash"], "{label}");
    }
}

#[test]
fn a_symlinked_settings_file_stays_a_link() {
    let (_dir, home) = home();
    let target = home.home.join("dotfiles.json");
    fs::write(&target, "{}\n").expect("write");
    let path = claude::config_path(&home);
    symlink(&target, &path).expect("link");
    claude::install(&home, CLI).expect("install");
    assert!(fs::symlink_metadata(&path).expect("meta").is_symlink());
    assert!(text(&target).contains("claude-hook.sh"));
}

#[test]
fn two_writers_lose_nothing() {
    let (_dir, home) = home();
    let path = claude::config_path(&home);
    let writers: Vec<_> = (0..2)
        .map(|writer| {
            let (path, root) = (path.clone(), home.home.clone());
            std::thread::spawn(move || {
                for i in 0..10 {
                    let _lock = super::lock::Lock::acquire(&root).expect("lock");
                    super::file::edit_json(&path, |config| {
                        config.insert(format!("{writer}-{i}"), Value::Null);
                        Ok(())
                    })
                    .expect("edit");
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().expect("writer");
    }
    let config: Value = serde_json::from_str(&text(&path)).expect("json");
    assert_eq!(config.as_object().expect("object").len(), 20);
    let left: Vec<_> = fs::read_dir(home.home.join(".orca"))
        .expect("dir")
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn startup_never_removes_and_waits_for_admission() {
    let (_dir, home) = home();
    let bin = home.home.join("bin");
    fs::create_dir_all(&bin).expect("dir");
    let fake = bin.join("claude");
    fs::write(&fake, "#!/bin/sh\necho '2.1.300 (Claude Code)'\n").expect("write");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).expect("mode");
    let mut runner = Runner::new(home.clone(), Some(bin.into_os_string()));
    let mut choices = Choices {
        enabled: true,
        admission: serde_json::json!({"version": 3, "phase": "waiting"}),
        ..Choices::default()
    };
    assert_eq!(
        runner.run(Action::Startup, &choices)[0].state,
        State::NotInstalled
    );
    choices.admission = Value::Null;
    let started = runner.run(Action::Startup, &choices);
    assert_eq!(started[0].state, State::Installed);
    // Codex has no CLI here, so nothing was written for it.
    assert_eq!(started[1].state, State::NotInstalled);
    assert!(!codex::config_path(&home).exists());
    choices.enabled = false;
    choices.disabled_agents = vec!["claude".into()];
    assert_eq!(
        runner.run(Action::Startup, &choices)[0].state,
        State::Installed
    );
    assert_eq!(
        runner.run(Action::Disable, &choices)[0].state,
        State::NotInstalled
    );
}
