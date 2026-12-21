//! Round-trip tests against real `mobile/rpc-foundation/goldens/` JSON recordings.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use orca_core::RpcResponse;
use orca_core::models::host::{HostPlatformResult, SshTargetSummariesResult, StatusGetResult};
use orca_core::models::settings::SettingsGetResult;
use orca_core::models::terminal::{
    SessionTabCreateResult, SessionTabsListResult, TerminalDisplayModeResult,
    TerminalQuickCommandsResult, TerminalReadResult, TerminalSendResult,
};
use orca_core::models::workspace::{
    FolderWorkspaceListResult, ProjectGroupListResult, RepoListResult, RuntimeWorktreeCreateResult,
    RuntimeWorktreePsResult, RuntimeWorktreeShowResult,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

fn goldens_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../mobile/rpc-foundation/goldens")
}

/// Decodes golden recording sentinels (`$rpc: "null"`, `$rpc: "absent"`, `$rpc: "undefined"`)
/// and normalizes object key order for deterministic comparison.
fn normalize_golden(value: Value) -> Option<Value> {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(tag)) = map.get("$rpc")
                && map.len() == 1
            {
                return match tag.as_str() {
                    "null" => Some(Value::Null),
                    "absent" | "undefined" => None,
                    _ => Some(Value::Object(map)),
                };
            }
            let sorted: BTreeMap<String, Value> = map
                .into_iter()
                .filter_map(|(k, v)| normalize_golden(v).map(|nv| (k, nv)))
                .collect();
            let out: Map<String, Value> = sorted.into_iter().collect();
            Some(Value::Object(out))
        }
        Value::Array(items) => Some(Value::Array(
            items.into_iter().filter_map(normalize_golden).collect(),
        )),
        other => Some(other),
    }
}

fn check<T: DeserializeOwned + Serialize>(reply: Value, source: &str) {
    let expected = normalize_golden(reply).expect("reply");
    let bytes = serde_json::to_vec(&expected).unwrap();
    if expected["ok"] == true && expected.get("result").is_none() {
        let ack: orca_core::envelope::RpcAck = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(serde_json::to_value(ack).unwrap(), expected, "{source}");
        return;
    }
    let decoded: RpcResponse<T> =
        serde_json::from_slice(&bytes).unwrap_or_else(|err| panic!("{source}: {err} {expected}"));
    assert_eq!(serde_json::to_value(decoded).unwrap(), expected, "{source}");
}

#[test]
fn phase1_golden_rpc_payloads_round_trip() {
    type Check = fn(Value, &str);
    let checks: BTreeMap<&str, Check> = BTreeMap::from([
        ("worktree.ps", check::<RuntimeWorktreePsResult> as Check),
        (
            "worktree.show",
            check::<Option<RuntimeWorktreeShowResult>> as Check,
        ),
        (
            "worktree.create",
            check::<RuntimeWorktreeCreateResult> as Check,
        ),
        ("repo.list", check::<RepoListResult> as Check),
        (
            "folderWorkspace.list",
            check::<FolderWorkspaceListResult> as Check,
        ),
        (
            "projectGroup.list",
            check::<ProjectGroupListResult> as Check,
        ),
        ("session.tabs.list", check::<SessionTabsListResult> as Check),
        (
            "session.tabs.createTerminal",
            check::<SessionTabCreateResult> as Check,
        ),
        ("terminal.read", check::<TerminalReadResult> as Check),
        ("terminal.send", check::<TerminalSendResult> as Check),
        (
            "terminal.setDisplayMode",
            check::<TerminalDisplayModeResult> as Check,
        ),
        ("settings.get", check::<Option<SettingsGetResult>> as Check),
        (
            "settings.getTerminalQuickCommands",
            check::<TerminalQuickCommandsResult> as Check,
        ),
        ("host.platform", check::<HostPlatformResult> as Check),
        (
            "ssh.listTargetSummaries",
            check::<SshTargetSummariesResult> as Check,
        ),
        ("status.get", check::<Option<StatusGetResult>> as Check),
        (
            "settings.updateTerminalQuickCommands",
            check::<TerminalQuickCommandsResult> as Check,
        ),
    ]);
    let mut successes = BTreeMap::new();
    let mut total = 0;
    for entry in fs::read_dir(goldens_dir()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let Some(values) = doc["values"].as_object_mut() else {
            continue;
        };
        for (key, entry) in values {
            let Some((method, _)) = entry
                .get("name")
                .and_then(Value::as_str)
                .and_then(|name| name.split_once('#'))
            else {
                continue;
            };
            let Some((&name, check)) = checks.get_key_value(method) else {
                continue;
            };
            let Some(reply) = entry.get_mut("settlement").and_then(|s| s.get_mut("value")) else {
                continue;
            };
            let Some(ok) = reply["ok"].as_bool() else {
                continue;
            };
            if ok {
                *successes.entry(name).or_insert(0usize) += 1;
            }
            check(reply.take(), &format!("{} {name} {key}", path.display()));
            total += 1;
        }
    }
    for name in checks.keys() {
        assert!(successes.contains_key(name), "missing golden for {name}");
    }
    eprintln!("{total} golden replies across {} methods", checks.len());
}

#[test]
fn rpc_frame_serde_round_trip_under_5us_in_release() {
    let raw = r#"{"id":"frame-42","ok":true,"result":{"worktrees":[{"displayName":"Feature Alpha","repo":"orca","status":"working","worktreeId":"repo-1::/work/alpha","hostId":"local","branch":"feat/alpha","isArchived":false,"isMainWorktree":false},{"displayName":"Fix Beta","repo":"orca","status":"idle","worktreeId":"repo-1::/work/beta","hostId":"ssh:dev-box","branch":"fix/beta","isArchived":false,"isMainWorktree":false}]},"_meta":{"runtimeId":"rt-1"}}"#;
    let frame: RpcResponse<RuntimeWorktreePsResult> = serde_json::from_str(raw).unwrap();

    // Warm up allocator.
    for _ in 0..100 {
        let bytes = serde_json::to_vec(&frame).unwrap();
        let _: RpcResponse<RuntimeWorktreePsResult> = serde_json::from_slice(&bytes).unwrap();
    }

    let iterations = 10_000usize;
    let start = Instant::now();
    for _ in 0..iterations {
        let bytes = serde_json::to_vec(std::hint::black_box(&frame)).unwrap();
        let decoded: RpcResponse<RuntimeWorktreePsResult> =
            serde_json::from_slice(std::hint::black_box(&bytes)).unwrap();
        std::hint::black_box(decoded);
    }
    let elapsed = start.elapsed();
    let avg_ns = elapsed.as_nanos() / iterations as u128;
    eprintln!(
        "serde round-trip: {iterations} iters in {elapsed:?} (avg {avg_ns} ns / {:.3} us)",
        avg_ns as f64 / 1000.0
    );
    #[cfg(not(debug_assertions))]
    assert!(
        avg_ns <= 5_000,
        "serde round-trip exceeded 5 us target: {avg_ns} ns"
    );
}

#[test]
fn host_scoped_lists_and_null_metadata_round_trip() {
    use orca_core::models::terminal::RuntimeTerminalListResult;
    use orca_core::models::workspace::RuntimeWorktreeListResult;
    use serde_json::json;

    check::<RuntimeTerminalListResult>(
        json!({"id":"1","ok":true,"result":{
            "terminals":[{"handle":"term-1","ptyId":null,"incarnationId":null,
                "worktreeId":"folder:notes","worktreePath":"/notes","branch":"",
                "tabId":"tab-1","leafId":"leaf-1","title":null,"connected":false,
                "writable":false,"lastOutputAt":null,"executionHostId":"ssh:dev",
                "exitCause":{"kind":"exited","exitCode":0},"verdict":"exited",
                "attention":{"shownRemotely":true,"lastInputAt":null}}],
            "totalCount":1,"truncated":false,
            "hostScope":{"hostIds":["ssh:dev"],"omittedHostIds":["local"]}
        }}),
        "terminal.list",
    );
    check::<FolderWorkspaceListResult>(
        json!({"id":"2","ok":true,"result":{
            "folderWorkspaces":[{"id":"notes","name":"Notes","projectGroupId":"group",
                "folderPath":"/notes","executionHostId":"ssh:dev","connectionId":null,
                "isArchived":false,"isUnread":false,"isPinned":true,"linkedTask":null}]
        }}),
        "folderWorkspace.list",
    );
    check::<RuntimeWorktreeListResult>(
        json!({"id":"3","ok":true,"result":{
            "worktrees":[{"id":"repo::/src","hostId":"local","linkedPR":null,"childWorktreeIds":[]}],
            "totalCount":1,"truncated":false
        }}),
        "worktree.list",
    );
    check::<TerminalReadResult>(
        json!({"id":"4","ok":false,
        "error":{"code":"internal","message":"read failed","data":null}}),
        "terminal.read",
    );
}
