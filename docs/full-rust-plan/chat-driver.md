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

Use session-id for new sessions and resume for existing transcripts. Ask maps to default, accept-edits to acceptEdits and auto to auto. Own omits the mode. Explicit full access replaces the mode with an extra `--dangerously-skip-permissions` after replay. Discovery extras precede replay. Thinking display and Chrome extras depend on launch capabilities. Custom spawn alone does not enable `--await-initialize`.

**System prompt and setting sources.** `CLAUDE_STRUCTURED_BASE_OPTIONS` (`structured/launch/claude-structured-launch-resolution.ts`) passes `systemPrompt={type:preset,preset:claude_code}`. The SDK's preset branch assigns only append, snapshot and exclusion fields, so no flag and no initialize field carries the plain preset (an _absent_ option would send `systemPrompt:[""]`). The sources travel only as `--setting-sources=user,project,local`. With no optional hooks, servers or suggestions, initialize sends `{"type":"control_request","request_id":"ID","request":{"subtype":"initialize","supportedDialogKinds":[]}}`.

Use the login PATH. Strip inherited CLAUDE_CONFIG_DIR, the parent-session stamps and Orca's host tokens (`src/shared/agent-launch/startup/parent-agent-session-env.ts`), NODE_OPTIONS and DEBUG. Ambient Anthropic credentials stay: the launch environment is built from the shell environment, so today's system account keeps them. The Rust driver does not drop a key the user rejected (`configuration/claude-rejected-api-key.ts` reads Claude's config). `src/shared/agent-launch/startup/claude-chat-entrypoint.ts` sets CLAUDE_CODE_ENTRYPOINT=orca. Launch resolution sets CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS=1 and defaults CLAUDE_CODE_ENABLE_BG_SHELL_PRESSURE_REAP=1. SDK query defaults CLAUDE_AGENT_SDK_VERSION=0.3.346 and CLAUDE_CODE_SDK_READS_SESSION_STATE=1. Spawn removes NODE_OPTIONS and DEBUG except SDK debug mode, and disables Bun crash reporting unless configured.

## Pipes

Use one UTF-8 JSON object per line. Adopt the 8 MiB default from `src/main/jsonl-rpc/peer-limits.ts` and the 64 KiB rejection prefix from `src/shared/json-stream/main-process-ndjson-framer.ts`. Drain through newline and surface the rejection separately. `peer-oversized-record.ts` drops an oversized event alone and ends the stream for anything a peer waits on. The SDK has no line limit. The driver drops oversized events. For an oversized control_request it answers `subtype:error` with the id from the prefix, and it ends the session if it finds no id. An outbound message over 8 MiB is refused before the first byte.

`structured/dispatch/claude-structured-dispatch.ts` sends type=user, uuid, session_id, parent_tool_use_id=null and message={role:user,content:[text and base64 image blocks]}. Queue by omitting priority. Steer with priority=now, or next while compacting on 2.1.339+ (`cli-capabilities/claude-hook-event-versions.ts`).

Use the initialize envelope for requests `{subtype:interrupt}`, `{subtype:set_model,model}` and `{subtype:set_permission_mode,mode}`. Match `{type:control_response,response:{subtype:success,request_id,response}}` or subtype error with error text. Incoming can_use_tool carries tool_name, tool_use_id and input. The SDK echoes toolUseID inside the success payload. Allow returns `{behavior:allow,updatedInput,toolUseID}` with original or replacement input. Deny returns `{behavior:deny,message,toolUseID}`. A top-level `{type:control_cancel_request,request_id}` aborts the callback, and Orca then writes no answer (`structured/permissions/claude-structured-inbound-control.ts`). The answer envelope is `{type:control_response,response:{subtype:success,request_id,response:<result>}}` (`processControlRequest`, `handleControlRequest`). The SDK skips a redelivered in-flight request_id. It processes `pending_permission_requests` only from the initialize reply. The driver declines `elicitation` with `{action:decline}` and `request_user_dialog` with `{behavior:cancelled}`, the same as Orca without a card. It refuses other subtypes, malformed requests, more than 16 open requests and an id reused with other content.

For AskUserQuestion, `structured/permissions/claude-prompt-registry.ts` keys questions by question text, then header, then question-N. `structured/journal/claude-structured-prompt-replies.ts` merges answers into original input. Use selected labels or free text, arrays for multiSelect, and omit skipped questions. Never allow an empty answer. Lost and cancelled requests end unanswered. The question arrives as can_use_tool with tool_name AskUserQuestion and input.questions. The answer is an allow whose updatedInput is the input plus `answers`. The driver rejects a plain allow for it.

Today Full access auto-allows every ask except AskUserQuestion and ExitPlanMode. The driver never auto-allows: it forwards each ask.

The fold, early-steer and slash-goal captures wrap output in frame records. Preserve raw fields alongside decoded system, assistant, user and result messages. Some recordings omit stream_event and control frames. They cannot establish delta parity.

## Ownership and state

Following TASKS.md T41, keep sessions in orcad across client disconnects. The POSIX helper in `native/provider-exec/provider-exec.c` gates exec and watches an owner pipe in the child session. Client restart requires only daemon ownership. Abrupt daemon death still needs the watcher or an equivalent independent guard. Windows parity remains unverified.

Start → initialize → idle → running → idle on result. While running, track tool and approval state separately and retain queued input across turn boundaries. Interrupt waits for termination evidence. The interrupt-lost and auth-failed lifecycle captures motivate separate failure paths. On process exit drain output, settle pending requests unanswered and close. The connection allows 2 seconds to drain. Keep bounded replay in memory only.

## Process and session implementation

The POSIX setup runner (`rust/crates/orca-setup/src/run.rs`) snapshots descendants and signals the process group from the owner. SIGKILL prevents that cleanup. The Unix TreeHandle in `orca-os/src/process/tree.rs` also excludes detached groups. So on macOS and Linux orcad links the unchanged provider-exec helper and runs it as `orcad --claude-provider` before starting Tokio. The launcher passes owner, gate, status, outcome and input sockets on fds 3–7. It waits for leader and watcher readiness before writing g and newline. Owner EOF triggers the native tree sweep. A normal close requires group-absent. On Windows a child trampoline waits for the parent's job assignment before spawning the CLI. The kill-on-close job owns the tree.

The daemon keeps the command handle and event receiver independently of RPC connections. Permission keys are fresh local UUIDs, so a late answer never matches a reused wire id. Each open request reserves one event slot for its "not answered" notice. Cancel, interrupt, turn result, exit and lost transport retire open keys. A close does not wait for a full event stream. The CLI cannot supply executable paths, arguments or environment variables.

Startup errors: **Missing** = no executable on the login PATH. **TooOld** = stderr names an unknown option (`cli-capabilities/claude-cli-flag-support.ts`). **SignedOut** = initialize reports account.tokenSource=none with absent or none apiKeySource (`structured/startup/claude-structured-init-proof.ts`), or an authentication_failed frame. **Startup** = any other early exit. The driver keeps the last 8192 stderr bytes (`provider-process/provider-stderr-tail.ts`), only to classify them. It logs nothing.

`structured/launch/claude-structured-launch-flags.ts` enables `--thinking-display summarized` on proven support (2.1.94+) and promptSuggestions only on opt-in with support. `configuration/claude-in-chrome-default.ts` selects `--chrome`. The Rust launcher accepts these resolved choices and leaves unknown ones off.

## Measured (release, macOS arm64, median of 3, 2026-12-23, load average 5)

| Idle       | orcad RSS | orcad footprint | helper processes                       | CPU in 30 s |
| ---------- | --------- | --------------- | -------------------------------------- | ----------- |
| 0 sessions | 12608 KiB | 3952 KiB        | 0                                      | 0.00 s      |
| 5 sessions | 13008 KiB | 4208 KiB        | 10: RSS 34320 KiB, footprint 16400 KiB | 0.00 s      |

One session adds 80 KiB of RSS to orcad. Its two helpers add 6.9 MiB RSS, 3.2 MiB footprint. The +1 MiB target is **missed**. The same C file as a standalone binary costs about 2.0 MiB footprint per session. One shared watcher for all sessions is needed to meet the target.

## Typed events and the replay log

`orca-agents/src/claude/events.rs` turns wire frames into `ChatEvent`: init, user, text and thinking deltas and finals, tool use and result, compaction, turn end (reason, usage, cost), rate limit, error, ask, answered, not answered, oversized, ended and frame. Subagent events carry their parent. A final block has `differs:true` when it disagrees with its deltas; the final text wins. The first event of each frame keeps the raw frame for T47.

`claude/log.rs` numbers one stream per session. It holds at most 4 MiB and 4096 events. A record over 2 MiB becomes a `truncated` stub. The driver refuses a permission request whose log record could pass 2 MiB (a frame over about 1 MiB), and reports it as oversized. So no ask is ever truncated. Open asks live outside the buffer, so a new reader always gets them. The daemon always drains the CLI into the log, so no client can block or end a session. A sequence number that is gone returns `gap`.

## RPC

All methods are private `claudeChat.*`: start, send, interrupt, answer, setModel, setPermissionMode, close, list, subscribe, unsubscribe.

**No names or shapes match today's app.** `agentSession.*` (mobile, CLI, `src/shared`) reads journal items, which need the stored journal (T47). `nativeChat.*` reads transcript files of a terminal session. Mobile and bot-share callers get no `claudeChat.*` method.

The client cannot choose the executable, arguments or environment. `cwd` must be an existing absolute folder. `bypassPermissions` needs that explicit value. Error texts are fixed strings.

Subscribe frames are `chat.ready`, `chat.events` (256 KiB batches), `chat.gap` and `end`. The local socket streams `claudeChat.*` on a dedicated connection. Over WebSocket, chat frames are never evicted. `terminal.unsubscribe`, `runtime.clientEvents.unsubscribe` and `claudeChat.unsubscribe` end only subscriptions of the calling connection, as the TypeScript runtime does. On the local socket, close the stream connection instead.

Limits: a request is at most 1 MiB, which limits images. The local socket takes 48 clients, and each stream holds one. During a long replay, WebSocket output can starve inbound frames. Runtime clients reach streaming only through E2EE.

## Measured, typed events and RPC (release, macOS arm64, median of 3, 2026-12-23, load average 13)

| Measure                           | Base `73bcbc580` | New              |
| --------------------------------- | ---------------- | ---------------- |
| orcad ready                       | 26.2 ms          | 27.5 ms          |
| Idle RSS, 0 sessions              | 12624 KiB        | 12592 KiB        |
| Binary size                       | 13277568 B       | 13659952 B       |
| CLI output to client, p50 / p99   | n/a              | 0.078 / 0.284 ms |
| RSS growth, 100 MB, no reader     | n/a              | 5776 KiB         |
| RSS growth, 100 MB, with a reader | n/a              | 8784 KiB         |

The load was high, so read the timings as upper bounds.

## Not proven or left out

- Nothing ran against the real CLI. The protocol comes from SDK 0.3.346 and the scrubbed captures.
- Windows and Linux code is not compiled or run. Windows finds only `claude.exe`.
- Install-folder fallbacks for a CLI outside PATH, account routing, rejected API keys, `--add-dir`, user launch arguments, capability probes and Chrome preferences are not ported.
- The RPC was tested over the local socket only, not over WebSocket or E2EE.
