# Phase 1 RPC replay audit

The method catalog lives in `rust/spec/rpc`. The request and reply recordings live in `mobile/rpc-foundation/goldens`.

The standard shape replay counted 139 matches, 34 differences and 26 missing replies.
Its prefix filters counted three successful and four unsuccessful `files.searchPaths` calls twice.
They also counted one unsuccessful `files.readDir` call twice.

For the ordered audit, each scenario started with a fresh synthetic profile and the repository fixture from `tests/golden_replay.rs`.
I replayed all recorded requests in checkpoint order, including setup requests, then counted each in-scope request once.
The recordings contain client observations and scripted responses. They omit server database snapshots, caller credentials and fault injection.
The local transport substitutes its own credentials.

| Comparison             | Matches | Differences | No scripted reply |
| ---------------------- | ------: | ----------: | ----------------: |
| Success and error code |     136 |          29 |                26 |
| Full normalized reply  |      27 |         138 |                26 |

Full comparisons include fixture-specific repository paths, workspace data, settings, and status metadata.
The successful terminal quick command reads and update match the recorded payloads.

## Cases requiring more context

- **27 differences lack reproducible server conditions.** Six expect unavailable methods on older hosts. Four depend on transport authorization or status availability. The remaining 17 need caller permissions, locks or injected failures.
- **Hook trust** requires authenticated person context. The successful and forbidden recordings send identical trust updates. The replay server sees a local CLI caller. Keep the trust check until the transport supplies person context.
- **Settings refusals** occur on both first reads and refreshes. Some recordings change a successful read to a refusal without a server mutation. Both quick command scenarios read an empty list and send the same update. Only one scripts a settings lock.
- **Two terminal artifact reads** need daemon grant validation and refresh. The grant service must authorize the absolute path before reading it.
- **All 26 requests without replies** returned successful unary responses with the expected result keys. The client rejected 21 calls and left five unanswered. None requires streaming. Their exact replies remain unjudgeable.

## Scripted differences

| Scenario                                              | Request                                  | Observation                                                     |
| ----------------------------------------------------- | ---------------------------------------- | --------------------------------------------------------------- |
| b1                                                    | `files.searchPaths#1`                    | Expected method_not_found, received success                     |
| b1                                                    | `files.searchPaths#2`                    | Expected method_not_found, received success                     |
| diff-review-notes-refused-before-compare              | `worktree.show#1`                        | Expected internal, received success                             |
| event-router-failed-read-floor                        | `worktree.ps#1`                          | Expected runtime_error, received success                        |
| files-explorer-legacy-fallback                        | `files.readDir#1`                        | Expected method_not_found, received success                     |
| files-preview-grant-refresh                           | `files.readTerminalArtifact#1`           | Expected terminal_file_grant_expired, received method_not_found |
| files-preview-grant-refresh                           | `files.readTerminalArtifact#2`           | Expected success, received method_not_found                     |
| host-worktree-delete-archive-hook-failed              | `ui.set#1`                               | Expected success, received forbidden                            |
| inventory-lifecycle                                   | `files.searchPaths#1`                    | Expected method_not_found, received success                     |
| lifecycle-inventory-lifecycle                         | `files.searchPaths#1`                    | Expected method_not_found, received success                     |
| probe-new-tab-both-refused                            | `settings.get#1`                         | Expected refused, received success                              |
| probe-new-tab-refused-sibling-rejects                 | `settings.get#1`                         | Expected refused, received success                              |
| quick-commands-save-refused-rolls-back                | `settings.updateTerminalQuickCommands#1` | Expected settings_locked, received success                      |
| review-mark-reviewed-rolls-back                       | `worktree.set#1`                         | Expected worktree_locked, received success                      |
| sc-base-ref-repo-fallback                             | `worktree.show#1`                        | Expected refused, received success                              |
| sc-base-ref-unavailable                               | `repo.baseRefDefault#1`                  | Expected forbidden, received success                            |
| sc-base-ref-unavailable                               | `repo.list#1`                            | Expected forbidden, received success                            |
| sc-base-ref-unavailable                               | `worktree.show#1`                        | Expected method_not_found, received success                     |
| sc-create-link-failure-is-non-fatal                   | `worktree.set#1`                         | Expected internal, received success                             |
| settings-bot-overrides-refresh-refused                | `settings.get#2`                         | Expected refused, received success                              |
| settings-resume-metadata-refused                      | `settings.get#1`                         | Expected refused, received success                              |
| settings-task-hydration-refuse-after-data             | `settings.get#2`                         | Expected refused, received success                              |
| settings-workspace-context-refuse-after-data          | `settings.get#2`                         | Expected refused, received success                              |
| settings-workspace-context-refused                    | `settings.get#1`                         | Expected refused, received success                              |
| transport-capability-probe-refused-backs-off          | `status.get#1`                           | Expected status_unavailable, received success                   |
| transport-pairing-race-both-refused                   | `status.get#1`                           | Expected unauthorized, received success                         |
| transport-pairing-race-both-refused                   | `status.get#2`                           | Expected unauthorized, received success                         |
| transport-pairing-race-relay-wins-when-direct-refused | `status.get#1`                           | Expected unauthorized, received success                         |
| tw-task-preferences-resume-write                      | `ui.set#1`                               | Expected forbidden, received success                            |

## Requests without scripted replies

| Scenario                                       | Request                     | Observation     |
| ---------------------------------------------- | --------------------------- | --------------- |
| event-router-failed-read-floor                 | `worktree.ps#2`             | Unanswered      |
| lifecycle-settings-task-hydration-fulfilled    | `settings.get#2`            | Unanswered      |
| lifecycle-settings-task-hydration-fulfilled    | `ui.get#2`                  | Unanswered      |
| lifecycle-settings-workspace-context-fulfilled | `settings.get#2`            | Unanswered      |
| lifecycle-settings-workspace-context-fulfilled | `ui.get#2`                  | Unanswered      |
| matrix-worktree.home-catalog-status.get-1      | `status.get#1`              | Client rejected |
| probe-new-tab-rejects-sibling-refused          | `settings.get#1`            | Client rejected |
| sc-changes-return-from-memory                  | `repo.list#2`               | Client rejected |
| sc-changes-return-from-memory                  | `settings.get#1`            | Client rejected |
| sc-changes-return-from-memory                  | `worktree.show#2`           | Client rejected |
| sc-changes-write-reads-live                    | `repo.list#1`               | Client rejected |
| sc-changes-write-reads-live                    | `repo.list#2`               | Client rejected |
| sc-changes-write-reads-live                    | `settings.get#1`            | Client rejected |
| sc-changes-write-reads-live                    | `worktree.show#1`           | Client rejected |
| sc-changes-write-reads-live                    | `worktree.show#2`           | Client rejected |
| settings-repo-cache-expiry                     | `host.platform#2`           | Client rejected |
| settings-repo-cache-expiry                     | `repo.list#2`               | Client rejected |
| settings-repo-cache-expiry                     | `settings.get#2`            | Client rejected |
| settings-repo-cache-expiry                     | `ssh.listTargetSummaries#2` | Client rejected |
| settings-repo-metadata-single-host             | `host.platform#1`           | Client rejected |
| settings-repo-metadata-single-host             | `settings.get#1`            | Client rejected |
| settings-repo-metadata-single-host             | `ssh.listTargetSummaries#1` | Client rejected |
| settings-resume-metadata-transport-error       | `settings.get#1`            | Client rejected |
| settings-task-hydration-transport-error        | `settings.get#1`            | Client rejected |
| transport-capability-probe-cutover-reasks-fast | `status.get#1`              | Client rejected |
| tw-capabilities-cutover-retried                | `status.get#1`              | Client rejected |
