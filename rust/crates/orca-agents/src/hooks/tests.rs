use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::mpsc;
use std::time::Duration;

use orca_terminal::OscEvent;
use serde_json::{Value, json};

use super::*;
use crate::status::{AgentStatusState, AgentTransition, TerminalStatusMachine};

fn event(provider: Provider, payload: Value) -> HookEvent {
    HookEvent { provider, payload }
}

/// `state/lead-outcome tool` after the event, or `ignored`/`ended`.
fn step(pane: &mut HookPane, provider: Provider, payload: Value) -> String {
    match pane.apply(&event(provider, payload), 1) {
        HookResult::Ignored => "ignored".to_owned(),
        HookResult::Ended => "ended".to_owned(),
        HookResult::Status(s) => {
            let mut out = format!("{:?}", s.state).to_lowercase();
            if let Some(outcome) = s.main_agent.and_then(|m| m.outcome) {
                out += &format!("/{outcome:?}").to_lowercase();
            }
            if s.session_boundary == Some(true) {
                out += " boundary";
            }
            if let Some(tool) = s.tool_name {
                out += &format!(" {tool}");
                if let Some(input) = s.tool_input {
                    out += &format!("({input})");
                }
            }
            out
        }
    }
}

fn run(provider: Provider, cases: &[(Value, &str)]) {
    let mut pane = HookPane::default();
    for (i, (payload, expected)) in cases.iter().enumerate() {
        assert_eq!(
            step(&mut pane, provider, payload.clone()),
            *expected,
            "step {i}: {payload}"
        );
    }
}

#[test]
fn claude_golden_events() {
    let e = |name: &str, extra: Value| {
        let mut v = json!({"hook_event_name": name, "session_id": "s1"});
        v.as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        v
    };
    run(
        Provider::Claude,
        &[
            (
                e("SessionStart", json!({"source":"startup"})),
                "done boundary",
            ),
            (e("UserPromptSubmit", json!({"prompt":"fix it"})), "working"),
            (
                e(
                    "PreToolUse",
                    json!({"tool_name":"Bash","tool_input":{"command":"ls"}}),
                ),
                "working Bash(ls)",
            ),
            (
                e(
                    "PermissionRequest",
                    json!({"tool_name":"Bash","tool_input":{"command":"rm a"}}),
                ),
                "waiting Bash(rm a)",
            ),
            (
                e("PostToolUse", json!({"tool_name":"Bash"})),
                "working Bash(rm a)",
            ),
            (
                e(
                    "PostToolUseFailure",
                    json!({"tool_name":"Bash","error":"no"}),
                ),
                "working",
            ),
            (e("Elicitation", json!({})), "waiting"),
            (e("ElicitationResult", json!({})), "working"),
            (e("SubagentStart", json!({"agent_id":"a1"})), "working"),
            (e("Stop", json!({})), "working"),
            (e("SubagentStop", json!({"agent_id":"a1"})), "done"),
            (e("UserPromptSubmit", json!({"prompt":"again"})), "working"),
            (
                e("StopFailure", json!({"error":"rate_limit"})),
                "done/failure",
            ),
            (
                e("PostCompact", json!({"trigger":"manual"})),
                "done boundary",
            ),
            (e("SomethingNew", json!({})), "ignored"),
            (e("SessionEnd", json!({"reason":"clear"})), "ignored"),
            (
                e("SessionEnd", json!({"reason":"prompt_input_exit"})),
                "ended",
            ),
        ],
    );
}

#[test]
fn codex_golden_events() {
    let e = |name: &str, extra: Value| {
        let mut v = json!({"hook_event_name": name, "session_id": "c1"});
        v.as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        v
    };
    run(
        Provider::Codex,
        &[
            (
                e("SessionStart", json!({"source":"startup"})),
                "done boundary",
            ),
            (
                e("UserPromptSubmit", json!({"turn_id":"t1","prompt":"go"})),
                "working",
            ),
            (
                e(
                    "PreToolUse",
                    json!({"turn_id":"t1","tool_name":"exec_command","tool_input":{"cmd":"ls"}}),
                ),
                "working exec_command(ls)",
            ),
            (
                e(
                    "PermissionRequest",
                    json!({"turn_id":"t1","tool_name":"exec_command","tool_input":{"cmd":"rm"}}),
                ),
                "waiting exec_command(rm)",
            ),
            (
                e(
                    "PostToolUse",
                    json!({"turn_id":"t1","tool_name":"exec_command"}),
                ),
                "working exec_command(rm)",
            ),
            (
                e("SubagentStart", json!({"agent_id":"k"})),
                "working exec_command(rm)",
            ),
            (
                e("PermissionRequest", json!({"agent_id":"k"})),
                "waiting exec_command(rm)",
            ),
            (
                e("SubagentStop", json!({"agent_id":"k"})),
                "working exec_command(rm)",
            ),
            (e("Stop", json!({"turn_id":"t1"})), "done exec_command(rm)"),
            (
                e("UserPromptSubmit", json!({"turn_id":"t2","prompt":"x"})),
                "working",
            ),
            (e("Interrupt", json!({"turn_id":"t2"})), "done/cancellation"),
        ],
    );
}

#[test]
fn late_and_stale_events_do_not_reopen_or_end_turns() {
    let e = |name: &str, session: &str, turn: u8| json!({"hook_event_name": name, "session_id": session, "prompt_id": format!("p{turn}"), "prompt": "x"});
    let child = |name: &str| json!({"hook_event_name": name, "session_id": "a", "agent_id": "k"});
    run(
        Provider::Claude,
        &[
            // A tool event can beat its own prompt hook; the late prompt changes nothing.
            (e("PreToolUse", "a", 1), "working"),
            (e("Stop", "a", 1), "done"),
            (e("UserPromptSubmit", "a", 1), "ignored"),
            // An older turn's Stop must not end the running turn.
            (e("UserPromptSubmit", "a", 2), "working"),
            (e("Stop", "a", 1), "ignored"),
            // A subagent stopping never ends the main turn.
            (child("SubagentStart"), "working"),
            (child("SubagentStop"), "working"),
            // Compaction restates running work.
            (
                json!({"hook_event_name":"SessionStart","source":"compact"}),
                "ignored",
            ),
            // A resumed session retires the old one.
            (
                json!({"hook_event_name":"SessionStart","source":"resume","session_id":"b"}),
                "done boundary",
            ),
            (e("Stop", "a", 2), "ignored"),
            (e("UserPromptSubmit", "a", 3), "ignored"),
            // After exit only a new session or prompt reports.
            (
                json!({"hook_event_name":"SessionEnd","reason":"logout","session_id":"b"}),
                "ended",
            ),
            (e("PostToolUse", "b", 4), "ignored"),
            (e("Stop", "b", 4), "ignored"),
            (e("UserPromptSubmit", "b", 5), "working"),
        ],
    );
}

#[test]
fn sibling_tool_completion_keeps_a_question_open() {
    let e = |name: &str, tool: &str, id: &str| json!({"hook_event_name": name, "tool_name": tool, "tool_use_id": id});
    run(
        Provider::Claude,
        &[
            (
                e("PreToolUse", "AskUserQuestion", "q"),
                "waiting AskUserQuestion",
            ),
            (e("PostToolUse", "Read", "other"), "ignored"),
            (
                e("PostToolUse", "AskUserQuestion", "q"),
                "working AskUserQuestion",
            ),
        ],
    );
}

#[test]
fn hooks_outrank_terminal_reports_and_shell_prompt_ends_them() {
    let mut machine = TerminalStatusMachine::new();
    let hook = |name: &str| event(Provider::Claude, json!({"hook_event_name": name}));
    let osc = |state: &str| {
        OscEvent::ProgramStatus(format!("state={state}:app=claude-code").into_bytes())
    };
    let update = machine.handle_hook_event(&hook("PermissionRequest"), 1_000);
    assert_eq!(update.transition, Some(AgentTransition::NeedsInput));
    // Terminal evidence disagreeing within two minutes is ignored.
    machine.handle_osc_event(&osc("working"), 2_000);
    assert_eq!(machine.snapshot().state, Some(AgentStatusState::Waiting));
    machine.handle_hook_event(&hook("Stop"), 3_000);
    assert_eq!(machine.snapshot().state, Some(AgentStatusState::Done));
    machine.handle_osc_event(&OscEvent::PromptStart, 4_000);
    machine.handle_hook_event(&hook("PostToolUse"), 5_000);
    assert_ne!(machine.snapshot().state, Some(AgentStatusState::Working));
}

fn post(port: u16, token: &str, pane: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let request = format!(
        "POST /hook/claude HTTP/1.1\r\nHost: x\r\nConnection: close\r\nX-Orca-Agent-Hook-Token: {token}\r\nX-Orca-Pane-Key: {pane}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("head");
    // The listener may hang up before an oversized body is sent.
    let _ = stream.write_all(body.as_bytes());
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply.lines().next().unwrap_or_default().to_owned()
}

#[test]
fn listener_refuses_bad_tokens_oversized_bodies_and_unknown_panes() {
    let dir = std::env::temp_dir().join(format!("orca-hooks-{}", uuid::Uuid::new_v4()));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let _guard = runtime.enter();
    let listener = HookListener::start(&dir).expect("start");
    let env: std::collections::HashMap<_, _> = listener.pty_env().into_iter().collect();
    let port: u16 = env["ORCA_AGENT_HOOK_PORT"].parse().expect("port");
    let token = env["ORCA_AGENT_HOOK_TOKEN"].clone();
    let (tx, rx) = mpsc::channel();
    let pane = listener.register(move |event| drop(tx.send(event)));
    let body = r#"{"hook_event_name":"Stop"}"#;

    assert_eq!(
        post(port, "wrong", pane.key(), body),
        "HTTP/1.1 403 Forbidden"
    );
    let other = "11111111-1111-4111-8111-111111111111:22222222-2222-4222-8222-222222222222";
    assert_eq!(post(port, &token, other, body), "HTTP/1.1 204 No Content");
    let big = format!("\"{}\"", "a".repeat(HOOK_BODY_MAX_BYTES));
    assert_eq!(post(port, &token, pane.key(), &big), "");
    assert!(rx.try_recv().is_err());

    assert_eq!(
        post(port, &token, pane.key(), body),
        "HTTP/1.1 204 No Content"
    );
    assert!(rx.try_recv().is_ok());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for file in [
            listener.endpoint_file(),
            dir.join("agent-hooks/endpoint.curl"),
        ] {
            let mode = std::fs::metadata(file).expect("file").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
    let endpoint = listener.endpoint_file();
    drop(listener);
    assert!(!endpoint.exists());
    let _ = std::fs::remove_dir_all(dir);
}
