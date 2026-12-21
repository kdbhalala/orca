//! Byte-for-byte round-trip tests against TS ID composers and RPC error fixtures.

use orca_core::{
    ClassifiedError, ClassifiedErrorType, HostId, HostIdKind, HostScopedWorktreeKey, IdParseError,
    PaneId, PaneKey, ParsedSharedFolderWorkspaceId, PersonWorkspaceKey, PersonWorkspaceRef,
    ProjectId, PtyId, RpcError, RpcFrame, RpcResponse, SessionId, TabId, UNRESOLVED_OWNER_HOST_ID,
    WorkspaceId, WorkspaceKind, WorktreeId, has_runtime_rpc_error_code,
    read_runtime_rpc_error_code, rpc_error_codes, windows_drive_separator_key,
};
use serde_json::json;

#[test]
fn host_id_round_trips_ts_spellings() {
    assert_eq!(HostId::local().as_str(), "local");
    assert!(HostId::local().is_local());
    assert!(!HostId::local().is_remote());

    let ssh = HostId::to_ssh("ssh-box");
    assert_eq!(ssh.as_str(), "ssh:ssh-box");
    assert_eq!(ssh.ssh_target_id().as_deref(), Some("ssh-box"));
    assert!(ssh.is_remote());

    let ssh_special = HostId::to_ssh("box|a b/c");
    assert_eq!(ssh_special.as_str(), "ssh:box%7Ca%20b%2Fc");
    assert_eq!(
        HostId::parse(ssh_special.as_str()).unwrap().ssh_target_id(),
        Some("box|a b/c".to_owned())
    );

    let rt_raw = HostId::parse("runtime:wsl:Ubuntu").unwrap();
    assert_eq!(rt_raw.as_str(), "runtime:wsl:Ubuntu");
    let rt_canon = HostId::canonical("runtime:wsl:Ubuntu").unwrap();
    assert_eq!(rt_canon.as_str(), "runtime:wsl%3AUbuntu");
    assert_eq!(rt_canon.parsed().unwrap().kind(), HostIdKind::Runtime);

    // Unencoded `|` must fail so HostScopedWorktreeKey cannot be rebound.
    assert!(matches!(
        HostId::parse("ssh:bad|target"),
        Err(IdParseError::InvalidHostId(_))
    ));
    assert!(HostId::parse("").is_err());
    assert!(HostId::parse("ssh:%ZZ").is_err());
    assert!(HostId::parse("local ").unwrap().is_local());

    assert_eq!(
        HostId::parse_routable(UNRESOLVED_OWNER_HOST_ID),
        Err(IdParseError::UnresolvedOwnerHost)
    );
    assert!(HostId::unresolved_owner().is_unresolved_owner());
    assert_eq!(HostId::from_connection_id(None).as_str(), "local");
    assert_eq!(
        HostId::from_connection_id(Some("wsl-box")).as_str(),
        "ssh:wsl-box"
    );
}

#[test]
fn worktree_and_main_worktree_id_match_ts_fixtures() {
    // Vectors copied from src/shared/worktree/main-worktree-id.test.ts.
    assert_eq!(
        WorktreeId::main_for_repo("repo", r"C:\Users\me\app", false, None).as_str(),
        "repo::C:/Users/me/app"
    );
    assert_eq!(
        WorktreeId::main_for_repo("repo", r"C:\Users\me\notes", true, None).as_str(),
        r"repo::C:\Users\me\notes"
    );
    assert_eq!(
        WorktreeId::main_for_repo("repo", r"C:\Users\me\app", false, Some(r"C:\Users\me\app"))
            .as_str(),
        r"repo::C:\Users\me\app"
    );
    assert_eq!(
        WorktreeId::main_for_repo("repo", "/home/me/app", false, None).as_str(),
        "repo::/home/me/app"
    );
    assert_eq!(
        WorktreeId::main_for_repo("repo", r"\\wsl.localhost\Ubuntu\app", false, None).as_str(),
        r"repo::\\wsl.localhost\Ubuntu\app"
    );

    let folder_instance =
        WorktreeId::parse("repo::/Users/me/notes::workspace:550e8400-e29b-41d4-a716-446655440000")
            .unwrap();
    assert!(folder_instance.is_folder_workspace_instance());
    assert_eq!(
        folder_instance
            .split_for_filesystem()
            .unwrap()
            .worktree_path,
        "/Users/me/notes"
    );
    assert_eq!(folder_instance.path_basename().as_deref(), Some("notes"));
    assert_eq!(
        windows_drive_separator_key(r"repo::C:\work\tree"),
        "repo::C:/work/tree"
    );

    let project = ProjectId::parse("proj-1").unwrap();
    assert_eq!(project.as_str(), "proj-1");
    assert!(ProjectId::parse("").is_err());
}

#[test]
fn host_scoped_worktree_key_and_workspace_id_round_trip() {
    let host = HostId::to_ssh("my-box");
    let wt = WorktreeId::compose("repo", "/tmp/a|b");
    let key = HostScopedWorktreeKey::compose(Some(&host), &wt);
    assert_eq!(key.as_str(), "ssh:my-box|repo::/tmp/a|b");
    assert_eq!(key.host_id().unwrap().as_str(), "ssh:my-box");
    assert_eq!(key.worktree_id(), "repo::/tmp/a|b");

    let empty_host = HostScopedWorktreeKey::parse("|repo::/tmp/x").unwrap();
    assert!(empty_host.host_id().is_none());
    assert_eq!(empty_host.worktree_id(), "repo::/tmp/x");
    assert!(HostScopedWorktreeKey::parse("repo::/tmp/x").is_err());

    let ws_wt = WorkspaceId::worktree(&wt);
    assert_eq!(ws_wt.kind(), WorkspaceKind::Worktree);
    assert_eq!(ws_wt.as_str(), "worktree:repo::/tmp/a|b");
    assert_eq!(WorkspaceId::parse(ws_wt.as_str()).unwrap(), ws_wt);

    let ws_folder = WorkspaceId::folder("folder-1");
    assert_eq!(ws_folder.kind(), WorkspaceKind::Folder);
    assert_eq!(ws_folder.as_str(), "folder:folder-1");
    assert_eq!(
        WorkspaceId::folder_id_of_selector("id:folder:folder-1"),
        Some("folder-1")
    );
    assert_eq!(
        WorkspaceId::normalize_session_key_to_workspace_id("ssh:my-box|repo::/tmp/a"),
        "repo::/tmp/a"
    );

    let person = PersonWorkspaceKey::compose(&PersonWorkspaceRef {
        folder_workspace_id: "home 1".to_owned(),
        bot_id: "bot:1".to_owned(),
        account_id: "acct@1".to_owned(),
    });
    assert_eq!(person.as_str(), "person:home%201:bot%3A1:acct%401");
    assert_eq!(
        person.home_workspace_id().unwrap().as_str(),
        "folder:home 1"
    );

    let shared = ParsedSharedFolderWorkspaceId::compose("share_1", "f-1");
    assert_eq!(shared, "shared~share_1~f-1");
    assert_eq!(
        ParsedSharedFolderWorkspaceId::compose("share_1", &shared),
        shared
    );
    assert_eq!(
        ParsedSharedFolderWorkspaceId::share_id_of_environment("shared-bot-share_1"),
        Some("share_1")
    );
}

#[test]
fn terminal_ids_round_trip_byte_for_byte() {
    let tab = TabId::parse("tab-1").unwrap();
    assert!(TabId::parse("bad:tab").is_err());
    let mirror = TabId::to_web_terminal_surface("tab-1::leaf-2");
    assert_eq!(mirror.as_str(), "web-terminal-tab-1%3A%3Aleaf-2");
    assert_eq!(
        TabId::to_host_session_tab_id(mirror.as_str()),
        "tab-1::leaf-2"
    );
    assert!(!TabId::is_valid_mirrored_host_tab_id(mirror.as_str()));
    let valid_mirror = TabId::to_web_terminal_surface("tab-1");
    assert_eq!(valid_mirror.as_str(), "web-terminal-tab-1");
    assert!(TabId::is_valid_mirrored_host_tab_id(valid_mirror.as_str()));

    let pane = PaneId::parse("550e8400-e29b-41d4-a716-446655440000").unwrap();
    assert!(PaneId::parse("550E8400-E29B-41D4-A716-446655440000").is_err());
    let pane_key = PaneKey::make(&tab, &pane);
    assert_eq!(
        pane_key.as_str(),
        "tab-1:550e8400-e29b-41d4-a716-446655440000"
    );
    assert_eq!(PaneKey::parse(pane_key.as_str()).unwrap(), pane_key);
    assert_eq!(
        PaneKey::to_host_session_pane_key(
            "web-terminal-tab-1%3A%3Aabc:550e8400-e29b-41d4-a716-446655440000"
        ),
        "tab-1:550e8400-e29b-41d4-a716-446655440000"
    );

    let ssh_pty = PtyId::to_app_ssh("ssh:conn 1", "pty-42").unwrap();
    assert_eq!(ssh_pty.as_str(), "ssh:conn%201@@pty-42");
    assert!(ssh_pty.is_remote_execution_host());
    assert_eq!(
        PtyId::to_relay_ssh("conn 1", ssh_pty.as_str()).unwrap(),
        "pty-42"
    );
    assert!(matches!(
        PtyId::to_relay_ssh("other", ssh_pty.as_str()),
        Err(IdParseError::SshPtyConnectionMismatch { .. })
    ));

    let remote_pty = PtyId::to_remote_runtime("handle 1", Some("env:1"));
    assert_eq!(remote_pty.as_str(), "remote:env%3A1@@handle%201");
    let parsed_remote = PtyId::parse_remote_runtime(remote_pty.as_str()).unwrap();
    assert_eq!(parsed_remote.environment_id.as_deref(), Some("env:1"));
    assert_eq!(parsed_remote.handle, "handle 1");
    assert_eq!(PtyId::decode_saved_local("local|99"), "99");
    assert!(PtyId::parse("123").unwrap().is_local_counter());

    let session = SessionId::mint_serve("repo::/home/me/app", "uuid-1");
    assert_eq!(session.as_str(), "repo::/home/me/app@@serve-uuid-1");
    assert!(session.is_serve_minted());
    assert_eq!(session.worktree_id().as_deref(), Some("repo::/home/me/app"));
    assert!(session.is_owned_by_worktree("repo::/home/me/app"));
    assert!(!session.is_owned_by_worktree("repo::/other"));

    let win_session = SessionId::parse(r"repo::C:\work\app@@serve-1").unwrap();
    assert!(win_session.is_owned_by_worktree("repo::C:/work/app"));
}

#[test]
fn rpc_error_and_envelope_match_ts_fixtures() {
    // Vectors copied from src/shared/remote-runtime/rpc/runtime-rpc-error-code.test.ts.
    let known = [
        rpc_error_codes::INVALID_ARGUMENT,
        rpc_error_codes::SELECTOR_NOT_FOUND,
        rpc_error_codes::RUNTIME_ERROR,
    ];
    let flattened = RpcError::new(
        rpc_error_codes::RUNTIME_ERROR,
        rpc_error_codes::SELECTOR_NOT_FOUND,
    );
    assert!(has_runtime_rpc_error_code(
        &flattened,
        rpc_error_codes::SELECTOR_NOT_FOUND
    ));
    assert_eq!(
        read_runtime_rpc_error_code(&flattened, &known),
        Some(rpc_error_codes::SELECTOR_NOT_FOUND)
    );
    let prefixed = RpcError::new(
        rpc_error_codes::RUNTIME_ERROR,
        "Request failed:   selector_not_found",
    );
    assert_eq!(
        read_runtime_rpc_error_code(&prefixed, &known),
        Some(rpc_error_codes::SELECTOR_NOT_FOUND)
    );
    let unknown = RpcError::new("session_token_abc123", "bad");
    assert_eq!(
        read_runtime_rpc_error_code(&unknown, &known),
        Some("other_code")
    );

    let frame_json = json!({
        "id": "frame-1",
        "ok": false,
        "error": {
            "code": "invalid_runtime_response",
            "message": "too large",
            "data": { "reason": "json_structure_limit" }
        },
        "_meta": { "runtimeId": null }
    });
    let frame: RpcFrame<serde_json::Value> = serde_json::from_value(frame_json.clone()).unwrap();
    match &frame {
        RpcFrame::Response(RpcResponse::Failure(fail)) => {
            assert!(fail.error.is_json_structure_limit());
        }
        other => panic!("unexpected frame: {other:?}"),
    }
    assert_eq!(serde_json::to_value(&frame).unwrap(), frame_json);

    let keepalive: RpcFrame<serde_json::Value> =
        serde_json::from_value(json!({ "_keepalive": true })).unwrap();
    assert!(matches!(keepalive, RpcFrame::Keepalive(_)));
    assert!(
        serde_json::from_value::<RpcFrame<serde_json::Value>>(json!({
            "id": "f",
            "ok": false,
            "result": {}
        }))
        .is_err()
    );

    let classified = ClassifiedError {
        error_type: ClassifiedErrorType::RateLimited,
        message: "rate limited".to_owned(),
        code: Some("gh_429".to_owned()),
        detail: None,
    };
    let val = serde_json::to_value(&classified).unwrap();
    assert_eq!(
        val,
        json!({
            "type": "rate_limited",
            "message": "rate limited",
            "code": "gh_429"
        })
    );
}
