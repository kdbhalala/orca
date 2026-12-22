//! Phase 1 command handlers (`status`, `terminal list/create/send/read`, `worktree list`,
//! `repo list`, `serve`) and exact JSON/human formatters matching the Node CLI.

use std::path::PathBuf;
use std::process::{Command as ProcessCommand, ExitCode};

use serde_json::{Value, json};

use crate::cli_tree::ParsedInvocation;
use crate::error::CliError;
use crate::transport::{
    DEFAULT_RPC_TIMEOUT, STATUS_RPC_TIMEOUT, default_user_data_path, is_process_running,
    read_metadata, send_request, try_read_metadata,
};

pub fn dispatch(inv: &ParsedInvocation) -> ExitCode {
    if inv.path.is_empty() {
        let mut cmd = crate::cli_tree::build_root_command();
        let _ = cmd.print_help();
        println!();
        return ExitCode::SUCCESS;
    }

    if !inv.known {
        let err = CliError::unknown_command(&inv.path.join(" "));
        err.report(inv.json);
        return ExitCode::from(err.exit_code);
    }

    let key = inv.path.join(" ");
    let result = match key.as_str() {
        "vm env doctor" => doctor(inv),
        "status" => cmd_status(inv),
        "terminal list" => cmd_terminal_list(inv),
        "terminal create" => cmd_terminal_create(inv),
        "terminal send" => cmd_terminal_send(inv),
        "terminal read" => cmd_terminal_read(inv),
        "worktree list" => cmd_worktree_list(inv),
        "repo list" => cmd_repo_list(inv),
        "serve" => return cmd_serve(inv),
        _ => Err(CliError::unsupported(&key)),
    };

    match result {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            err.report(inv.json);
            ExitCode::from(err.exit_code)
        }
    }
}

fn print_json(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

fn parse_optional_positive_u64(
    inv: &ParsedInvocation,
    flag: &str,
) -> Result<Option<u64>, CliError> {
    let Some(raw) = inv.get_str(flag) else {
        return Ok(None);
    };
    let n: u64 = raw.parse().map_err(|_| {
        CliError::new(
            "invalid_argument",
            format!("--{flag} must be a positive integer"),
        )
    })?;
    if n == 0 {
        return Err(CliError::new(
            "invalid_argument",
            format!("--{flag} must be a positive integer"),
        ));
    }
    Ok(Some(n))
}

fn resolve_terminal_handle(inv: &ParsedInvocation) -> Result<String, CliError> {
    if let Some(h) = inv.get_str("terminal")
        && !h.trim().is_empty()
    {
        return Ok(h.to_owned());
    }
    if let Ok(env_h) = std::env::var("ORCA_TERMINAL_HANDLE")
        && !env_h.trim().is_empty()
    {
        return Ok(env_h);
    }
    Err(CliError::new(
        "invalid_argument",
        "Missing required flag: --terminal <handle>",
    ))
}

fn cmd_status(inv: &ParsedInvocation) -> Result<u8, CliError> {
    let user_data = default_user_data_path()?;
    let maybe_meta = try_read_metadata(&user_data);
    let Some(meta) = maybe_meta else {
        return Ok(print_offline_status("not_running", inv.json));
    };
    if meta.find_local_transport().is_none() || meta.auth_token.as_deref().is_none_or(str::is_empty)
    {
        return Ok(print_offline_status("stale_bootstrap", inv.json));
    }

    let response = match send_request(&meta, "status.get", Value::Null, STATUS_RPC_TIMEOUT) {
        Ok(r) => r,
        Err(err) if err.code == "runtime_unavailable" && !is_process_running(meta.pid) => {
            return Ok(print_offline_status("stale_bootstrap", inv.json));
        }
        Err(err) => return Err(err),
    };

    let res = response.get("result").cloned().unwrap_or(Value::Null);
    let graph_state = res
        .get("graphStatus")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let runtime_id = res
        .get("runtimeId")
        .and_then(Value::as_str)
        .unwrap_or(meta.runtime_id.as_str());
    let desktop_window_status = res
        .get("desktopWindowStatus")
        .and_then(Value::as_str)
        .or_else(|| {
            let win_id = res.get("authoritativeWindowId").and_then(Value::as_i64)?;
            (win_id > 0).then_some("available")
        });
    let connection_state = if desktop_window_status == Some("closed") {
        "workspace-window-closed"
    } else {
        "connected"
    };

    let mut app_obj = serde_json::Map::new();
    app_obj.insert("running".to_owned(), Value::Bool(true));
    app_obj.insert("pid".to_owned(), json!(meta.pid));
    if let Some(dws) = desktop_window_status {
        app_obj.insert(
            "desktopWindowStatus".to_owned(),
            Value::String(dws.to_owned()),
        );
    }

    let mut rt_obj = serde_json::Map::new();
    rt_obj.insert(
        "state".to_owned(),
        Value::String(
            if graph_state == "ready" {
                "ready"
            } else {
                "graph_not_ready"
            }
            .to_owned(),
        ),
    );
    rt_obj.insert("reachable".to_owned(), Value::Bool(true));
    rt_obj.insert(
        "connectionState".to_owned(),
        Value::String(connection_state.to_owned()),
    );
    rt_obj.insert("runtimeId".to_owned(), Value::String(runtime_id.to_owned()));
    for key in [
        "appVersion",
        "remoteUpdateSupport",
        "capabilities",
        "degradations",
    ] {
        if let Some(v) = res.get(key) {
            rt_obj.insert(key.to_owned(), v.clone());
        }
    }

    let envelope = json!({
        "id": "local-status",
        "ok": true,
        "result": {
            "target": { "kind": "local" },
            "app": Value::Object(app_obj),
            "runtime": Value::Object(rt_obj),
            "graph": { "state": graph_state },
        },
        "_meta": { "runtimeId": runtime_id }
    });

    if inv.json {
        print_json(&envelope);
    } else {
        println!("appRunning: true");
        println!("pid: {}", meta.pid);
        println!(
            "desktopWindowStatus: {}",
            desktop_window_status.unwrap_or("unknown")
        );
        println!(
            "runtimeState: {}",
            if graph_state == "ready" {
                "ready"
            } else {
                "graph_not_ready"
            }
        );
        println!("runtimeReachable: true");
        println!("runtimeConnectionState: {connection_state}");
        println!("runtimeId: {runtime_id}");
        println!("graphState: {graph_state}");
    }
    Ok(0)
}

fn print_offline_status(state: &str, json_mode: bool) -> u8 {
    let envelope = json!({
        "id": "local-status",
        "ok": true,
        "result": {
            "target": { "kind": "local" },
            "app": { "running": false, "pid": Value::Null },
            "runtime": { "state": state, "reachable": false, "runtimeId": Value::Null },
            "graph": { "state": "not_running" },
        },
        "_meta": { "runtimeId": "none" }
    });
    if json_mode {
        print_json(&envelope);
        return 0;
    }
    println!("appRunning: false");
    println!("pid: none");
    println!("desktopWindowStatus: unknown");
    println!("runtimeState: {state}");
    println!("runtimeReachable: false");
    println!("runtimeConnectionState: unknown");
    println!("runtimeId: none");
    println!("graphState: not_running");
    1
}

fn cmd_terminal_list(inv: &ParsedInvocation) -> Result<u8, CliError> {
    let meta = read_metadata(&default_user_data_path()?)?;
    let mut params = serde_json::Map::new();
    if let Some(wt) = inv.get_str("worktree") {
        params.insert("worktree".to_owned(), Value::String(wt.to_owned()));
    }
    if let Some(limit) = parse_optional_positive_u64(inv, "limit")? {
        params.insert("limit".to_owned(), json!(limit));
    }
    params.insert(
        "includeVisualLayouts".to_owned(),
        Value::Bool(!inv.json || inv.get_bool("include-visual-layouts")),
    );

    let resp = send_request(
        &meta,
        "terminal.list",
        Value::Object(params),
        DEFAULT_RPC_TIMEOUT,
    )?;
    if inv.json {
        print_json(&resp);
        return Ok(0);
    }
    let result = resp.get("result").unwrap_or(&Value::Null);
    let terminals = result
        .get("terminals")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if terminals.is_empty() {
        println!("No terminals listed.");
        return Ok(0);
    }
    let lines: Vec<String> = terminals
        .iter()
        .map(|t| {
            let handle = t.get("handle").and_then(Value::as_str).unwrap_or("?");
            let title = t
                .get("paneTitle")
                .or_else(|| t.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("(untitled)");
            let connected = if t.get("connected").and_then(Value::as_bool).unwrap_or(false) {
                "connected"
            } else {
                "disconnected"
            };
            let host = t
                .get("executionHostId")
                .and_then(Value::as_str)
                .unwrap_or("unverifiable");
            let wt = t.get("worktreePath").and_then(Value::as_str).unwrap_or("");
            let preview = t
                .get("preview")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("<empty>");
            format!("{handle}  {title}  {connected}  host={host}  {wt}\npreview: {preview}")
        })
        .collect();
    println!("{}", lines.join("\n\n"));
    Ok(0)
}

fn cmd_terminal_create(inv: &ParsedInvocation) -> Result<u8, CliError> {
    let meta = read_metadata(&default_user_data_path()?)?;
    let mut params = serde_json::Map::new();
    if let Some(wt) = inv.get_str("worktree") {
        params.insert("worktree".to_owned(), Value::String(wt.to_owned()));
    }
    if let Ok(cwd) = std::env::current_dir() {
        params.insert(
            "cwd".to_owned(),
            Value::String(cwd.to_string_lossy().into_owned()),
        );
    }
    if let Some(cmd) = inv.get_str("command") {
        params.insert("command".to_owned(), Value::String(cmd.to_owned()));
    }
    if let Some(shell) = inv.get_str("shell") {
        params.insert("shell".to_owned(), Value::String(shell.to_owned()));
    }
    if let Some(title) = inv.get_str("title") {
        params.insert("title".to_owned(), Value::String(title.to_owned()));
    }
    let focus = inv.get_bool("focus");
    params.insert("focus".to_owned(), Value::Bool(focus));
    if focus {
        params.insert(
            "presentation".to_owned(),
            Value::String("focused".to_owned()),
        );
    }
    if inv.get_bool("keep-open") {
        params.insert("keepOpen".to_owned(), Value::Bool(true));
    }

    let resp = send_request(
        &meta,
        "terminal.create",
        Value::Object(params),
        DEFAULT_RPC_TIMEOUT,
    )?;
    let handle = resp
        .get("result")
        .and_then(|r| r.get("terminal"))
        .and_then(|t| t.get("handle"))
        .and_then(Value::as_str)
        .filter(|h| !h.trim().is_empty())
        .ok_or_else(|| {
            CliError::new(
                "invalid_runtime_response",
                "The host returned no usable terminal handle.",
            )
        })?;

    if inv.json {
        print_json(&resp);
        return Ok(0);
    }
    let title = resp
        .get("result")
        .and_then(|r| r.get("terminal"))
        .and_then(|t| t.get("title"))
        .and_then(Value::as_str);
    match title {
        Some(t) if !t.is_empty() => println!("Created terminal {handle} (title: \"{t}\")"),
        _ => println!("Created terminal {handle}"),
    }
    Ok(0)
}

fn cmd_terminal_send(inv: &ParsedInvocation) -> Result<u8, CliError> {
    let meta = read_metadata(&default_user_data_path()?)?;
    let terminal = resolve_terminal_handle(inv)?;
    let mut params = serde_json::Map::new();
    params.insert("terminal".to_owned(), Value::String(terminal));
    if let Some(text) = inv.get_str("text") {
        params.insert("text".to_owned(), Value::String(text.to_owned()));
    }
    params.insert("enter".to_owned(), Value::Bool(inv.get_bool("enter")));
    params.insert(
        "interrupt".to_owned(),
        Value::Bool(inv.get_bool("interrupt")),
    );
    params.insert(
        "client".to_owned(),
        json!({ "id": "orca-cli", "type": "desktop" }),
    );

    let resp = send_request(
        &meta,
        "terminal.send",
        Value::Object(params),
        DEFAULT_RPC_TIMEOUT,
    )?;
    let send = resp
        .get("result")
        .and_then(|r| r.get("send"))
        .unwrap_or(&Value::Null);
    let accepted = send
        .get("accepted")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if inv.json {
        print_json(&resp);
    } else if accepted {
        let written = send
            .get("bytesWritten")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let handle = send.get("handle").and_then(Value::as_str).unwrap_or("?");
        let unit = if written == 1 { "byte" } else { "bytes" };
        println!("Sent {written} {unit} to {handle}.");
    } else {
        let handle = send.get("handle").and_then(Value::as_str).unwrap_or("?");
        let reason = send
            .get("refusedReason")
            .and_then(Value::as_str)
            .unwrap_or("");
        if reason.is_empty() {
            println!("Input refused by {handle}.");
        } else {
            println!("Input refused by {handle}: {reason}.");
        }
    }
    Ok(if accepted { 0 } else { 1 })
}

fn cmd_terminal_read(inv: &ParsedInvocation) -> Result<u8, CliError> {
    let meta = read_metadata(&default_user_data_path()?)?;
    let terminal = resolve_terminal_handle(inv)?;
    let screen = inv.get_bool("screen");
    let cursor_str = inv.get_str("cursor");
    if screen && cursor_str.is_some() {
        return Err(CliError::new(
            "invalid_argument",
            "--screen reads the current rendered screen, which has no cursor to page from. Use --cursor without --screen to page through accumulated output.",
        ));
    }

    let mut params = serde_json::Map::new();
    params.insert("terminal".to_owned(), Value::String(terminal));
    if let Some(raw) = cursor_str {
        let cursor: u64 = raw.parse().map_err(|_| {
            CliError::new(
                "invalid_argument",
                "--cursor must be a non-negative safe integer",
            )
        })?;
        params.insert("cursor".to_owned(), json!(cursor));
    }
    if screen {
        params.insert("screen".to_owned(), Value::Bool(true));
    }
    if let Some(limit) = parse_optional_positive_u64(inv, "limit")? {
        params.insert("limit".to_owned(), json!(limit));
    }

    let resp = send_request(
        &meta,
        "terminal.read",
        Value::Object(params),
        DEFAULT_RPC_TIMEOUT,
    )?;
    if inv.json {
        print_json(&resp);
        return Ok(0);
    }
    let term = resp
        .get("result")
        .and_then(|r| r.get("terminal"))
        .unwrap_or(&Value::Null);
    let handle = term.get("handle").and_then(Value::as_str).unwrap_or("?");
    let status = term
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    println!("handle: {handle}");
    println!("status: {status}");
    if let Some(source) = term.get("source").and_then(Value::as_str) {
        println!("source: {source}");
    }
    if let Some(cursor) = term.get("nextCursor").and_then(Value::as_str) {
        println!("cursor: {cursor}");
    }
    if term.get("truncated").and_then(Value::as_bool) == Some(true) {
        println!("warning: older output is no longer retained");
    }
    println!();
    if let Some(tail) = term.get("tail").and_then(Value::as_array) {
        for line in tail {
            if let Some(s) = line.as_str() {
                println!("{s}");
            }
        }
    }
    Ok(0)
}

fn cmd_worktree_list(inv: &ParsedInvocation) -> Result<u8, CliError> {
    let meta = read_metadata(&default_user_data_path()?)?;
    let mut params = serde_json::Map::new();
    if let Some(repo) = inv.get_str("repo") {
        params.insert("repo".to_owned(), Value::String(repo.to_owned()));
    }
    if let Some(limit) = parse_optional_positive_u64(inv, "limit")? {
        params.insert("limit".to_owned(), json!(limit));
    }

    let resp = send_request(
        &meta,
        "worktree.list",
        Value::Object(params),
        DEFAULT_RPC_TIMEOUT,
    )?;
    if inv.json {
        print_json(&resp);
        return Ok(0);
    }
    let result = resp.get("result").unwrap_or(&Value::Null);
    let worktrees = result
        .get("worktrees")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if worktrees.is_empty() {
        println!("No worktrees found.");
        return Ok(0);
    }
    let blocks: Vec<String> = worktrees
        .iter()
        .map(|w| {
            let id = w.get("id").and_then(Value::as_str).unwrap_or("?");
            let branch = w.get("branch").and_then(Value::as_str).unwrap_or("");
            let host = w
                .get("hostId")
                .and_then(Value::as_str)
                .unwrap_or("unverifiable");
            let path = w.get("path").and_then(Value::as_str).unwrap_or("");
            let name = w.get("displayName").and_then(Value::as_str).unwrap_or("");
            format!("{id}  {branch}  host={host}  {path}\ndisplayName: {name}")
        })
        .collect();
    println!("{}", blocks.join("\n\n"));
    Ok(0)
}

fn cmd_repo_list(inv: &ParsedInvocation) -> Result<u8, CliError> {
    let meta = read_metadata(&default_user_data_path()?)?;
    let resp = send_request(&meta, "repo.list", Value::Null, DEFAULT_RPC_TIMEOUT)?;
    if inv.json {
        print_json(&resp);
        return Ok(0);
    }
    let repos = resp
        .get("result")
        .and_then(|r| r.get("repos"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if repos.is_empty() {
        println!("No repos found.");
        return Ok(0);
    }
    for repo in repos {
        let id = repo.get("id").and_then(Value::as_str).unwrap_or("?");
        let name = repo
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or("");
        let path = repo.get("path").and_then(Value::as_str).unwrap_or("");
        let hidden = if repo.get("hiddenAt").is_some_and(Value::is_number) {
            "  (hidden)"
        } else {
            ""
        };
        println!("{id}  {name}  {path}{hidden}");
    }
    Ok(0)
}

fn find_orcad_binary() -> PathBuf {
    if let Some(explicit) = std::env::var_os("ORCA_ORCAD_BIN").filter(|v| !v.is_empty()) {
        return PathBuf::from(explicit);
    }
    let bin_name = if cfg!(windows) { "orcad.exe" } else { "orcad" };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from(bin_name)
}

fn cmd_serve(inv: &ParsedInvocation) -> ExitCode {
    let bin = find_orcad_binary();
    let mut cmd = ProcessCommand::new(&bin);
    cmd.arg("serve");
    if let Some(dir) = std::env::var_os("ORCA_USER_DATA_PATH")
        .or_else(|| std::env::var_os("ORCA_USER_DATA"))
        .filter(|v| !v.is_empty())
    {
        cmd.arg("--data-dir").arg(dir);
    }
    if let Some(port) = inv.get_str("port") {
        cmd.arg("--port").arg(port);
    }
    if inv.json {
        cmd.arg("--json");
    }
    if inv.get_bool("no-pairing") {
        cmd.arg("--no-pairing");
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        CliError::new(
            "runtime_unavailable",
            format!("Failed to exec {}: {err}", bin.display()),
        )
        .report(inv.json);
        ExitCode::from(1)
    }

    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
            Err(err) => {
                CliError::new(
                    "runtime_unavailable",
                    format!("Failed to start {}: {err}", bin.display()),
                )
                .report(inv.json);
                ExitCode::from(1)
            }
        }
    }
}

fn doctor(inv: &ParsedInvocation) -> Result<u8, CliError> {
    let path = std::path::absolute(inv.get_str("path").filter(|p| !p.is_empty()).unwrap_or("."))
        .map_err(|_| CliError::new("invalid_argument", "Cannot resolve workspace path."))?;
    let host = orca_health::Host::local().map_err(|_| {
        CliError::new(
            "runtime_error",
            "Cannot create a temporary check directory.",
        )
    })?;
    let report = if inv.get_bool("run-setup") {
        host.doctor_with_setup(&path)
    } else {
        host.doctor(&path)
    };
    if inv.json {
        print_json(&json!(report))
    } else {
        println!("{}", report.text())
    }
    Ok(u8::from(!report.ok))
}
