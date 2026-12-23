# Headless Claude conversation driver

Paths below start at `src/main/claude` unless specified. The Rust lifecycle is a design for T41/T42.

## Launch

`structured/launch/claude-structured-launch-resolution.ts` selects Claude Code's preset, setting sources, partial messages, `--replay-user-messages`, permission policy (default ask), and resume with the provider session ID when available. The slash-goal capture confirms replay on 2.1.280. The proposed direct arguments are `--input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio` plus replay and conditional `--resume`, `--model` and `--permission-mode`. The captures do not prove the complete SDK argv, minimum version or initialization flags.

`claude-stream-json-connection.ts` passes the executable, workspace cwd and child environment to query. It removes inherited CLAUDE_CONFIG_DIR, applies launch overrides and deletions, filters rejected API keys and sets the chat entrypoint. Rust must resolve the executable with the login PATH. No capture proves the final PATH or environment.

## Pipes

Use one UTF-8 JSON object per line. Adopt the 8 MiB default from `src/main/jsonl-rpc/peer-limits.ts` and the 64 KiB rejection prefix from `src/shared/json-stream/main-process-ndjson-framer.ts`. Drain through newline and surface the rejection separately. The generic peer distinguishes replies and events in `peer-oversized-record.ts`. A Claude rejection must never authorize a tool.

The connection queues user envelopes. `__fixtures__/claude-agent-sdk-scripted-cli.mjs` reads control_request with request_id and request.subtype and sends control_response with response.request_id, subtype and payload. Plan to correlate initialize, interrupt, set_model and set_permission_mode this way. Route inbound can_use_tool and user questions to a pending map. Allow only an explicit matching answer, optionally with updated input. Deny with a message. Cancellation or loss ends the request unanswered. The scripted peer alone cannot prove all control payloads.

The fold, early-steer and slash-goal captures wrap output in frame records. Preserve raw fields alongside decoded system, assistant, user and result messages. Some recordings omit stream_event and control frames. They cannot establish delta parity.

## Ownership and state

Following TASKS.md T41, keep sessions in orcad across client disconnects. The POSIX helper in `native/provider-exec/provider-exec.c` gates exec and watches an owner pipe in the child session. Client restart requires only daemon ownership. Abrupt daemon death still needs the watcher or an equivalent independent guard. Windows parity remains unverified.

Start → initialize → idle → running → idle on result. While running, track tool and approval state separately and retain queued input across turn boundaries. Interrupt waits for termination evidence. The interrupt-lost and auth-failed lifecycle captures motivate separate failure paths. On process exit drain output, settle pending requests unanswered and close. The connection allows 2 seconds to drain. Keep bounded replay in memory only.
