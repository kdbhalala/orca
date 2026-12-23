# Headless Claude conversation driver

Paths below start at `src/main/claude` unless specified. The Rust lifecycle is a design for T41/T42.

## Launch

Evidence comes from the installed `@anthropic-ai/claude-agent-sdk/sdk.mjs` 0.3.346 (search for `"--input-format"`, `function ft(`, `spawnClaudeCodeProcess(sn)`, `buildInitializeRequest` and `processControlRequest`). Orca supplies the executable, optional prefix arguments, cwd and environment through `claude-stream-json-connection.ts` and `child-process/claude-agent-sdk-process-spawn.ts`.

For an ordinary local launch, combine `structured/launch/claude-structured-launch-resolution.ts`, `claude-discovery-options.ts` and `claude-structured-permission-options.ts` with the SDK argument builder, in order. Brackets indicate optional arguments.

```
claude --output-format stream-json --verbose --input-format stream-json
  [--model=MODEL] --permission-prompt-tool=stdio [--resume=UUID]
  [--mcp-config JSON] --setting-sources=user,project,local [--strict-mcp-config]
  --permission-mode=default --include-partial-messages [--session-id=UUID]
  --replay-user-messages
```

Use session-id for new sessions and resume for existing transcripts. Ask maps to default, accept-edits to acceptEdits and auto to auto. Own omits the mode. Explicit full access replaces the mode with an extra `--dangerously-skip-permissions` after replay. Discovery extras precede replay. Thinking display and Chrome extras depend on launch capabilities. Custom spawn alone does not enable `--await-initialize`. The preset branch assigns only optional append, snapshot and exclusion fields. Thus the plain claude_code preset omits systemPrompt entirely. With no optional hooks, servers or suggestions, initialize sends `{"type":"control_request","request_id":"ID","request":{"subtype":"initialize","supportedDialogKinds":[]}}`.

Use login PATH and strip inherited CLAUDE_CONFIG_DIR and rejected credentials before applying the selected launch environment. `src/shared/agent-launch/startup/claude-chat-entrypoint.ts` sets CLAUDE_CODE_ENTRYPOINT=orca. Launch resolution sets CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS=1 and defaults CLAUDE_CODE_ENABLE_BG_SHELL_PRESSURE_REAP=1. SDK query defaults CLAUDE_AGENT_SDK_VERSION=0.3.346 and CLAUDE_CODE_SDK_READS_SESSION_STATE=1. Spawn removes NODE_OPTIONS and DEBUG except SDK debug mode, and disables Bun crash reporting unless configured.

## Pipes

Use one UTF-8 JSON object per line. Adopt the 8 MiB default from `src/main/jsonl-rpc/peer-limits.ts` and the 64 KiB rejection prefix from `src/shared/json-stream/main-process-ndjson-framer.ts`. Drain through newline and surface the rejection separately. The generic peer distinguishes replies and events in `peer-oversized-record.ts`. A Claude rejection must never authorize a tool.

`structured/dispatch/claude-structured-dispatch.ts` sends type=user, uuid, session_id, parent_tool_use_id=null and message={role:user,content:[text and base64 image blocks]}. Queue by omitting priority. Steer with priority=now, or next while compacting on 2.1.339+ (`cli-capabilities/claude-hook-event-versions.ts`).

Use the initialize envelope for requests `{subtype:interrupt}`, `{subtype:set_model,model}` and `{subtype:set_permission_mode,mode}`. Match `{type:control_response,response:{subtype:success,request_id,response}}` or subtype error with error text. Incoming can_use_tool carries tool_name, tool_use_id and input. The SDK echoes toolUseID inside the success payload. Allow returns `{behavior:allow,updatedInput,toolUseID}` with original or replacement input. Deny returns `{behavior:deny,message,toolUseID}`. A top-level `{type:control_cancel_request,request_id}` aborts the callback.

For AskUserQuestion, `structured/permissions/claude-prompt-registry.ts` keys questions by question text, then header, then question-N. `structured/journal/claude-structured-prompt-replies.ts` merges answers into original input. Use selected labels or free text, arrays for multiSelect, and omit skipped questions. Never allow an empty answer. Lost and cancelled requests end unanswered.

The fold, early-steer and slash-goal captures wrap output in frame records. Preserve raw fields alongside decoded system, assistant, user and result messages. Some recordings omit stream_event and control frames. They cannot establish delta parity.

## Ownership and state

Following TASKS.md T41, keep sessions in orcad across client disconnects. The POSIX helper in `native/provider-exec/provider-exec.c` gates exec and watches an owner pipe in the child session. Client restart requires only daemon ownership. Abrupt daemon death still needs the watcher or an equivalent independent guard. Windows parity remains unverified.

Start → initialize → idle → running → idle on result. While running, track tool and approval state separately and retain queued input across turn boundaries. Interrupt waits for termination evidence. The interrupt-lost and auth-failed lifecycle captures motivate separate failure paths. On process exit drain output, settle pending requests unanswered and close. The connection allows 2 seconds to drain. Keep bounded replay in memory only.

## Process and session implementation

The POSIX setup runner (`rust/crates/orca-setup/src/run.rs`) snapshots descendants and signals the process group from the owner. SIGKILL prevents that cleanup. The Unix TreeHandle in `orca-os/src/process/tree.rs` also excludes detached groups. On macOS and Linux, orcad therefore links the unchanged provider-exec helper and invokes it before starting Tokio. The launcher passes owner, gate, status, outcome and input sockets on fds 3–7. It waits for leader and watcher readiness before writing g and newline. Owner EOF triggers the native tree sweep. A normal close requires group-absent. On Windows a child trampoline waits for the parent's job assignment before spawning the CLI. The kill-on-close job owns the tree.

The daemon retains the command handle and event receiver independently of RPC connections. Only the daemon consumer takes that receiver. The session uses fresh local permission keys to prevent stale answers from matching reused wire IDs. It reserves terminal event capacity for pending requests. Unconfirmed replies remain provisional until matching tool results. Cancellation, interruption, lost transport or an ambiguous oversized record retire unresolved keys. The CLI cannot supply executable paths, arguments or environment variables.

`cli-capabilities/claude-cli-flag-support.ts` recognizes explicit unknown-option failures. `structured/startup/claude-structured-init-proof.ts` checks account.tokenSource=none with absent or none apiKeySource. `structured/launch/claude-structured-launch-flags.ts` enables --thinking-display summarized on proven support (2.1.94+) and promptSuggestions only on opt-in with support. `configuration/claude-in-chrome-default.ts` selects --chrome if configured without an override. The Rust launcher accepts these resolved choices and leaves unknown capabilities off. Account routing, capability discovery and reading Chrome preferences are outside this driver. The installed SDK and scrubbed captures establish the protocol. Only synthetic CLIs exercised the Rust implementation.
