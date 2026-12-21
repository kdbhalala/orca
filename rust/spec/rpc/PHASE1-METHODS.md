# Phase 1 daemon RPC methods

Exact method list for the Phase 1 headless `orcad` daemon, derived from `rust/spec/rpc/methods.json`,
`mobile/rpc-foundation/goldens/` (118 recordings), `mobile/src/` (non-test source), and `src/cli/` (non-test source).

## Summary

| Metric | Count |
| --- | ---: |
| Total registry methods (`methods.json`) | 1328 |
| Phase 1 subsystem methods in registry | 408 |
| Phase 4 subsystem methods in registry | 920 |
| Mobile allowlist (`MOBILE_RPC_METHOD_ALLOWLIST`) | 640 |
| Golden recording files | 118 |
| Distinct methods sent in goldens | 93 (57 Phase 1, 36 Phase 4, 0 missing from registry) |
| **Phase 1 required union (goldens ∪ `mobile/src` ∪ `src/cli`)** | **207** (203 unary, 4 stream) |
| — in goldens | 57 |
| — referenced in `mobile/src/` | 160 |
| — referenced in `src/cli/` | 79 |
| — referenced in both `mobile/src/` and `src/cli/` | 36 |
| — in `MOBILE_RPC_METHOD_ALLOWLIST` | 170 |
| Phase 1 registry methods not referenced by goldens/`mobile/src`/`src/cli` | 201 |

## Notes and caveats

- Source scan matches quoted method literals (`"ns.method"`) against `methods.json`. Four methods sent in goldens (`mobileWeb.bundle.manifest`, `mobileWeb.bundle.chunk`, `notifications.unsubscribe`, `runtime.clientEvents.unsubscribe`) did not appear as literals in `mobile/src/` because shared helpers under `src/shared/` or dynamic builders construct them; they are included via the golden union.
- Four literals found in `mobile/src/` are absent from `MOBILE_RPC_METHOD_ALLOWLIST`: `bots.chats.open`, `orchestration.sessionWorkers`, `plugins.panelAction`, and `ui.setWorkspaceNotificationMuted` (only `ui.setWorkspaceNotificationMuted` is Phase 1; verify whether mobile calls it before exposing it).
- Streaming methods (`kind = stream`) are rejected on the Unix/named-pipe transport with `method_not_supported` and run over WebSocket only (see `TRANSPORT.md` §2–§3).
- `status.get` must advertise only the capabilities Phase 1 actually implements (see `TRANSPORT.md` §7). Clients feature-gate on capability strings, so omitting a Phase 4 capability is safe.
- Golden count ties break by total unique requests in goldens, then caller breadth (`mobile/src` + `src/cli`), then method name.

## 1. Required Phase 1 methods (207)

Ranked by golden count. Methods 1–57 appear in `mobile/rpc-foundation/goldens/`; methods 58–207 are referenced by `mobile/src/` and/or `src/cli/` without a golden recording.

| # | Method | Subsystem | Kind | Goldens | Requests | Mobile allowlist | `mobile/src` | `src/cli` |
| ---: | --- | --- | --- | ---: | ---: | --- | --- | --- |
| 1 | `settings.get` | settings | unary | 28 | 34 | yes | yes | yes |
| 2 | `repo.list` | workspaces | unary | 22 | 25 | yes | yes | yes |
| 3 | `status.get` | core | unary | 20 | 29 | yes | yes | yes |
| 4 | `worktree.show` | workspaces | unary | 13 | 20 | yes | yes | yes |
| 5 | `ui.get` | core | unary | 9 | 14 | yes | yes | no |
| 6 | `runtime.clientEvents.subscribe` | core | stream | 9 | 12 | yes | yes | no |
| 7 | `preflight.check` | core | unary | 8 | 12 | yes | yes | no |
| 8 | `terminal.send` | terminals | unary | 7 | 11 | yes | yes | yes |
| 9 | `git.status` | git | unary | 5 | 11 | yes | yes | yes |
| 10 | `worktree.ps` | workspaces | unary | 5 | 6 | yes | yes | yes |
| 11 | `worktree.set` | workspaces | unary | 5 | 6 | yes | yes | yes |
| 12 | `preflight.detectRemoteAgents` | core | unary | 5 | 5 | yes | yes | no |
| 13 | `session.tabs.createTerminal` | terminals | unary | 5 | 5 | yes | yes | no |
| 14 | `files.searchPaths` | files | unary | 4 | 7 | yes | yes | no |
| 15 | `worktree.create` | workspaces | unary | 4 | 5 | yes | yes | yes |
| 16 | `clipboard.startImageUpload` | core | unary | 4 | 5 | yes | yes | no |
| 17 | `files.list` | files | unary | 4 | 5 | yes | yes | no |
| 18 | `ssh.listTargetSummaries` | core | unary | 3 | 4 | yes | yes | yes |
| 19 | `host.platform` | core | unary | 3 | 4 | yes | yes | no |
| 20 | `folderWorkspace.list` | workspaces | unary | 3 | 3 | yes | yes | yes |
| 21 | `preflight.detectAgents` | core | unary | 3 | 3 | yes | yes | yes |
| 22 | `projectGroup.list` | workspaces | unary | 3 | 3 | yes | yes | yes |
| 23 | `clipboard.appendImageUploadChunk` | core | unary | 3 | 3 | yes | yes | no |
| 24 | `git.branchCompare` | git | unary | 3 | 3 | yes | yes | no |
| 25 | `git.push` | git | unary | 3 | 3 | yes | yes | no |
| 26 | `mobileWeb.bundle.chunk` | core | unary | 2 | 6 | yes | no | no |
| 27 | `pairing.getEndpoints` | core | unary | 2 | 4 | yes | yes | no |
| 28 | `notifications.getMissedSince` | core | unary | 2 | 3 | yes | yes | no |
| 29 | `notifications.subscribe` | core | stream | 2 | 3 | yes | yes | no |
| 30 | `repo.hooks` | workspaces | unary | 2 | 3 | yes | yes | no |
| 31 | `ui.set` | core | unary | 2 | 3 | yes | yes | no |
| 32 | `notifications.unsubscribe` | core | unary | 2 | 3 | yes | no | no |
| 33 | `runtime.clientEvents.unsubscribe` | core | unary | 2 | 3 | yes | no | no |
| 34 | `files.open` | files | unary | 2 | 2 | yes | yes | yes |
| 35 | `terminal.read` | terminals | unary | 2 | 2 | yes | yes | yes |
| 36 | `clipboard.commitImageUpload` | core | unary | 2 | 2 | yes | yes | no |
| 37 | `files.resolveTerminalPath` | files | unary | 2 | 2 | yes | yes | no |
| 38 | `git.commit` | git | unary | 2 | 2 | yes | yes | no |
| 39 | `git.generateCommitMessage` | git | unary | 2 | 2 | yes | yes | no |
| 40 | `pairing.provisionRelay` | core | unary | 2 | 2 | yes | yes | no |
| 41 | `repo.baseRefDefault` | workspaces | unary | 2 | 2 | yes | yes | no |
| 42 | `settings.getTerminalQuickCommands` | settings | unary | 2 | 2 | yes | yes | no |
| 43 | `settings.updateTerminalQuickCommands` | settings | unary | 2 | 2 | yes | yes | no |
| 44 | `worktree.resolvePrBase` | workspaces | unary | 2 | 2 | yes | yes | no |
| 45 | `mobileWeb.bundle.manifest` | core | unary | 2 | 2 | yes | no | no |
| 46 | `worktree.rm` | workspaces | unary | 1 | 2 | yes | yes | yes |
| 47 | `files.createFile` | files | unary | 1 | 2 | yes | yes | no |
| 48 | `files.readTerminalArtifact` | files | unary | 1 | 2 | yes | yes | no |
| 49 | `terminal.setDisplayMode` | terminals | unary | 1 | 2 | yes | yes | no |
| 50 | `clipboard.abortImageUpload` | core | unary | 1 | 1 | yes | yes | no |
| 51 | `clipboard.saveImageAsTempFile` | core | unary | 1 | 1 | yes | yes | no |
| 52 | `files.readDir` | files | unary | 1 | 1 | yes | yes | no |
| 53 | `git.bulkStage` | git | unary | 1 | 1 | yes | yes | no |
| 54 | `git.cancelGenerateCommitMessage` | git | unary | 1 | 1 | yes | yes | no |
| 55 | `notifications.testPush` | core | unary | 1 | 1 | yes | yes | no |
| 56 | `session.tabs.list` | terminals | unary | 1 | 1 | yes | yes | no |
| 57 | `worktree.resolveMrBase` | workspaces | unary | 1 | 1 | yes | yes | no |
| 58 | `files.openDiff` | files | unary | 0 | 0 | yes | yes | yes |
| 59 | `folderWorkspace.delete` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 60 | `managedServer.status` | core | unary | 0 | 0 | yes | yes | yes |
| 61 | `managedServer.update` | core | unary | 0 | 0 | yes | yes | yes |
| 62 | `project.list` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 63 | `projectHostSetup.list` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 64 | `repo.add` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 65 | `repo.searchRefs` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 66 | `repo.update` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 67 | `settings.getAgentLaunch` | settings | unary | 0 | 0 | yes | yes | yes |
| 68 | `settings.update` | settings | unary | 0 | 0 | yes | yes | yes |
| 69 | `ssh.getState` | core | unary | 0 | 0 | yes | yes | yes |
| 70 | `terminal.close` | terminals | unary | 0 | 0 | yes | yes | yes |
| 71 | `terminal.focus` | terminals | unary | 0 | 0 | yes | yes | yes |
| 72 | `terminal.list` | terminals | unary | 0 | 0 | yes | yes | yes |
| 73 | `terminal.rename` | terminals | unary | 0 | 0 | yes | yes | yes |
| 74 | `terminal.wait` | terminals | unary | 0 | 0 | yes | yes | yes |
| 75 | `worktree.activate` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 76 | `worktree.lineageList` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 77 | `worktree.list` | workspaces | unary | 0 | 0 | yes | yes | yes |
| 78 | `agentHooks.prepareCodexForWslPane` | core | unary | 0 | 0 | no | no | yes |
| 79 | `desktop.openMobilePairing` | core | unary | 0 | 0 | no | no | yes |
| 80 | `desktop.openWindowInBackground` | core | unary | 0 | 0 | no | no | yes |
| 81 | `diagnostics.memory` | core | unary | 0 | 0 | yes | no | yes |
| 82 | `files.browseServerDir` | files | unary | 0 | 0 | yes | yes | no |
| 83 | `files.copy` | files | unary | 0 | 0 | yes | yes | no |
| 84 | `files.createDir` | files | unary | 0 | 0 | yes | yes | no |
| 85 | `files.delete` | files | unary | 0 | 0 | yes | yes | no |
| 86 | `files.pathsExist` | files | unary | 0 | 0 | yes | yes | no |
| 87 | `files.read` | files | unary | 0 | 0 | yes | yes | no |
| 88 | `files.readChatImage` | files | unary | 0 | 0 | yes | yes | no |
| 89 | `files.readChunk` | files | unary | 0 | 0 | yes | yes | no |
| 90 | `files.readPreview` | files | unary | 0 | 0 | yes | yes | no |
| 91 | `files.readTerminalArtifactChunk` | files | unary | 0 | 0 | yes | yes | no |
| 92 | `files.readTerminalArtifactPreview` | files | unary | 0 | 0 | yes | yes | no |
| 93 | `files.rename` | files | unary | 0 | 0 | yes | yes | no |
| 94 | `files.search` | files | unary | 0 | 0 | yes | yes | no |
| 95 | `files.stat` | files | unary | 0 | 0 | yes | yes | no |
| 96 | `files.statTerminalArtifact` | files | unary | 0 | 0 | yes | yes | no |
| 97 | `files.writeIfUnchanged` | files | unary | 0 | 0 | yes | yes | no |
| 98 | `files.writeTerminalArtifact` | files | unary | 0 | 0 | yes | yes | no |
| 99 | `folderWorkspace.create` | workspaces | unary | 0 | 0 | yes | yes | no |
| 100 | `folderWorkspace.update` | workspaces | unary | 0 | 0 | no | no | yes |
| 101 | `git.abortMerge` | git | unary | 0 | 0 | yes | yes | no |
| 102 | `git.abortRebase` | git | unary | 0 | 0 | yes | yes | no |
| 103 | `git.atRiskLocalFiles` | git | unary | 0 | 0 | yes | yes | no |
| 104 | `git.branchDiff` | git | unary | 0 | 0 | yes | yes | no |
| 105 | `git.bulkUnstage` | git | unary | 0 | 0 | yes | yes | no |
| 106 | `git.cancelGeneratePullRequestFields` | git | unary | 0 | 0 | yes | yes | no |
| 107 | `git.checkIgnored` | git | unary | 0 | 0 | yes | yes | no |
| 108 | `git.checkout` | git | unary | 0 | 0 | yes | yes | no |
| 109 | `git.commitCompare` | git | unary | 0 | 0 | yes | yes | no |
| 110 | `git.commitDiff` | git | unary | 0 | 0 | yes | yes | no |
| 111 | `git.completeMerge` | git | unary | 0 | 0 | yes | yes | no |
| 112 | `git.diff` | git | unary | 0 | 0 | yes | yes | no |
| 113 | `git.discard` | git | unary | 0 | 0 | yes | yes | no |
| 114 | `git.discoverCommitMessageModels` | git | unary | 0 | 0 | yes | yes | no |
| 115 | `git.fastForward` | git | unary | 0 | 0 | yes | yes | no |
| 116 | `git.fetch` | git | unary | 0 | 0 | yes | yes | no |
| 117 | `git.generatePullRequestFields` | git | unary | 0 | 0 | yes | yes | no |
| 118 | `git.history` | git | unary | 0 | 0 | yes | yes | no |
| 119 | `git.localBranches` | git | unary | 0 | 0 | yes | yes | no |
| 120 | `git.pull` | git | unary | 0 | 0 | yes | yes | no |
| 121 | `git.rebaseFromBase` | git | unary | 0 | 0 | yes | yes | no |
| 122 | `git.remoteCommitUrl` | git | unary | 0 | 0 | yes | yes | no |
| 123 | `git.resolveConflict` | git | unary | 0 | 0 | yes | yes | no |
| 124 | `git.stage` | git | unary | 0 | 0 | yes | yes | no |
| 125 | `git.unstage` | git | unary | 0 | 0 | yes | yes | no |
| 126 | `git.upstreamStatus` | git | unary | 0 | 0 | yes | yes | no |
| 127 | `managedServer.cancelStop` | core | unary | 0 | 0 | no | no | yes |
| 128 | `managedServer.forget` | core | unary | 0 | 0 | no | no | yes |
| 129 | `managedServer.recover` | core | unary | 0 | 0 | no | no | yes |
| 130 | `managedServer.rollback` | core | unary | 0 | 0 | no | no | yes |
| 131 | `managedServer.stop` | core | unary | 0 | 0 | no | no | yes |
| 132 | `markdown.readTab` | core | unary | 0 | 0 | yes | yes | no |
| 133 | `markdown.saveTab` | core | unary | 0 | 0 | yes | yes | no |
| 134 | `notifications.registerPush` | core | unary | 0 | 0 | yes | yes | no |
| 135 | `notifications.unregisterPush` | core | unary | 0 | 0 | yes | yes | no |
| 136 | `preflight.agentModels` | core | unary | 0 | 0 | no | no | yes |
| 137 | `preflight.installedAgents` | core | unary | 0 | 0 | yes | no | yes |
| 138 | `preflight.refreshAgents` | core | unary | 0 | 0 | yes | yes | no |
| 139 | `projectHostSetup.clone` | workspaces | unary | 0 | 0 | no | no | yes |
| 140 | `projectHostSetup.create` | workspaces | unary | 0 | 0 | no | no | yes |
| 141 | `projectHostSetup.delete` | workspaces | unary | 0 | 0 | no | no | yes |
| 142 | `projectHostSetup.setupExistingFolder` | workspaces | unary | 0 | 0 | no | no | yes |
| 143 | `projectHostSetup.update` | workspaces | unary | 0 | 0 | no | no | yes |
| 144 | `reference.find` | core | unary | 0 | 0 | no | no | yes |
| 145 | `reference.list` | core | unary | 0 | 0 | no | no | yes |
| 146 | `repo.checkCloneTarget` | workspaces | unary | 0 | 0 | yes | yes | no |
| 147 | `repo.clone` | workspaces | unary | 0 | 0 | yes | yes | no |
| 148 | `repo.cloneCancel` | workspaces | unary | 0 | 0 | yes | yes | no |
| 149 | `repo.cloneCancellable` | workspaces | unary | 0 | 0 | yes | yes | no |
| 150 | `repo.create` | workspaces | unary | 0 | 0 | yes | yes | no |
| 151 | `repo.defaultCreateParent` | workspaces | unary | 0 | 0 | yes | yes | no |
| 152 | `repo.saveSparsePreset` | workspaces | unary | 0 | 0 | yes | yes | no |
| 153 | `repo.setBaseRef` | workspaces | unary | 0 | 0 | no | no | yes |
| 154 | `repo.setHidden` | workspaces | unary | 0 | 0 | no | no | yes |
| 155 | `repo.show` | workspaces | unary | 0 | 0 | no | no | yes |
| 156 | `repo.sparsePresets` | workspaces | unary | 0 | 0 | yes | yes | no |
| 157 | `runtime.automaticWork.resume` | core | unary | 0 | 0 | no | no | yes |
| 158 | `runtime.clientCapabilities.update` | core | unary | 0 | 0 | yes | yes | no |
| 159 | `session.tabs.activate` | terminals | unary | 0 | 0 | yes | yes | no |
| 160 | `session.tabs.close` | terminals | unary | 0 | 0 | yes | yes | no |
| 161 | `session.tabs.listAll` | terminals | unary | 0 | 0 | yes | no | yes |
| 162 | `session.tabs.subscribe` | terminals | stream | 0 | 0 | yes | yes | no |
| 163 | `session.tabs.terminalShellChoices` | terminals | unary | 0 | 0 | yes | yes | no |
| 164 | `settings.mutateNativeChatSessionOptions` | settings | unary | 0 | 0 | yes | yes | no |
| 165 | `sidebarInputs.read` | core | unary | 0 | 0 | yes | yes | no |
| 166 | `sidebarInputs.repoIcons` | core | unary | 0 | 0 | yes | yes | no |
| 167 | `ssh.connect` | core | unary | 0 | 0 | yes | yes | no |
| 168 | `ssh.listTargets` | core | unary | 0 | 0 | yes | no | yes |
| 169 | `ssh.removeTarget` | core | unary | 0 | 0 | no | no | yes |
| 170 | `stats.summary` | core | unary | 0 | 0 | yes | yes | no |
| 171 | `terminal.ackOutput` | terminals | unary | 0 | 0 | yes | yes | no |
| 172 | `terminal.clearBuffer` | terminals | unary | 0 | 0 | yes | yes | no |
| 173 | `terminal.closeAll` | terminals | unary | 0 | 0 | yes | no | yes |
| 174 | `terminal.closeTab` | terminals | unary | 0 | 0 | yes | no | yes |
| 175 | `terminal.create` | terminals | unary | 0 | 0 | yes | no | yes |
| 176 | `terminal.getAutoRestoreFit` | terminals | unary | 0 | 0 | yes | yes | no |
| 177 | `terminal.inspectProcess` | terminals | unary | 0 | 0 | yes | yes | no |
| 178 | `terminal.openInputSession` | terminals | unary | 0 | 0 | yes | yes | no |
| 179 | `terminal.resolveActive` | terminals | unary | 0 | 0 | no | no | yes |
| 180 | `terminal.resolveIdentity` | terminals | unary | 0 | 0 | no | no | yes |
| 181 | `terminal.resolvePane` | terminals | unary | 0 | 0 | no | no | yes |
| 182 | `terminal.reveal` | terminals | unary | 0 | 0 | no | no | yes |
| 183 | `terminal.setAutoRestoreFit` | terminals | unary | 0 | 0 | yes | yes | no |
| 184 | `terminal.setPaneTitle` | terminals | unary | 0 | 0 | no | no | yes |
| 185 | `terminal.show` | terminals | unary | 0 | 0 | no | no | yes |
| 186 | `terminal.split` | terminals | unary | 0 | 0 | no | no | yes |
| 187 | `terminal.subscribe` | terminals | stream | 0 | 0 | yes | yes | no |
| 188 | `terminal.unsubscribe` | terminals | unary | 0 | 0 | yes | yes | no |
| 189 | `terminal.updateViewport` | terminals | unary | 0 | 0 | yes | yes | no |
| 190 | `terminalDaemon.restartSevered` | terminals | unary | 0 | 0 | no | no | yes |
| 191 | `terminalDaemon.severedStatus` | terminals | unary | 0 | 0 | no | no | yes |
| 192 | `ui.setCollapsed` | core | unary | 0 | 0 | yes | yes | no |
| 193 | `ui.setWorkspaceNotificationMuted` | core | unary | 0 | 0 | no | yes | no |
| 194 | `updater.check` | core | unary | 0 | 0 | yes | yes | no |
| 195 | `updater.download` | core | unary | 0 | 0 | yes | yes | no |
| 196 | `updater.getStatus` | core | unary | 0 | 0 | yes | yes | no |
| 197 | `updater.install` | core | unary | 0 | 0 | yes | yes | no |
| 198 | `updater.restartImpact` | core | unary | 0 | 0 | yes | yes | no |
| 199 | `workspaceCleanup.preview` | workspaces | unary | 0 | 0 | no | no | yes |
| 200 | `workspaceCleanup.report` | workspaces | unary | 0 | 0 | no | no | yes |
| 201 | `workspaceCleanup.runNow` | workspaces | unary | 0 | 0 | no | no | yes |
| 202 | `workspacePorts.scanHost` | core | unary | 0 | 0 | no | no | yes |
| 203 | `worktree.listRetiredNames` | workspaces | unary | 0 | 0 | yes | yes | no |
| 204 | `worktree.prefetchCreateBase` | workspaces | unary | 0 | 0 | yes | yes | no |
| 205 | `worktree.resolveCallerParent` | workspaces | unary | 0 | 0 | no | no | yes |
| 206 | `worktree.runApprovedSetup` | workspaces | unary | 0 | 0 | yes | yes | no |
| 207 | `worktree.sleep` | workspaces | unary | 0 | 0 | yes | yes | no |

## 2. Phase 4 methods appearing in goldens (36)

These methods belong to Phase 4 subsystems (`agents`, `browser`, `integrations`). They appear in the 118 mobile recordings because the golden suite covers full mobile flows. A Phase 1 daemon may return `method_not_found` and omit their `status.get` capabilities; add stubs only where a mobile smoke path requires an empty success payload.

| # | Method | Subsystem | Kind | Goldens | Requests | Mobile allowlist | `mobile/src` | `src/cli` |
| ---: | --- | --- | --- | ---: | ---: | --- | --- | --- |
| 1 | `jira.status` | integrations | unary | 8 | 12 | yes | yes | yes |
| 2 | `linear.status` | integrations | unary | 8 | 12 | yes | yes | yes |
| 3 | `aiVault.listSessions` | agents | unary | 4 | 7 | yes | yes | no |
| 4 | `linear.getIssue` | integrations | unary | 4 | 5 | yes | yes | no |
| 5 | `agentSession.subscribeStatus` | agents | stream | 4 | 4 | yes | yes | no |
| 6 | `github.workItemDetails` | integrations | unary | 3 | 4 | yes | yes | no |
| 7 | `linear.issueComments` | integrations | unary | 3 | 4 | yes | yes | no |
| 8 | `aiVault.prepareSessionResume` | agents | unary | 3 | 3 | yes | yes | no |
| 9 | `hostedReview.create` | integrations | unary | 3 | 3 | yes | yes | no |
| 10 | `github.prForBranch` | integrations | unary | 2 | 4 | yes | yes | no |
| 11 | `github.prChecks` | integrations | unary | 2 | 3 | yes | yes | no |
| 12 | `hostedReview.forBranch` | integrations | unary | 2 | 3 | yes | yes | no |
| 13 | `hostedReview.getCreationEligibility` | integrations | unary | 2 | 3 | yes | yes | no |
| 14 | `agent.launchReplay` | agents | unary | 2 | 2 | yes | yes | yes |
| 15 | `github.repoSlug` | integrations | unary | 2 | 2 | yes | yes | no |
| 16 | `github.resolveReviewThread` | integrations | unary | 2 | 2 | yes | yes | no |
| 17 | `agentSession.create` | agents | unary | 1 | 2 | yes | yes | no |
| 18 | `linear.listIssues` | integrations | unary | 1 | 2 | yes | yes | no |
| 19 | `nativeChat.subscribe` | agents | stream | 1 | 2 | yes | yes | no |
| 20 | `nativeChat.unsubscribe` | agents | unary | 1 | 2 | yes | no | no |
| 21 | `browser.mouseClick` | browser | unary | 1 | 1 | yes | yes | yes |
| 22 | `browser.mouseDown` | browser | unary | 1 | 1 | yes | yes | yes |
| 23 | `browser.mouseMove` | browser | unary | 1 | 1 | yes | yes | yes |
| 24 | `browser.mouseUp` | browser | unary | 1 | 1 | yes | yes | yes |
| 25 | `agentSession.createSupport` | agents | unary | 1 | 1 | yes | yes | no |
| 26 | `github.addPRReviewComment` | integrations | unary | 1 | 1 | yes | yes | no |
| 27 | `github.prFileContents` | integrations | unary | 1 | 1 | yes | yes | no |
| 28 | `github.project.workItemDetailsBySlug` | integrations | unary | 1 | 1 | yes | yes | no |
| 29 | `github.rerunPRChecks` | integrations | unary | 1 | 1 | yes | yes | no |
| 30 | `github.setPRFileViewed` | integrations | unary | 1 | 1 | yes | yes | no |
| 31 | `gitlab.updateIssue` | integrations | unary | 1 | 1 | yes | yes | no |
| 32 | `gitlab.workItemDetails` | integrations | unary | 1 | 1 | yes | yes | no |
| 33 | `linear.addIssueComment` | integrations | unary | 1 | 1 | yes | yes | no |
| 34 | `linear.createIssue` | integrations | unary | 1 | 1 | yes | yes | no |
| 35 | `linear.searchIssues` | integrations | unary | 1 | 1 | yes | yes | no |
| 36 | `nativeChat.readSession` | agents | unary | 1 | 1 | yes | yes | no |

## 3. Other Phase 1 registry methods (201)

Registered in Phase 1 subsystems but not referenced by goldens, `mobile/src/`, or `src/cli/` literals (typically desktop IPC, daemon-internal, or `src/shared/` callers). Confirm before dropping from T17.

### core (78)

- `environment.doctor`
- `host.declareAccount`
- `host.declareClient`
- `host.gitBash.isAvailable`
- `host.peerDesktops`
- `host.pwsh.isAvailable`
- `host.wsl.isAvailable`
- `host.wsl.listDistros`
- `layout.apply`
- `layout.getRemoteSnapshots`
- `layout.reopenHeldPanes`
- `layout.reportView`
- `layout.startWslHeldPanes`
- `layout.subscribe`
- `layout.unsubscribe`
- `linkPreview.get`
- `managedRuntime.cancel`
- `managedRuntime.install`
- `managedRuntime.remove`
- `managedRuntime.subscribe`
- `mobileRelay.hosts.list`
- `mobileRelay.hosts.unwatchRows`
- `mobileRelay.hosts.worktrees`
- `mobileRelay.projectSections`
- `mobileWeb.bundle.brotliRange`
- `mobileWeb.bundle.localeCatalog`
- `mobileWeb.bundle.range`
- `network.browserTunnel`
- `network.portForward`
- `notifications.pushCoverage`
- `notifications.reportDesktopPresence`
- `orcad.migration.abortCatalog`
- `orcad.migration.abortCatalogByReference`
- `orcad.migration.catalogState`
- `orcad.migration.commitCatalog`
- `orcad.migration.stageBlobChunk`
- `orcad.migration.stageCatalog`
- `orcad.migration.stageSnapshotChunk`
- `orcad.terminalCensus`
- `pairing.createOffer`
- `pairing.delegatedMobileDevice.createOffer`
- `pairing.delegatedMobileDevice.sync`
- `pairing.exchangeTicket`
- `pairing.getDirectEndpoints`
- `pairing.listDevices`
- `pairing.pairedDesktop.createMobileOffer`
- `pairing.pairedDesktop.listMobile`
- `pairing.pairedDesktop.revokeMobile`
- `pairing.registerDeviceKey`
- `pairing.revokeDevice`
- `preflight.detectRemoteWindowsTerminalCapabilities`
- `runtime.automaticWork.status`
- `runtime.clientEvents.claimLegacyJournalRetirement`
- `runtimeEnvironment.wakeRecipeVm`
- `sidebarInputs.activityFacts`
- `sidebarInputs.desktopFacts`
- `sidebarInputs.pairedServerRows`
- `sidebarInputs.reportView`
- `sidebarInputs.reviewFacts`
- `sidebarInputs.temporal`
- `sidebarInputs.workspaceCreations`
- `sidebarInputs.workspaceRows`
- `sidebarSession.begin`
- `ssh.addTarget`
- `ssh.browseDir`
- `ssh.listEditableTargets`
- `ssh.listRemovedTargetLabels`
- `ssh.updateTarget`
- `ui.getJiraQuickFilters`
- `ui.getJiraSavedFilters`
- `ui.mutateJiraSavedFilters`
- `ui.recordFeatureInteraction`
- `ui.setJiraQuickFilters`
- `usage.call`
- `workspacePorts.kill`
- `workspacePorts.killHost`
- `workspacePorts.probePage`
- `workspacePorts.scan`

### files (19)

- `files.commitUpload`
- `files.createDirNoClobber`
- `files.formatText`
- `files.listAll`
- `files.listMarkdownDocuments`
- `files.readDocPreview`
- `files.readDocPreviewChunk`
- `files.replaceWithUpload`
- `files.saveAbort`
- `files.saveBegin`
- `files.saveChunk`
- `files.saveCommit`
- `files.unwatch`
- `files.uploadBegin`
- `files.uploadCommit`
- `files.watch`
- `files.write`
- `files.writeBase64`
- `files.writeBase64Chunk`

### git (23)

- `git.blame`
- `git.bulkDiscard`
- `git.cherryPick`
- `git.conflictOperation`
- `git.continueRebase`
- `git.createBranch`
- `git.forkSync`
- `git.localBaseBranchSyncStatus`
- `git.mutationInFlight`
- `git.rebaseAutoStash`
- `git.refs`
- `git.remoteFileUrl`
- `git.revert`
- `git.sequencerAbort`
- `git.sequencerContinue`
- `git.submoduleStatus`
- `git.switchBranch`
- `git.syncLocalBaseBranch`
- `git.taskFolderCommitMember`
- `git.taskFolderMemberDiff`
- `git.taskFolderPushMember`
- `git.taskFolderStatus`
- `git.undoLocalBaseBranchSync`

### settings (2)

- `settings.mutateAgentLaunch`
- `settings.updatePRBotAuthorOverride`

### terminals (33)

- `session.readTerminalScrollback`
- `session.tabs.closeLifecycle`
- `session.tabs.move`
- `session.tabs.movePaneToNewTab`
- `session.tabs.openFile`
- `session.tabs.reopenClosed`
- `session.tabs.setTabProps`
- `session.tabs.subscribeAll`
- `session.tabs.unsubscribe`
- `session.tabs.unsubscribeAll`
- `session.tabs.updatePaneLayout`
- `terminal.adoptOrphans`
- `terminal.agentId`
- `terminal.agentStatus`
- `terminal.createAgentSession`
- `terminal.ensureAgentSession`
- `terminal.getDisplayMode`
- `terminal.inferCodexQuestionSkip`
- `terminal.isRunningAgent`
- `terminal.multiplex`
- `terminal.readKittyFile`
- `terminal.recoverPane`
- `terminal.resetInputModes`
- `terminal.resizeForClient`
- `terminal.restoreFit`
- `terminal.setViewerColors`
- `terminal.sleep`
- `terminal.stop`
- `terminal.stopExact`
- `terminal.subscribeClaudeAgentViews`
- `terminal.viewClaudeAgent`
- `terminalDaemon.limit`
- `terminalDaemon.setLimit`

### workspaces (46)

- `folderWorkspace.getPathStatus`
- `folderWorkspace.show`
- `project.checkSecretsReadiness`
- `project.deleteSecretBinding`
- `project.listSecretBindings`
- `project.setSecretBinding`
- `project.update`
- `projectGroup.checkHooks`
- `projectGroup.create`
- `projectGroup.delete`
- `projectGroup.importNested`
- `projectGroup.moveProject`
- `projectGroup.scanNested`
- `projectGroup.update`
- `projectGroup.updateMany`
- `repo.addRemote`
- `repo.gitAvailable`
- `repo.hooksCheck`
- `repo.issueCommandRead`
- `repo.issueCommandWrite`
- `repo.removeSparsePreset`
- `repo.reorder`
- `repo.rm`
- `repo.setupScriptImports`
- `workspaceCleanup.codexHistoryDiskUsage`
- `workspaceCleanup.deleteOldOrcaChats`
- `workspaceCleanup.getCachedScan`
- `workspaceCleanup.oldOrcaChats`
- `workspaceCleanup.orcaChatHistoryDiskUsage`
- `workspaceCleanup.releaseCodexHistoryDiskUsage`
- `workspaceCleanup.reportUnsavedEditors`
- `workspaceCleanup.scan`
- `workspaceCleanup.scanStream`
- `worktree.adoptProvisionedRoot`
- `worktree.archive`
- `worktree.autoName.availability`
- `worktree.autoName.dismiss`
- `worktree.autoName.retry`
- `worktree.autoName.wait`
- `worktree.detectedList`
- `worktree.forceDeleteBranch`
- `worktree.persistSortOrder`
- `worktree.previewNestedRemoval`
- `worktree.releaseBotHome`
- `worktree.restore`
- `worktree.teardownMissingTerminals`
