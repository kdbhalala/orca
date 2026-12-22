use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use orca_agents::status::{
    AGENT_STATUS_STALE_AFTER_MS, AgentAttentionDecision, AgentAttentionRequest,
    AgentAttentionSuppressionCause, AgentAttentionUnreadReason, AgentPhase, AgentStatusState,
    AgentTransition, AgentTurnOutcome, LocalAttentionLedger, ProgramStatusKind,
    ProgramStatusMessage, ProgramStatusProjector, ProgramStatusReport, ProgramStatusReportState,
    ProgramStatusState, TerminalAttentionSubject, TerminalDisplayStatus, TerminalStatusMachine,
    TitleAgentStatus, VerdictSource, agent_phase_transition, agent_type_for_program_status_app,
    detect_agent_status_from_title, hook_row_transition, is_agent_turn_unacknowledged,
    next_agent_phase, parse_agent_status_payload, parse_program_status_body,
    resolve_agent_attention,
};
use orca_terminal::OscScanner;

fn b64(text: &str) -> String {
    STANDARD.encode(text.as_bytes())
}

#[test]
fn osc_7501_protocol_matches_ts_test_corpus() {
    let msg = "Apply 3 to add, 1 to change, 0 to destroy?";
    assert_eq!(
        parse_program_status_body(&format!(
            "state=blocked:kind=permission:app=terraform:msg={}",
            b64(msg)
        )),
        Some(ProgramStatusMessage::Report(ProgramStatusReport {
            id: None,
            state: ProgramStatusReportState::State(ProgramStatusState::Blocked),
            kind: Some(ProgramStatusKind::Permission),
            progress: None,
            app: Some("terraform".to_owned()),
            title: None,
            msg: Some(msg.to_owned()),
        }))
    );

    let unpadded = b64("déjà vu ✓").trim_end_matches('=').to_owned();
    let parsed = parse_program_status_body(&format!("state=done:msg={unpadded}")).unwrap();
    match parsed {
        ProgramStatusMessage::Report(r) => assert_eq!(r.msg.as_deref(), Some("déjà vu ✓")),
        ProgramStatusMessage::Query => panic!("expected report"),
    }

    // Invalid states and ids.
    for bad in [
        "app=x",
        "state=paused",
        "state=working:id=a//b",
        &format!("state=working:id={}a", "a/".repeat(8)),
        &format!("state=working:{}=v", "k".repeat(17)),
        &format!(
            "state=done:msg={}:msg={}",
            b64(&"x".repeat(2049)),
            b64("ok")
        ),
        &format!("state=done:title={}:title=e", b64(&"t".repeat(193))),
        &format!("state=clear:app={}", "a".repeat(33)),
        &format!("state=clear:id={}:id=ok", "a".repeat(129)),
        &format!("state=done:title={}!", "t".repeat(256)),
        &format!("state=done:msg={}!", "m".repeat(2732)),
        // Control chars and bad base64.
        &format!("state=done:msg={}", b64("two\nlines")),
        &format!("state=done:title={}", b64("\u{0085}")),
        "state=done:msg=a-b_",
        "state=done:msg=abcde",
        &format!("state=done:msg={}", STANDARD.encode([0xffu8, 0xfe])),
    ] {
        assert_eq!(parse_program_status_body(bad), None, "should reject: {bad}");
    }

    // Over-limit cap boundary measured in UTF-8 bytes.
    let at_cap = format!("state=idle:x={}", "é".repeat(2037));
    assert_eq!(at_cap.len(), 4087);
    assert!(parse_program_status_body(&at_cap).is_some());
    assert!(parse_program_status_body(&format!("{at_cap}a")).is_none());

    // Malformed pair under cap is skipped, last repeat wins.
    assert_eq!(
        parse_program_status_body(" state = idle :junk:K=v:app=a:app=b:x=has space"),
        Some(ProgramStatusMessage::Report(ProgramStatusReport {
            id: None,
            state: ProgramStatusReportState::State(ProgramStatusState::Idle),
            kind: None,
            progress: None,
            app: Some("b".to_owned()),
            title: None,
            msg: None,
        }))
    );

    // Non-base64 chars under cap skip only that pair.
    assert!(parse_program_status_body("state=done:msg=@@@@").is_some());

    // Progress & kind gating.
    assert_eq!(
        parse_program_status_body("state=working:kind=permission:progress=0050"),
        Some(ProgramStatusMessage::Report(ProgramStatusReport {
            id: None,
            state: ProgramStatusReportState::State(ProgramStatusState::Working),
            kind: None,
            progress: Some(50),
            app: None,
            title: None,
            msg: None,
        }))
    );
    assert_eq!(
        parse_program_status_body("state=working:progress=101").and_then(|m| match m {
            ProgramStatusMessage::Report(r) => r.progress,
            ProgramStatusMessage::Query => None,
        }),
        None
    );
    assert_eq!(
        parse_program_status_body("state=done:progress=50").and_then(|m| match m {
            ProgramStatusMessage::Report(r) => r.progress,
            ProgramStatusMessage::Query => None,
        }),
        None
    );
    assert_eq!(
        parse_program_status_body("state=blocked:kind=unknown").and_then(|m| match m {
            ProgramStatusMessage::Report(r) => r.kind,
            ProgramStatusMessage::Query => None,
        }),
        None
    );
    assert_eq!(
        parse_program_status_body("state=clear:id=build/test"),
        Some(ProgramStatusMessage::Report(ProgramStatusReport {
            id: Some("build/test".to_owned()),
            state: ProgramStatusReportState::Clear,
            kind: None,
            progress: None,
            app: None,
            title: None,
            msg: None,
        }))
    );
}

#[test]
fn osc_9999_split_chunks_via_terminal_osc_scanner() {
    let stream = concat!(
        "before😀\x1b]9999;{\"state\":\"working\",\"prompt\":\"漢字\"}\x07between",
        "\x1b]9999;{\"state\":\"done\"}\x1b\\after"
    )
    .as_bytes();

    for split in 0..=stream.len() {
        let mut scanner = OscScanner::new();
        let mut events = Vec::new();
        scanner.scan(&stream[..split], &mut events);
        scanner.scan(&stream[split..], &mut events);

        let mut machine = TerminalStatusMachine::new();
        let mut transitions = Vec::new();
        for (idx, ev) in events.iter().enumerate() {
            let upd = machine.handle_osc_event(ev, (idx as i64 + 1) * 100);
            if let Some(tr) = upd.transition {
                transitions.push(tr);
            }
        }
        assert_eq!(
            transitions,
            vec![
                AgentTransition::PromptSubmitted,
                AgentTransition::TurnFinished
            ],
            "failed at split={split}"
        );
        assert_eq!(machine.display_status(), TerminalDisplayStatus::Idle);
    }
}

#[test]
fn osc_7501_app_id_mapping_and_full_reset() {
    assert_eq!(
        agent_type_for_program_status_app(Some("qodercli")).as_deref(),
        Some("qoder")
    );
    assert_eq!(
        agent_type_for_program_status_app(Some("qoderclicn")).as_deref(),
        Some("qoder-cn")
    );
    assert_eq!(
        agent_type_for_program_status_app(Some("claude-code")).as_deref(),
        Some("claude")
    );

    let mut proj = ProgramStatusProjector::new();
    let u1 = proj.on_program_status_body("state=working:app=qodercli", 0, 1_000);
    assert_eq!(u1.payloads[0].payload.agent_type.as_deref(), Some("qoder"));
    let u2 = proj.on_full_reset(0, 2_000);
    assert!(u2.payloads[0].removes_row);
    assert!(proj.last_facet().is_none());
}

#[test]
fn title_classification_corpus_matches_ts_expectations() {
    let cases: &[(&str, Option<TitleAgentStatus>)] = &[
        // Plain shell / directory titles.
        ("", None),
        ("zsh", None),
        ("bash", None),
        ("nwparker@mac: ~/orca", None),
        ("npm run dev", None),
        // Boundary guards.
        ("opencode-blinker", None),
        ("openclaude", Some(TitleAgentStatus::Idle)),
        ("openclaude-scratch", None),
        ("claude-scratch", None),
        ("~/codex/ready", None),
        ("review-14600-codex", None),
        ("timestamp ready", None),
        ("android build running", None),
        ("~/hermes/working", None),
        ("C:\\tools\\codex\\run", None),
        ("/usr/local/bin/claude/notes", None),
        ("agy-nightly", None),
        // Windows launcher suffixes.
        ("codex.exe", Some(TitleAgentStatus::Idle)),
        ("openclaude.cmd", Some(TitleAgentStatus::Idle)),
        ("claude.bat working", Some(TitleAgentStatus::Working)),
        ("aider.ps1 ready", Some(TitleAgentStatus::Idle)),
        (
            "copilot.exe - action required",
            Some(TitleAgentStatus::Permission),
        ),
        ("droid.exe", None),
        // Claude Code prefixes and identity frames.
        ("\u{2733}", Some(TitleAgentStatus::Idle)),
        ("\u{2733} Claude Code", Some(TitleAgentStatus::Idle)),
        ("\u{2733} ready", Some(TitleAgentStatus::Idle)),
        (". building the parser", None),
        ("* done", None),
        ("Claude Code", Some(TitleAgentStatus::Idle)),
        (
            "claude - action required",
            Some(TitleAgentStatus::Permission),
        ),
        ("Claude ready", Some(TitleAgentStatus::Idle)),
        ("claude agents", None),
        ("\"/usr/local/bin/claude\" agents", None),
        // Spinners.
        ("\u{280b} Claude Code", Some(TitleAgentStatus::Working)),
        (
            "\u{2809} Codex \u{2014} refactoring",
            Some(TitleAgentStatus::Working),
        ),
        ("\u{25d0} working", Some(TitleAgentStatus::Working)),
        ("\u{25d3} Grok", Some(TitleAgentStatus::Working)),
        ("\u{280b} Cursor Agent", Some(TitleAgentStatus::Working)),
        ("\u{280b} Droid", Some(TitleAgentStatus::Working)),
        ("\u{280b} Hermes", Some(TitleAgentStatus::Working)),
        // Gemini glyphs.
        ("\u{2726} gemini", Some(TitleAgentStatus::Working)),
        ("\u{23f2} Gemini CLI", Some(TitleAgentStatus::Working)),
        ("\u{25c7} Gemini CLI", Some(TitleAgentStatus::Idle)),
        ("\u{270b} Gemini CLI", Some(TitleAgentStatus::Permission)),
        ("gemini", Some(TitleAgentStatus::Idle)),
        ("antigravity gemini 3 pro", Some(TitleAgentStatus::Idle)),
        ("agy - gemini 2 flash", Some(TitleAgentStatus::Idle)),
        // Named agents with status words.
        ("codex working", Some(TitleAgentStatus::Working)),
        ("codex ready", Some(TitleAgentStatus::Idle)),
        ("copilot waiting", Some(TitleAgentStatus::Permission)),
        ("devin thinking", Some(TitleAgentStatus::Working)),
        ("mimo idle", Some(TitleAgentStatus::Idle)),
        ("aider running", Some(TitleAgentStatus::Working)),
        ("grok done", Some(TitleAgentStatus::Idle)),
        ("opencode ready", Some(TitleAgentStatus::Idle)),
        ("hermes ready", Some(TitleAgentStatus::Idle)),
        ("droid ready", Some(TitleAgentStatus::Idle)),
        // Cursor closed identity set.
        ("cursor agent", None),
        ("cursor ready", Some(TitleAgentStatus::Idle)),
        (
            "cursor - action required",
            Some(TitleAgentStatus::Permission),
        ),
        ("cursor position reset", Some(TitleAgentStatus::Idle)),
        // Pi / OMP compatible.
        ("\u{03c0} > session - ~/orca", Some(TitleAgentStatus::Idle)),
        (
            "\u{03c0} ! blocked-session",
            Some(TitleAgentStatus::Permission),
        ),
        (
            "\u{280b} \u{03c0} - session - ~/orca",
            Some(TitleAgentStatus::Working),
        ),
        // Wrappers.
        ("zsh | \u{280b} Codex", Some(TitleAgentStatus::Working)),
        (
            "tmux | claude - action required",
            Some(TitleAgentStatus::Permission),
        ),
        ("ssh host | opencode ready", Some(TitleAgentStatus::Idle)),
        // Provider-specific titles.
        ("Working | fix bug | MCode", Some(TitleAgentStatus::Working)),
        (
            "Needs input | fix bug | MCode",
            Some(TitleAgentStatus::Permission),
        ),
        ("Ready | fix bug | MCode", Some(TitleAgentStatus::Idle)),
        (
            "\u{280b} - compiling - deepseek build",
            Some(TitleAgentStatus::Working),
        ),
        (
            "⚠ Action Required - \u{280b} - auth - deepseek build",
            Some(TitleAgentStatus::Permission),
        ),
        (
            "task - \u{23F3} Working ...",
            Some(TitleAgentStatus::Working),
        ),
        (
            "task - \u{2753} Waiting for you",
            Some(TitleAgentStatus::Permission),
        ),
        ("task - \u{2705} Ready", Some(TitleAgentStatus::Idle)),
        ("✦ task | running", Some(TitleAgentStatus::Working)),
        ("▲ task | approval", Some(TitleAgentStatus::Permission)),
        ("◇ task | done", Some(TitleAgentStatus::Idle)),
    ];

    for &(title, expected) in cases {
        assert_eq!(
            detect_agent_status_from_title(title),
            expected,
            "title mismatch for {title:?}"
        );
    }
}

#[test]
fn transitions_untrusted_payload_stripping_and_attention_ack() {
    // Untrusted payload strips bidi/control chars and drops identity fields.
    let raw = "{\"state\":\"done\",\"workspaceId\":\"evil\",\"paneKey\":\"99:99\",\
               \"lastAssistantMessage\":\"ok\u{202e}\\u001b[31m\\nline2\",\"mainAgent\":{\"state\":\"done\",\"outcome\":\"failure\",\"stateStartedAt\":1000}}";
    let payload = parse_agent_status_payload(raw).unwrap();
    assert_eq!(payload.state, AgentStatusState::Done);
    let msg = payload.last_assistant_message.as_deref().unwrap();
    assert!(!msg.contains('\u{202e}') && !msg.contains('\x1b'));
    assert_eq!(
        payload.main_agent.as_ref().and_then(|m| m.outcome),
        Some(AgentTurnOutcome::Failure)
    );

    // Transition rules.
    assert_eq!(
        next_agent_phase(AgentPhase::Rest, AgentPhase::Done),
        AgentPhase::Rest
    );
    assert_eq!(
        agent_phase_transition(AgentPhase::NeedsYou, AgentPhase::Working),
        None
    );
    assert_eq!(
        hook_row_transition(
            AgentPhase::Working,
            AgentPhase::Done,
            VerdictSource {
                state: AgentStatusState::Done,
                interrupted: false,
                main_agent_state: Some(AgentStatusState::Done),
                main_agent_outcome: Some(AgentTurnOutcome::Failure),
            },
            false,
        ),
        Some(AgentTransition::Errored)
    );
    assert_eq!(
        hook_row_transition(
            AgentPhase::Working,
            AgentPhase::Done,
            VerdictSource {
                state: AgentStatusState::Done,
                interrupted: false,
                main_agent_state: Some(AgentStatusState::Done),
                main_agent_outcome: None,
            },
            true,
        ),
        None
    );

    // Freshness deadline armed only when non-done.
    let mut machine = TerminalStatusMachine::new();
    assert_eq!(machine.next_freshness_deadline_ms(), None);
    machine.handle_osc_event(
        &orca_terminal::OscEvent::AgentStatus(br#"{"state":"working"}"#.to_vec()),
        10_000,
    );
    assert_eq!(
        machine.next_freshness_deadline_ms(),
        Some(10_000 + AGENT_STATUS_STALE_AFTER_MS)
    );
    // Attention admission + auto-ack + badge count.
    let mut ledger = LocalAttentionLedger::new();
    let subj = TerminalAttentionSubject {
        workspace_id: "ws-a".to_owned(),
        tab_id: 1,
        pane_key: "ws-a:1:1".to_owned(),
    };
    let muted = resolve_agent_attention(&AgentAttentionRequest {
        subject: subj.clone(),
        reason: AgentAttentionUnreadReason::Done,
        settles_turn: true,
        has_fresh_activity_evidence: true,
        workspace_muted: true,
        has_live_session: true,
        workspace_is_active: false,
        surface_is_viewed: false,
    });
    assert_eq!(
        muted,
        AgentAttentionDecision::Suppressed(AgentAttentionSuppressionCause::MutedWorkspace)
    );

    let bg_done = resolve_agent_attention(&AgentAttentionRequest {
        subject: subj.clone(),
        reason: AgentAttentionUnreadReason::Done,
        settles_turn: true,
        has_fresh_activity_evidence: true,
        workspace_muted: false,
        has_live_session: true,
        workspace_is_active: false,
        surface_is_viewed: false,
    });
    assert!(ledger.apply_decision(&bg_done));
    ledger.record_turn_started("ws-a:1:1", 500);
    assert_eq!(ledger.workspace_unread_count("ws-a"), 1);
    assert_eq!(ledger.dock_badge_count(), 1);
    assert!(is_agent_turn_unacknowledged(0, Some(500)));

    // Unfocused window does NOT clear unread.
    assert!(
        ledger
            .scan_on_screen(false, &["ws-a:1:1".to_owned()])
            .is_empty()
    );
    assert_eq!(ledger.workspace_unread_count("ws-a"), 1);

    // Focused window clears unread for on-screen pane.
    assert_eq!(
        ledger.scan_on_screen(true, &["ws-a:1:1".to_owned()]),
        vec!["ws-a".to_owned()]
    );
    assert_eq!(ledger.workspace_unread_count("ws-a"), 0);
    assert_eq!(ledger.dock_badge_count(), 0);
    assert!(!is_agent_turn_unacknowledged(500, Some(500)));
}

#[test]
fn reported_status_outranks_titles_and_ends_at_the_shell_prompt() {
    use orca_terminal::OscEvent;
    let mut m = TerminalStatusMachine::new();
    let report = OscEvent::AgentStatus(br#"{"state":"working"}"#.to_vec());
    assert!(!m.handle_osc_event(&report, 1_000).is_noop());
    assert!(m.handle_osc_event(&report, 2_000).is_noop());
    assert!(m.handle_osc_event(&report, 62_000).refreshed);

    let idle = m.handle_osc_event(&OscEvent::Title("\u{2733} Claude Code".into()), 63_000);
    assert_eq!(idle.display, TerminalDisplayStatus::Working);
    assert_eq!(idle.transition, None);

    // An agent TUI redraw with RIS is not an exit; the shell prompt is.
    m.handle_osc_event(&OscEvent::FullReset, 64_000);
    assert_eq!(m.display_status(), TerminalDisplayStatus::Working);
    let prompt = m.handle_osc_event(&OscEvent::PromptStart, 65_000);
    assert!(prompt.cleared && !prompt.pane_closed);
    assert_eq!(prompt.display, TerminalDisplayStatus::Idle);
}
