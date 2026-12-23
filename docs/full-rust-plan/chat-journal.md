# The stored chat journal (orcad, Claude chats)

Crate `rust/crates/orca-chat`. Paths below are under `src/`.

## File and version

- `<data dir>/agent-session-domain.db`, `user_version` 2 (`main/native-chat/agent-session-journal/database/journal-domain-database.ts`). The older `agent-session-journal.db` is not used.
- The schema is today's, with every index, trigger and seed row. The test `main/agent-hooks/installation/rust-chat-journal-assets.test.ts` dumps it into `orca-chat/assets/schema.sql`.
- A new file gets `auto_vacuum=INCREMENTAL` and WAL, as today. Folder 0700, file 0600.
- A version other than 2 is refused and the file is not changed. A folder with only the legacy database is refused.
- One writer: an OS lock on `agent-session-domain.db.writer.lock`, plus orcad's instance lock. Today's `native/journal-file-lock` locks the database bytes to shut SQLite out, so a process that also opens SQLite cannot hold it. **The Electron app does not take the new lock. Do not point it and orcad at one data folder at the same time.**

## Tables

- Written: `journal_items`, `journal_events`, `journal_chat_state`, `journal_provider_activity`, and `agent_session_store_meta` (key `orcad.chat.<sessionId>`, value `{cwd}`; ours, for resume).
- Read: `journal_items`, `journal_events`, `journal_chat_state`, `agent_session_store_meta`.

## Items

Shapes: `shared/agent-session/agent-session-journal-*.ts`, built as in `main/claude/structured/journal`.

| Item                                   | `body.kind`                                   | Source                                                        |
| -------------------------------------- | --------------------------------------------- | ------------------------------------------------------------- |
| User message, assistant text, thinking | `message` (`role` user, assistant, reasoning) | `claude-message-journaling.ts`, `claude-streamed-thinking.ts` |
| Tool call and result                   | `tool-call`                                   | `claude-structured-item-translation.ts`                       |
| Turn start and end, duration           | `turn`                                        | `claude-result-journaling.ts`                                 |
| Approval and question, with outcome    | `approval`, `question`                        | `claude-structured-prompt-items.ts`                           |
| Compaction                             | `status`                                      | `claude-journal-compactions.ts`                               |
| Errors                                 | `status`, tone `error`                        | `claude-result-journaling.ts`, `claude-assistant-failures.ts` |

Subagent rows carry `agentId` and `providerParentRef`. Tool output keeps 64 KiB (head and tail). Prompt text keeps 128 KiB. Tool detail keeps 4000 characters.

## Identity and order

- Item ids are today's (`shared/agent-session/agent-session-journal-item-key.ts`).
- `epoch`: one per chat, set at creation.
- `sequence`: the chat's write counter. An item keeps the sequence of its first write; each write also adds a `journal_events` row with the new head.
- `ordinal`: creation position in the chat. `revision`: +1 for each write (`journal-domain-item-row-write.ts`).
- A history page orders by `(sequence, sequence_index, ordinal)` through `journal_items_visible_position`.

## Writing

- CLI events never wait for the disk. Waiting revisions of one item merge.
- One transaction every 75 ms. A user message, an ask, an answer and a turn end commit at once.
- The user message commits before it goes to the CLI. If that fails, the client gets an error and the message is not sent.
- A failed batch is retried. The client gets a `journalWriteFailed` event. The backlog is bounded at 32 MiB; a person's message is never dropped.

## After a crash

A crash loses at most the last 75 ms of streamed text. At the next open, running turns become `interrupted`, running tools `failed` (`endedAs: interrupted`), open asks `cancelled` (`cancelCause: restarted`), and running thinking `completed`. The chat resumes with `claudeChat.start {resume}`.

## RPC

A reply cuts long strings in an item over 256 KiB and marks it `truncated`. If the item is still over 256 KiB, a note replaces its body.

`agentSession.*` is not served. Its history, state and list replies (`shared/agent-session/agent-session-wire*.ts`) need session records, submissions, queue state and capabilities that orcad does not store. A partial reply would not be exact.

- `claudeChat.chats {workspaceId?}`: newest first. A chat without items (a failed start) is not listed.
- `claudeChat.history {sessionId, before?, limit?}`: newest page, `cursor`, `headSequence`.
- `claudeChat.state {sessionId}`: newest turn and open items.
- `claudeChat.subscribe {sessionId, afterSequence}`: `chat.items` batches. Start from `headSequence`. An item can repeat; keep its newest `revision`.
- `claudeChat.start` also takes `workspaceId` (default: `cwd`).

## Differences from today's rows

The golden test compares stored rows for 5 recorded sessions and 1 synthetic one. It maps only these:

- Approval and question ids use orcad's ask key, not the CLI request key.
- A status row for a result without an id has a random number.
- A thinking row's `observedAt` is its first delta, not its block start.

Not covered by the golden data:

- `sequence` and `revision` differ for streamed text, because batches differ.
- `wire_*`, `detail_json`, `outline_source_json` and `output_blob` stay empty; large output is in `payload_json`.

## Left out (open)

- UI, search, forks, bots, connectors, other providers, WSL and SSH transcripts.
- Import of old histories and migration from older schemas.
- Retention and cleanup: `journal_events` grows without limit.
- `agent_session_records`, so **today's app opens the file but does not list these chats**.
- Submission attempts, usage and cost figures, context usage, API retry rows, usage-limit facts, informational rows, subagent roster rows.
- Image attachments are sent to the CLI but not stored.
