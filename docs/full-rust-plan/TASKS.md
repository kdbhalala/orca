# Full-Rust Migration Task List

This document plans the full rewrite of Orca in Rust. The goal is to remove Electron, Chromium, and Node from the desktop app and local backend. The target is lower idle RAM and CPU, with equal or better startup time, input latency, terminal throughput, and scroll smoothness.

---

## 1. Known Measurements (Baseline)

Use these measured numbers to judge every phase:

- Whole app idle on macOS arm64: **805.5 MiB** median (10 runs, 120 s idle).
  - Main process: ~241 MiB
  - GPU process: ~221 MiB
  - Renderer process: ~280 MiB
  - Journal reader helper: 59 MiB
  - Session scanner helper: 62 MiB
- Main-process JS heap is flat at ~120 MiB. Most main RAM is native memory (`footprint` "App-Specific Tag 14/16", ~413 MB). V8 heap snapshots do not find it.
- Closed PR #60388 (Rust journal reader) and PR #60377 (Rust session scanner): helpers dropped 48 MiB and 39 MiB, respectively, but whole-app RAM saved only **32.6 MiB** because main and GPU grew. Lesson: piecemeal Rust sidecars inside Electron give little gain. Real savings require removing Chromium and Node.
- Moving port-scan to a Bun helper raised whole-app RAM by **5 MB**. Dropped.

---

## 2. Target Stack (Decided)

Do not reopen these choices. Refine crate versions and features during Phase 0.

- **UI:** GPUI (Zed's GPU UI framework). No webview for the app chrome.
- **Terminal:** `alacritty_terminal` (VT parsing, grid, scrollback) + `portable-pty` (reusing `native/orca-terminal-host` where possible). GPU text rendering in GPUI.
- **Backend:** Rust + `tokio`.
- **Git:** `gix` where it covers the need safely; otherwise the user's `git` CLI (minimum baseline Git 2.25 on native, WSL, and SSH hosts per `docs/agents-md-refs/git-workflow.md`).
- **Storage:** `rusqlite` (bundled SQLite with FTS5).
- **User-visible browser pane:** `wry` (OS native webview: WKWebView on macOS, WebKitGTK on Linux, WebView2 on Windows).
- **Agent browser automation:** Rust CDP client `chromiumoxide`. Default engine: **Lightpanda** (CDP, low RAM, no screenshots). On-demand fallback: **`chrome-headless-shell`** for screenshots or sites where Lightpanda fails. Both stop after **60–120 s** idle.
- **Mobile:** Keep the Expo app (`mobile/`). Keep the RPC protocol wire-compatible so mobile works unchanged.
- **Existing `native/` Rust crates:** Reuse `native/orca-terminal-host`, `native/orca-sidecar`, `native/windows-agent-hook`, and `native/windows-cli-launcher`. Reuse C/Swift/PS1 helpers where rewriting gives no gain.

---

## 3. Subsystem Inventory

Non-test source counts measured across the repository (excluding `node_modules`, `dist`, `out`, `target`, `.git`, `.cache`, `.expo`, `build`, `Pods`, `*.d.ts`, and `*.test.*`/`*.spec.*`/`__tests__`/`__mocks__`/`fixtures`/`testdata`). Note: `src/shared/agent-launch` is 16,539 strict non-test lines (17,340 including 801 lines in `fixtures/`). `skill-guides/` and `skill-stubs/` do not exist at repo root; those files live at `src/cli/skills/guides` and `src/cli/skills/stubs`.

| Subsystem                                                                              | Paths                       |  Files | Non-test Lines | Primary Electron / Node APIs                                                                                                                                                                                                                                                                                                                                                            |
| -------------------------------------------------------------------------------------- | --------------------------- | -----: | -------------: | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Main backend (runtime, RPC, orchestration, agents, browser, git, persistence, OS glue) | `src/main`                  | 14,855 |      2,064,951 | `ipcMain`, `app`, `BrowserWindow`, `webContents`, `session`, `dialog`, `shell`, `powerMonitor`, `powerSaveBlocker`, `nativeImage`, `nativeTheme`, `clipboard`, `Notification`, `screen`, `Menu`, `Tray`, `protocol`, `systemPreferences`, `utilityProcess`, `crashReporter`, `safeStorage`, `autoUpdater`, `node:sqlite`, `node-pty`, `@parcel/watcher`, `worker_threads`, `ssh2`, `ws` |
| Desktop renderer UI (React 19 + Vite + Tailwind + Monaco + xterm.js)                   | `src/renderer`              | 13,675 |      1,792,461 | Chromium DOM/CSS/Canvas/WebGL, `window.api` preload bridge, `@xterm/xterm`, `monaco-editor`, `pdfjs-dist`, `katex`, `shiki`, Web Workers                                                                                                                                                                                                                                                |
| Shared contracts, types, RPC schemas, helpers                                          | `src/shared`                |  4,790 |        489,665 | `zod`, `semver`, `node:path` (mostly pure TS; contracts port to Rust structs + serde)                                                                                                                                                                                                                                                                                                   |
| Electron preload bridge                                                                | `src/preload`               |    272 |         24,418 | `ipcRenderer`, `contextBridge`, `webFrame` (eliminated in Rust)                                                                                                                                                                                                                                                                                                                         |
| CLI                                                                                    | `src/cli`                   |    606 |         80,980 | Node runtime, `ws`, `node:fs`, `node:child_process`, RPC client                                                                                                                                                                                                                                                                                                                         |
| WSL guest relays                                                                       | `src/wsl-guest`             |     53 |          7,345 | Node runtime, Unix sockets, `node:http`, `node:fs`                                                                                                                                                                                                                                                                                                                                      |
| Process host workspace package                                                         | `src/packages/process-host` |     32 |          3,889 | `node:child_process`, `node:os`, signal/job helpers                                                                                                                                                                                                                                                                                                                                     |
| Existing native helpers (Rust, Swift, C, Obj-C, C++, PS1, Python)                      | `native/`                   |    114 |         44,474 | 4 Rust crates (`orca-terminal-host`, `orca-sidecar`, `windows-agent-hook`, `windows-cli-launcher`); 6 Swift CLI helpers; 3 Obj-C N-API addons; 4 Windows C++ N-API addons; 3 C helpers; 1 PS1; 2 Python                                                                                                                                                                                 |
| Mobile app (keep as-is)                                                                | `mobile/`                   |  3,856 |        487,400 | Expo / React Native (unchanged; consumes wire-compatible RPC)                                                                                                                                                                                                                                                                                                                           |
| Cloud services (keep as-is)                                                            | `cloud/`                    |    296 |         56,228 | Relay, relay-edge, relay-ingress, relay-fence-broker, push, connector-wake (unchanged)                                                                                                                                                                                                                                                                                                  |
| Build & tooling config                                                                 | `config/`                   |    728 |        125,736 | `electron-vite`, `electron-builder`, `pnpm` patches, `oxlint`, `vitest`, `bun` AOT scripts                                                                                                                                                                                                                                                                                              |
| Golden E2E journeys                                                                    | `tests/e2e/golden-journeys` |     25 |          4,828 | Playwright Electron harness (port runner to Rust app in T83)                                                                                                                                                                                                                                                                                                                            |
| Bundled skill sources                                                                  | `skills/`                   |     11 |            681 | Markdown skill docs (packaged in T55; guides/stubs live in `src/cli/skills/guides` and `src/cli/skills/stubs`)                                                                                                                                                                                                                                                                          |
| Homebrew Cask formulas                                                                 | `Casks/`                    |      2 |            105 | Ruby cask manifests (`orca.rb`, `orca@rc.rb`; updated in T81)                                                                                                                                                                                                                                                                                                                           |
| Ambient TypeScript declarations                                                        | `src/types/`                |      2 |             16 | `.d.ts` only (`build-constants.d.ts`, `undici-agent-subpath.d.ts`; not ported)                                                                                                                                                                                                                                                                                                          |
| Repo dev setup manifest                                                                | `orca.yaml`                 |      1 |              4 | Electron/pnpm bootstrap for this repo (not ported; user-workspace `orca.yaml` parser is in `src/shared/workspace-setup`)                                                                                                                                                                                                                                                                |

**Largest `src/main` areas (non-test lines):**

| Area                                                                                                                                                                                                                                                                       | Path                                                            | Non-test Lines |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------- | -------------: |
| Runtime (RPC 107,726; orchestration 94,827; terminal 72,292; workspaces 30,636; agent-session 20,779; session-tabs 16,827; browser 13,929; browser-host 7,059; window-ownership 12,458; integrations 10,801; session-lifecycle 10,393; mobile relays 13,823; other 54,271) | `src/main/runtime`                                              |        465,821 |
| Agent providers (codex 75,159; acp 45,029; claude 38,610; antigravity 28,172; pi 11,314; codex-accounts 9,004; opencode 7,549; claude-accounts 7,345; agent-cli-update 6,185; usage 8,829; 20+ smaller providers 17,389)                                                   | `src/main/{codex,claude,acp,antigravity,pi,opencode,...}`       |        254,585 |
| Native chat & session journal                                                                                                                                                                                                                                              | `src/main/native-chat`                                          |        176,589 |
| Browser & CDP & extensions                                                                                                                                                                                                                                                 | `src/main/browser`                                              |        117,746 |
| IPC handlers                                                                                                                                                                                                                                                               | `src/main/ipc`                                                  |        114,257 |
| Trackers, connectors & chat apps (github 32,857; external-conversations 14,017; connector-cloud 11,281; lark 10,999; google 9,657; linear 8,323; telegram 6,155; gitlab 5,835; jira 5,536; imessage 3,238; composio 2,478; webhooks 2,135; other 6,487)                    | `src/main/{github,gitlab,jira,linear,google,lark,telegram,...}` |        118,998 |
| Persistence                                                                                                                                                                                                                                                                | `src/main/persistence`                                          |         78,368 |
| Bots                                                                                                                                                                                                                                                                       | `src/main/bots`                                                 |         76,020 |
| Daemon                                                                                                                                                                                                                                                                     | `src/main/daemon`                                               |         71,057 |
| AI vault & search                                                                                                                                                                                                                                                          | `src/main/ai-vault`, `src/main/ai-vault-search`                 |         51,264 |
| Plugins                                                                                                                                                                                                                                                                    | `src/main/plugins`                                              |         29,385 |
| Managed server & orcad                                                                                                                                                                                                                                                     | `src/main/managed-server`, `src/main/orcad`                     |         50,496 |
| Git & worktrees                                                                                                                                                                                                                                                            | `src/main/git`                                                  |         41,625 |
| Rate limits                                                                                                                                                                                                                                                                | `src/main/rate-limits`                                          |         28,652 |
| Agent hooks                                                                                                                                                                                                                                                                | `src/main/agent-hooks`                                          |         28,288 |
| SSH                                                                                                                                                                                                                                                                        | `src/main/ssh`                                                  |         27,138 |
| Workspaces                                                                                                                                                                                                                                                                 | `src/main/workspaces`                                           |         27,044 |
| WSL                                                                                                                                                                                                                                                                        | `src/main/wsl`                                                  |         25,679 |
| Window & startup                                                                                                                                                                                                                                                           | `src/main/window`, `src/main/startup`                           |         37,473 |
| Skills, providers, PTY, updater, MCP, automations, profiles, etc.                                                                                                                                                                                                          | various `src/main/*`                                            |        244,466 |

**Largest `src/renderer/src/components` areas (non-test lines):**

`native-chat` (164,326), `settings` (152,296), `bots` (137,750), `sidebar` (118,391), `right-sidebar` (102,007), `terminal-pane` (93,376), `editor` (91,985), `browser-pane` (59,432), `task-page` (41,621), `status-bar` (35,986), `automations` (32,135), `tab-bar` (23,067), `plugins` (22,610), `activity` (16,090), `agent` (14,681), `feature-wall` (14,388), `skills` (14,141), `new-workspace` (13,956), `github-item-dialog` (10,253), `terminal` (9,830), `worktree-jump` (9,192), `pull-request-page` (9,069), `onboarding` (7,995), `ui` (7,716), `github-project` (7,677), `feature-tips` (7,521), `dashboard` (7,476), `github` (7,382), `tab-group` (7,195), `workspace-cleanup` (7,002), plus `src/renderer/src/lib` (152,341), `src/renderer/src/store` (125,842), `src/renderer/src/runtime` (86,201), `src/renderer/src/hooks` (24,447), `src/renderer/src/web` (14,782), `src/renderer/src/assets` (11,784), `src/renderer/src/app-shell` (9,705).

**Electron symbol count across `src/`:** 1,000 non-test files import `electron`. Top symbols: `ipcMain` (234), `app` (200), `BrowserWindow` (138), `ipcRenderer` (121), `webContents` (65), `WebContents` (52), `session` (33), `dialog` (26), `shell` (19), `powerMonitor` (19), `nativeImage` (17), `nativeTheme` (11), `clipboard` (10), `Notification` (10), `screen` (10), `Menu` (7), `protocol` (7), `systemPreferences` (6), `utilityProcess`/`UtilityProcess` (9), `crashReporter` (3), `powerSaveBlocker` (2), `safeStorage` (2), `Tray` (2), `autoUpdater` (1).

---

## 4. Electron/Node-Only Features and Chosen Answers

| Feature                                                         | Current Electron/Node API                                                                           | Rust Answer                                                                                                                                                                                                                                                                 |
| --------------------------------------------------------------- | --------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Embedded browser pane                                           | `BrowserWindow`, `WebContentsView`, `session`, `webContents`                                        | `wry` child webview using OS engine (WKWebView / WebKitGTK / WebView2). No Chromium shipped inside the app.                                                                                                                                                                 |
| Agent browser automation + CDP                                  | `webContents.debugger`, `agent-browser` (0.45.0), `playwright-core`                                 | `chromiumoxide` CDP client. Default engine: **Lightpanda** (no screenshots, low RAM). On-demand fallback: **`chrome-headless-shell`** for screenshots or failed sites. Both auto-stop after 60–120 s idle.                                                                  |
| Chrome extensions (`src/main/browser/extensions`, 26,206 lines) | `session.extensions`, `registerPreloadScript`, `chrome.*`                                           | **Do not port** for v1. Neither `wry` nor Lightpanda hosts MV3 Chrome extensions. Revisit only if OS WebView extension APIs mature.                                                                                                                                         |
| Auto-update / ShipIt / NSIS / AppImage                          | `electron-updater` (patched), `native/macos-shipit-scheduling`, Squirrel.Mac                        | Self-update crate (`reqwest` + SHA-256 + Ed25519 signature check) swapping `.app` bundle (macOS atomic replace via small helper), NSIS/MSI (Windows), AppImage/deb/rpm (Linux). Check `docs/agents-md-refs/macos-daemon-tcc-attribution.md` so daemon copy survives update. |
| Deep links (`orca://`)                                          | `app.setAsDefaultProtocolClient`, `open-url`, `second-instance`                                     | macOS: `Info.plist` `CFBundleURLTypes` + GPUI URL handler. Windows: HKCU registry write on packaged launch (via `windows-sys`, no N-API). Linux: `.desktop` `MimeType=x-scheme-handler/orca`. Single-instance lock forwards URLs over local IPC socket/pipe.                |
| OS notifications + focus suppression                            | `Notification`, `native/notification-status-macos`, `native/windows-notifications`                  | macOS: `UNUserNotificationCenter` (via `objc2-user-notifications`, fallback `notify-rust`). Linux: D-Bus `org.freedesktop.Notifications` (`zbus`/`notify-rust`). Windows: WinRT Toast (`windows` crate). Keep focus-state checks.                                           |
| Menu bar / tray / dock badge                                    | `Tray`, `Menu`, `native/menu-bar-macos`, `native/linux-launcher-badge`                              | `tray-icon` + `muda` (or keep `native/menu-bar-macos` Swift helper for custom macOS status item rendering). Dock badge via `objc2-app-kit` (`dockTile`), Unity Launcher D-Bus on Linux, taskbar overlay icon on Windows.                                                    |
| App menus & keyboard layouts & dead keys                        | `Menu.buildFromTemplate`, `native/keyboard-layout-macos`, `native/macos-menu-dead-key`              | GPUI native menu API + keybinding dispatcher. Reuse `native/keyboard-layout-macos` (110 lines Swift) or call TIS APIs via `objc2`; verify dead-key handling without AppKit menu hijack.                                                                                     |
| Clipboard (text, image, files)                                  | `clipboard`, `nativeImage`, `native/wayland-clipboard`                                              | GPUI clipboard for text + `arboard` for images/file lists + keep `native/wayland-clipboard` (484 lines C) fallback for Wayland/X11 headless/background publishing.                                                                                                          |
| Crash reporting & minidumps                                     | `crashReporter` (Crashpad), `src/main/crash-reporting`                                              | `minidumper` + `crash-handler` (Rust Crashpad alternative writing local `.dmp` files) or Sentry Rust SDK. Replace `src/main/hang-watchdog` with a lightweight tokio heartbeat thread that writes a local snapshot if UI thread stalls >3 s.                                 |
| Code signing, notarization, TCC, EDR, glibc                     | `@electron/osx-sign`, `electron-builder`, `config/electron-builder.config.cjs`                      | Direct `cargo` release builds + shell/CI signing (`codesign` + `notarytool` on macOS preserving `com.stablyai.orca` identifier and `LC_UUID` per TN3179; SignPath/Azure Artifact Signing on Windows; build Linux binaries on Ubuntu 20.04 / glibc 2.31 container).          |
| Secret storage                                                  | `safeStorage`, `src/main/macos-keychain`, `src/main/windows-dpapi`, `src/main/linux-secret-service` | `keyring` crate or direct OS calls: macOS Security.framework (`security-framework`), Windows DPAPI (`windows-sys`), Linux Secret Service D-Bus (`oo7`/`zbus`). Preserve existing keychain service names and fallback warning when Linux keyring is absent.                  |
| Power monitor & sleep blocker                                   | `powerMonitor`, `powerSaveBlocker`, `native/windows-power`                                          | macOS: IOKit `IOPMAssertionCreateWithName` + sleep/wake callbacks. Windows: `SetThreadExecutionState` / `PowerCreateRequest` via `windows-sys`. Linux: `systemd-inhibit` / logind D-Bus (`zbus`).                                                                           |
| Native file dialogs & shell open                                | `dialog`, `shell.openExternal`, `shell.showItemInFolder`                                            | `rfd` (async native file/folder dialogs) + `open` crate (safe URL/file launch; reject untrusted schemes).                                                                                                                                                                   |
| Custom protocol schemes (`local://`, assets)                    | `protocol.handle`, `registerSchemesAsPrivileged`                                                    | GPUI embeds static assets directly in the binary (`rust-embed` / `include_bytes!`). `wry` uses `with_custom_protocol` for local document previews only.                                                                                                                     |
| Multi-window / pop-out / floating overlay                       | `BrowserWindow`, `BaseWindow`                                                                       | GPUI multi-window API (`cx.open_window`) with explicit window options (always-on-top, frameless/transparent for floating terminal).                                                                                                                                         |
| Background concurrency & helpers                                | `utilityProcess`, `worker_threads`, `node-pty`, `@parcel/watcher`, `ELECTRON_RUN_AS_NODE`           | `tokio` async tasks + `tokio::task::spawn_blocking` for CPU/sync I/O. In-process `orca-sidecar` watcher library. `orca-terminal-host` / `portable-pty` for detached PTY lifetime. Zero Node runtime shipped.                                                                |

---

## 5. Phased Order and Benchmark Gates

Keep a runnable binary at every phase. Measure on macOS arm64 (same 10-run, 120 s idle protocol as the 805.5 MiB baseline) plus Linux x64 and Windows x64 smoke runs.

| Phase                                                | Goal                                                                                                                                                                      | Tasks                                            | Exit Gate (vs 805.5 MiB Electron baseline)                                                                                                                                                                                                                                                                                                        |
| ---------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Phase 0: Foundation**                              | Cargo workspace, CI, design tokens, RPC/storage specs, `native/` crate integration                                                                                        | T01–T05, T06                                     | `cargo build --release` succeeds on macOS/Linux/Windows. Schema & RPC wire contract tests pass against captured Electron/mobile fixtures. Linux glibc ≤ 2.31 verified.                                                                                                                                                                            |
| **Phase 1: Headless Backend**                        | Standalone `orcad-rs` running RPC, SQLite, git, watcher, `orca-terminal-host`, SSH/WSL; mobile & CLI work against it                                                      | T07–T14, T16–T18, T20–T23, T25–T34, T80, T84–T85 | **RAM gate:** headless `orcad-rs` idle ≤ **45 MiB** (vs 241 MiB Electron main + 59 MiB journal + 62 MiB scanner). **Startup gate:** RPC ready ≤ **150 ms**. Existing mobile app connects and opens/types in a terminal with zero changes to `mobile/`.                                                                                            |
| **Phase 2: GPUI Shell + Terminal MVP**               | Bootable Orca GPUI desktop app with sidebar, tabs, split panes, GPU terminal, local + SSH + WSL                                                                           | T15, T63–T69 (core), T73–T74, T83 (start)        | **Whole-app idle RAM gate:** ≤ **120 MiB** (≥ 85% reduction vs 805.5 MiB). **Startup to interactive terminal:** ≤ **400 ms**. **Key-to-glyph latency p99:** ≤ **8 ms**. **Terminal `cat` throughput:** ≥ Electron + WebGL baseline. **Scroll:** 120 fps steady on ProMotion / 60 fps on 60 Hz with 0 dropped frames on 50k-line scrollback.       |
| **Phase 3: Editor, Git, Files & Core IDE**           | Editor/diff viewer, source-control UI, multi-provider git hosts, ripgrep, ports, settings, command palette                                                                | T24, T75, T78 (core), T72 (preflight/perms)      | **Whole-app idle RAM gate:** ≤ **150 MiB** with 1 repo + 3 terminals + 1 editor open. **Large diff open (5,000 lines):** ≤ **150 ms**. **Ripgrep search:** ≤ existing `rg` baseline.                                                                                                                                                              |
| **Phase 4: Browser, Agents, Chat, Bots & Ecosystem** | `wry` pane, `chromiumoxide` + Lightpanda + `chrome-headless-shell`, all agent providers, native chat, AI vault, bots, connectors, plugins, speech, computer-use, emulator | T35–T62, T76–T77, T78 (rest), T79                | **Whole-app idle RAM gate (browser closed, agents idle):** ≤ **180 MiB**. **Lightpanda idle RAM:** ≤ **40 MiB** when active, **0 MiB** after 60–120 s idle reaper. **`chrome-headless-shell`:** **0 MiB** when idle (reaped after 60–120 s). **AI vault scan CPU:** ≤ closed PR #60377 Rust scanner. **Whole-app idle CPU:** ≤ **0.5%** (1 core). |
| **Phase 5: Polish, Packaging & Cutover**             | Auto-updater, crash reporting, signing/notarization, Electron/Node/preload removal                                                                                        | T19, T70–T71, T81–T83, T86                       | **Whole-app idle RAM gate (all features enabled, 10-run median, 120 s idle):** ≤ **200 MiB** (≤ 25% of 805.5 MiB baseline). Zero Electron/Chromium/Node/Bun binaries in release bundle. All golden journeys pass.                                                                                                                                 |

---

## 6. What NOT to Port

Skip these dead, obsolete, Electron-only, or low-value items found during the scan:

1. **`src/preload` (24,418 lines, 272 files):** Electron `contextBridge`/`ipcRenderer` boundary. Gone when UI and backend share one process.
2. **`src/main/ipc` (114,257 lines, 962 files):** Electron `ipcMain` shim layer. Replace with direct typed Rust calls (and RPC handlers for CLI/mobile/remote).
3. **`src/main/ssh/legacy-relay` (5,326 lines, 42 files):** Marked `COMPAT(legacy-relay-bridge)`, revisit `2027-01-15`. Drop once telemetry confirms old `relay.js --detached` terminals are gone.
4. **`src/main/browser/extensions` (26,206 lines, 190 files):** Chromium MV3 extension runtime. Incompatible with `wry` and Lightpanda. Defer indefinitely.
5. **`src/main/browser/electron-fixtures` (309 lines, 5 files):** Electron popup/display test probes.
6. **`src/main/worker-threads` (2,036 lines), `src/main/utility-worker-host` (1,784 lines), `src/main/worker-thread-child-process` (1,460 lines):** Node event-loop/V8-cage workarounds. Replace with `tokio` tasks and `spawn_blocking`.
7. **`src/main/node-runtime` (3,395 lines) and `src/shared/node-runtime/node-runtime-pin.ts` (202 lines) and `config/bundled-bun-aot-runtime.cjs` (209 lines):** No pinned Node or Bun runtime ships in the Rust build.
8. **`src/main/hang-watchdog` (4,010 lines):** Built largely for macOS 26 AppKit + Electron main-thread deadlocks. Replace with a ~200-line tokio heartbeat watchdog (T70).
9. **`src/main/persistence/profile-state/legacy-json` (479 lines) and `src/main/persistence/migrating-orcad-catalog` (9,416 lines):** Keep only a minimal one-shot JSON-to-SQLite migration tool if older installs still exist; drop ongoing dual-write paths.
10. **Trivial stubs/workarounds:** `src/main/openclaude` (8 lines), `src/main/configuration-import` (15 lines), `src/main/schema-validation` (17 lines, Zod compile workaround), `src/main/grok-accounts` (36 lines), `src/main/cursor-accounts` (32 lines).
11. **Growth/novelty UI:** `src/main/star-nag` (743 lines) + `src/renderer/src/components/star-nag` (507 lines); `src/renderer/src/components/pet` (1,521 lines, sprite pet overlay). Defer or drop.
12. **`src/renderer/src/component-fixtures` (1,210 lines):** React/Vite fixture explorer. Replace with lightweight GPUI `examples/` binaries.
13. **`config/dark-build-switches.cjs` (83 lines) & `src/shared/sidebar-list/feed/sidebar-inputs-switch.ts` (10 lines):** Electron-era dark-build flag (`ORCA_SIDEBAR_INPUTS`).
14. **All `config/patches/` (35 `.patch` files + `xterm-src/`):** Includes 6 custom-patched `@xterm/*` packages, `node-pty@1.1.0.patch`, `electron-updater@6.8.12.patch`, `monaco-editor@0.55.1.patch`, `ssh2@1.17.0.patch`, `ws@8.23.2.patch`, `serve-sim@0.1.50.patch`, `@vscode/windows-process-tree@0.8.0.patch`. Retire as each npm package is removed.
15. **Eval harnesses inside `src/cli`:** `src/cli/bot-orchestration-eval` (6,142 lines) and `src/cli/bot-automation-eval` (5,021 lines). Keep as standalone dev/CI tools speaking RPC; do not compile into the desktop binary.
16. **N-API `.node` wrappers:** `native/macos-history-swipe` (100 lines), `native/macos-menu-dead-key` (110 lines), `native/macos-shipit-scheduling` (108 lines), `native/windows-notifications` (87 lines), `native/windows-power` (195 lines), `native/windows-registry` (284 lines), `native/windows-security` (1,329 lines). Replace with direct Rust `objc2` / `windows-sys` calls in the Cargo workspace.
17. **`src/types/` (16 lines, 2 `.d.ts` files):** `build-constants.d.ts` and `undici-agent-subpath.d.ts`. Replace with Rust compile-time `env!()` constants and `reqwest` (no `undici`).
18. **`orca.yaml` (4 lines):** Repo-local dev setup script invoking `pnpm install` for this Electron checkout. Replaced by `cargo build`. (User-workspace `orca.yaml` hook parsing lives in `src/shared/workspace-setup` and is ported in T29.)
19. **`src/shared/pets` (196 lines):** Shared sprite pet defaults/copy paired with `src/renderer/src/components/pet`. Defer or drop.
20. **`src/shared/schema` (132 lines), `src/shared/timers` (12 lines), `src/shared/background-worker` (5 lines):** Node/Zod workarounds (`lazy-zod-schema.ts`, `unref-timer.ts`, worker pause channels). Also drop `zod-salvage.ts` inside `src/shared/validation`.
21. **`src/shared/runtime` (780 lines):** Bun AOT rollout contracts and Node sibling-require helper. No Bun/Node runtime ships.
22. **`src/shared/desktop-distribution` (165 lines):** Electron AppImage Node runtime cache and ShipIt process listing helpers (superseded by T71/T81).
23. **`src/shared/history-swipe` (181 lines):** Trackpad history-swipe gesture shim for `native/macos-history-swipe`. WKWebView/`wry` handles native swipe gestures.
24. **Mocks, fixtures, and test-support dirs:** `src/main/__mocks__` (0 non-test, 130 mock lines), `src/renderer/src/components/__mocks__` (0 non-test, 230 mock lines), `src/renderer/src/test-support` (11 lines, Monaco test helper), `src/shared/__fixtures__` (98 lines), `src/shared/fixtures` (JSON fixtures), `src/shared/testing` (130 lines), and `src/shared/__tests__` (test directory). Replace with Rust unit/integration test fixtures.

---

## 6b. Kept As-Is (Mobile, Cloud, Shared Build Scripts, Resources)

These subsystems stay outside the Rust desktop rewrite, but the Rust backend must honor their wire contracts or update build wiring:

- **Mobile app (`mobile/`, stays Expo / React Native):**
  - Keep `mobile/app`, `mobile/assets`, `mobile/fastlane`, `mobile/locales`, `mobile/modules`, `mobile/packages/expo-two-way-audio`, `mobile/patches`, `mobile/plugins`, `mobile/src`, and `mobile/web-entry` unchanged.
  - **Wire compatibility:** `mobile/rpc-foundation/` holds **118 golden RPC recordings** (`goldens/`), `pilot-scenarios.json`, `settings-recording-coverage.json`, and `live-probe/`. The Rust RPC server (`T17`, `T18`) must pass these goldens without modifying `mobile/`.
  - **Scripts coupled to desktop code (`mobile/scripts/`, 10 files):** `check-node-tests-typecheck.mjs`, `check-tests-typecheck-ratchet.mjs`, `mobile-typecheck-compiler.mjs` (invoke repo typecheck/compiler tooling), plus 7 scenario/mock files importing `../../src/shared/...` (`mobile-lag-scenario.ts`, `repro-workspace-picker-lag.ts`, `mock-server-account-state.ts`, `mock-server-forked-chats-scenario.ts`, `mock-server-native-chat-scenario.ts`, `mock-server-rpc-handlers.ts`, `mock-server-session-tabs-fixture.ts`). `sync-compressed-locale-catalogs.cjs` reads `src/i18n/locales/*.json` (comment references mobile's locale source). Decouple these in **T86** before `T82` deletes `src/shared/`.
  - Also keep `config/scripts/mobile-crash` (symbolication) and `config/scripts/package-manager` (pnpm lockfile check while `mobile/` and `cloud/` stay JS).
- **Cloud services (`cloud/`, stays TypeScript server code):**
  - All `cloud/apps/*`, `cloud/dev`, `cloud/docs`, `cloud/patches`, `cloud/scripts`, and `cloud/security` stay TypeScript/ops code with no Rust rewrite.
  - **Contracts the Rust desktop MUST speak:** `cloud/packages/relay-contract` (1,228 lines → **T18**), `cloud/packages/push-contract` (322 lines → **T18** / **T64**), and `cloud/packages/connector-contract` (5,158 lines → **T53**).
  - **Server-only (Rust desktop does not touch):** `cloud/packages/cloud-database` (995 lines) and `cloud/packages/postgres-schema` (555 lines).
- **Build, release, signing, CI, and remote-host-build (`config/` and `config/scripts/`):**
  - Replaced directly by Cargo + CI: `config/build-plugins`, `config/bun-aot-policy`, `config/oxlint-plugins`, `config/ast-grep`, `config/audit-tools`, `config/agent-plugins`, `config/scripts/{cli-distribution,desktop-build,desktop-distribution (JS wrapper),development,electron-installation,node-resolution,node-runtime,node-server,static-analysis,terminal-dependencies,test-fixtures,test-runtime,tool-invocation,typecheck,windows-apphang-repro,workspace,workspace-package-build}`.
  - Reused or ported to Rust release/CI (**T01, T31, T34, T71, T81, T83**): `config/nsis` (Windows installer hooks), `config/docker` (headless/glibc 2.31 smoke containers), `config/scripts/ci`, `config/scripts/release`, `config/scripts/desktop-distribution` (codesign/notarization/AppImage/NSIS rules), `config/scripts/macos` (`Orca Agents.app` `LC_UUID`/TCC checks), `config/scripts/orcad-distribution` (single Rust `orcad` binary), `config/scripts/remote-host-build` (cross-compiled Rust `orca-wsl-guest`), `config/scripts/native-build` (merged into Cargo workspace), `config/scripts/build-identity` (`build.rs` `ORCA_BUILD_COMMIT`), `config/scripts/artifact-storage`, `config/scripts/archives`, `config/scripts/workflow`, `config/scripts/worktree-storage`, `config/scripts/dependency-security` (`cargo-deny`).
  - Kept conditional on web client decision (**T82**): `config/scripts/build`, `config/scripts/mobile-web`, `config/scripts/mobile-web-app`, `config/scripts/web-build`.
- **Bundled resources (`resources/`):**
  - Keep and ship in the Rust bundle without `app.asar`: `resources/app-icons`, `resources/build` (entitlements + icons), `resources/darwin`, `resources/icon-source`, `resources/licenses` (augment via `cargo-about`/`cargo-deny`), `resources/linux`, `resources/native-chat-visuals`, `resources/notebook` (`kernel-bridge.py`), `resources/notification-sounds`, `resources/onboarding`, `resources/plugins`, `resources/skills`, `resources/tray`, `resources/win32`.

---

## 7. Detailed Migration Tasks (T01–T86)

### A. Workspace, Build & Shared Core

#### T01. Create Rust Cargo workspace and toolchain config

1. **ID & Title:** T01 — Create Rust Cargo workspace and toolchain config
2. **Current Orca code:** `package.json` (481 lines), `electron.vite.config.ts` (326 lines), `tsconfig.json`, `pnpm-workspace.yaml`, `config/scripts/native-build/`
3. **What it does today:** Orchestrates pnpm monorepo, `electron-vite` builds, Bun AOT bundles, and per-platform native builds.
4. **Rust replacement:** Root `Cargo.toml` workspace with pinned `rust-toolchain.toml`, `cargo-deny`, `clippy` lints matching `native/orca-terminal-host/Cargo.toml`, and `cargo-nextest`. Best choice for unified incremental builds and LTO release profiles.
5. **How:**
   1. Add crates: `orca-core`, `orca-rpc`, `orca-db`, `orca-git`, `orca-fs`, `orca-pty`, `orca-terminal`, `orca-daemon`, `orca-orcad`, `orca-ssh`, `orca-wsl`, `orca-browser`, `orca-agents`, `orca-chat`, `orca-bots`, `orca-integrations`, `orca-plugins`, `orca-os`, `orca-ui`, `orca-app`, `orca-cli`.
   2. Add existing `native/orca-terminal-host`, `native/orca-sidecar`, `native/windows-agent-hook`, `native/windows-cli-launcher` as workspace members.
   3. Configure `[profile.release]` (`lto = "thin"`, `codegen-units = 1`, `strip = true`, `opt-level = 3` for hot crates, `"z"` for CLI helpers) and `mimalloc` or system allocator benchmark flag.
   4. Add Ubuntu 20.04 (glibc 2.31) build target config in CI.
6. **Expected RAM and CPU effect:** No runtime process yet; eliminates Electron/Vite/Node runtime baseline (**Estimate:** release binary starts with ~15–25 MiB RSS for bare GPUI shell vs ~241 MiB Electron main).
7. **Performance risk & regression prevention:** Release build misconfiguration (`opt-level = 0` or wrong allocator) causes slow VT/UI. Benchmark binary size, cold start, and allocator RSS via `heaptrack` / macOS `footprint`; enforce `opt-level = 3` for `orca-terminal` and `orca-ui`.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Targets macOS arm64/x64, Linux x64/arm64 (glibc 2.31), Windows x64/arm64. Linux/macOS musl/static options for `orcad`. No mobile impact.
9. **Size & dependencies:** M | Deps: none.

#### T02. Port shared core types, IDs, and error contracts (`orca-core`)

1. **ID & Title:** T02 — Port shared core types, IDs, and error contracts
2. **Current Orca code:** `src/shared/` (4,790 files, 489,665 lines; notably `src/shared/rpc-contract` 19,160 lines, `src/shared/agent-session` 40,631 lines, `src/shared/remote-runtime` 34,457 lines, `src/shared/terminal` 18,687 lines, `src/shared/workspace-layout` 18,537 lines, `src/shared/worktree` 7,996 lines, `src/shared/project` 3,812 lines, `src/shared/execution-host` 2,296 lines), `src/shared/collections` (836 lines), `src/shared/errors` (55 lines), `src/shared/hashing` (116 lines), `src/shared/identifiers` (31 lines), `src/shared/json` (295 lines), `src/shared/time-format` (28 lines), `src/shared/validation` (199 lines)
3. **What it does today:** Defines TypeScript types, Zod validators, host-qualified ID composers, and wire contracts shared across main, renderer, CLI, `orcad`, and mobile.
4. **Rust replacement:** `serde`, `serde_json`, `uuid`, `thiserror`, `schemars` (for JSON Schema generation / TS drift checks). Zero runtime Zod compilation overhead.
5. **How:**
   1. Start with wire-facing types only: `HostId`, `WorkspaceId`, `WorktreeId`, `TabId`, `PaneId`, `PtyId`, `SessionId`, `AgentKind`, `RpcError`.
   2. Preserve exact camelCase JSON field names and host-qualified ID string formats.
   3. Generate JSON Schema from Rust structs and compare against existing `src/shared/rpc-contract` fixtures in CI.
   4. Leave renderer-only helper types unported.
6. **Expected RAM and CPU effect:** Replaces `zod` runtime schema trees and dynamic validation overhead in Node. **Estimate:** saves ~15–25 MiB of V8 heap/bytecode vs main process Zod graph.
7. **Performance risk & regression prevention:** Excessive `serde_json::Value` cloning on hot RPC paths. Use typed structs and `&str` / `Arc<str>` borrowing; benchmark serde round-trip (target: ≤ 5 µs per typical RPC frame).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Use newtypes distinguishing git worktrees from folder workspaces (`WorkspaceKind::Worktree | WorkspaceKind::Folder`) so no code assumes every workspace is a git worktree. Keep wire JSON identical for `mobile/`.
9. **Size & dependencies:** XL | Deps: T01.

#### T03. Port i18n catalogs, themes, and design tokens

1. **ID & Title:** T03 — Port i18n catalogs, themes, and design tokens
2. **Current Orca code:** `src/main/i18n` (109 lines), `src/renderer/src/i18n` (876 lines), `src/main/theme` (298 lines), `src/renderer/src/assets/main.css` (6,301 lines), `docs/STYLEGUIDE.md` (106 lines), `src/main/warp-themes` (1,269 lines), `src/main/ghostty` (1,043 lines), `src/main/kitty` (425 lines), `src/main/terminal-config-import` (219 lines), `src/shared/text/emojibase-en-shortcodes.json` (4,276 lines), `src/shared/i18n` (480 lines), `src/shared/color` (147 lines), `src/shared/styles` (193 lines), `src/shared/terminal-themes` (1,881 lines), `src/shared/theme` (262 lines), `src/shared/text` (1,799 lines), `src/renderer/src/assets` (11,784 lines)
3. **What it does today:** Loads i18next JSON catalogs, resolves light/dark CSS variable tokens, and imports Warp/Ghostty/Kitty terminal themes.
4. **Rust replacement:** `rust-i18n` or lightweight embedded JSON lookup table (`phf` / `HashMap` loaded on demand for active locale only); GPUI `Theme` struct mirroring `main.css` semantic tokens (`background`, `card`, `popover`, `primary`, `secondary`, `muted`, `accent`, `destructive`, `border`, `ring`, `sidebar*`, `--git-decoration-*`).
5. **How:**
   1. Parse `src/renderer/src/assets/main.css` `:root` and `.dark` tokens into typed Rust theme definitions at build time.
   2. Load only the active locale JSON file into memory (do not embed all locales in heap).
   3. Port Warp, Ghostty, and Kitty theme parsers in pure Rust (`serde_yaml`, `nom`/line parser).
   4. Embed compressed `emojibase-en-shortcodes.json` for worktree naming.
6. **Expected RAM and CPU effect:** **Estimate:** ~2–4 MiB RAM vs Tailwind/CSSOM/i18next JS runtime (~10–20 MiB in renderer).
7. **Performance risk & regression prevention:** String formatting allocations on every frame. Return `&'static str` / `SharedString` for static labels; benchmark locale lookup (target: < 50 ns/key).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Theme follows OS light/dark preference (`WindowAppearance`). Bundle `Geist` font matching `docs/STYLEGUIDE.md`.
9. **Size & dependencies:** M | Deps: T01, T02.

#### T04. Port structured logging, telemetry, observability, and diagnostics

1. **ID & Title:** T04 — Port structured logging, telemetry, observability, and diagnostics
2. **Current Orca code:** `src/main/telemetry` (4,665 lines), `src/main/observability` (2,176 lines), `src/main/diagnostics` (1,141 lines), `src/main/perf-notices` (215 lines), `src/main/stats` (518 lines), `src/shared/telemetry` (4,619 lines), `native/process-footprint-macos/main.swift` (23 lines), `src/renderer/src/diagnostics` (4,190 lines), `src/shared/observability` (505 lines), `src/shared/diagnostics` (173 lines), `src/shared/feedback` (103 lines), `src/shared/perf-notices` (47 lines), `src/cli/diagnostics` (137 lines)
3. **What it does today:** Emits structured logs, sends opt-in PostHog telemetry, tracks memory/process footprint, and gathers diagnostic bundles.
4. **Rust replacement:** `tracing`, `tracing-subscriber`, `tracing-appender` (rolling non-blocking file logs), lightweight async PostHog batch client via `reqwest` (gated at compile time by `ORCA_BUILD_IDENTITY`), and OS memory probes (`mach2` / `proc_pid_rusage` on macOS, `/proc/self/smaps_rollup` on Linux, `GetProcessMemoryInfo` on Windows).
5. **How:**
   1. Replace `posthog-node` with a bounded channel (`mpsc::channel(256)`) flushing JSON batches every 30 s.
   2. Compile out telemetry when `ORCA_BUILD_IDENTITY` is unset (matching `electron.vite.config.ts`).
   3. Port diagnostic snapshot collector into a single on-demand command.
   4. Replace `native/process-footprint-macos` with direct `proc_pid_rusage` call.
6. **Expected RAM and CPU effect:** **Estimate:** < 2 MiB RAM and near-zero idle CPU vs `posthog-node` + JS log ring buffers (~5–10 MiB).
7. **Performance risk & regression prevention:** Synchronous disk logging on UI/PTY threads. Use `tracing_appender::non_blocking` with bounded queue dropping oldest on flood; benchmark log throughput (target: ≥ 200k lines/s without blocking caller).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Use XDG/AppData/Library log dirs via `directories` crate. Tag events with host kind (`local`/`ssh`/`wsl`).
9. **Size & dependencies:** S | Deps: T01, T02.

#### T05. Port process host, PATH budgeting, and safe spawn wrappers

1. **ID & Title:** T05 — Port process host, PATH budgeting, and safe spawn wrappers
2. **Current Orca code:** `src/packages/process-host` (3,889 lines, 32 files), `src/main/windows/windows-process-table.ts` (part of `src/main/windows` 2,889 lines), `src/main/lib` (567 lines), `src/main/system` (59 lines), `src/shared/process-observation` (2,768 lines), `src/shared/concurrency` (1,206 lines), `src/shared/process-streams` (216 lines)
3. **What it does today:** Spawns child processes safely across OSes, enforces Windows 30,720-char PATH budgets (31,744 with leading Orca CLI dir), prevents MSYS breakaway, and reads the Windows process table without `powershell.exe`.
4. **Rust replacement:** `tokio::process::Command` + `windows-sys` (`CreateToolhelp32Snapshot`, Job Objects without `JOB_OBJECT_LIMIT_BREAKAWAY_OK`, `NtQueryInformationProcess`) + `nix` (Unix process groups / `killpg`).
5. **How:**
   1. Implement cross-platform `ProcessHost` trait with async wait, stdout/stderr byte caps, and verified process-tree termination.
   2. Port Windows PATH deduplication/fitting rules verbatim (system dirs prioritized, never log PATH contents).
   3. Port Windows process-table reader using Win32 Toolhelp32/NT APIs (zero `powershell.exe` forks, zero EDR triggers like `-EncodedCommand` or `-ExecutionPolicy Bypass`).
   4. Port `hidden-probe-cwd` and background FS semaphore (`tokio::sync::Semaphore`).
6. **Expected RAM and CPU effect:** Eliminates `@vscode/windows-process-tree` N-API addon and Node `child_process` wrapper overhead. **Estimate:** saves ~4–8 MiB RAM and avoids slow cold `CreateProcessW` on main loop.
7. **Performance risk & regression prevention:** Blocking spawn stalls tokio worker threads. Keep spawns async; benchmark 100 concurrent short commands (target: p95 overhead ≤ 2 ms above OS fork/exec).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Enforces every rule in `docs/agents-md-refs/cross-platform-support.md`. Windows PATH budget tested against 40 KB synthetic PATH.
9. **Size & dependencies:** M | Deps: T01, T02, T04.

### B. Storage & Persistence

#### T06. Build `rusqlite` foundation, pool, and schema migrations (`orca-db`)

1. **ID & Title:** T06 — Build `rusqlite` foundation, pool, and schema migrations
2. **Current Orca code:** `src/main/sqlite` (2,040 lines, 16 files), `native/journal-file-lock/main.c` (289 lines)
3. **What it does today:** Wraps `node:sqlite` (`DatabaseSync`) with integer readers, WAL checkpoints, schema write-floor guards, row caches, and file hardening.
4. **Rust replacement:** `rusqlite` (with `bundled`, `modern_sqlite`, `fts5` features) + dedicated writer thread (`std::thread` with `crossbeam-channel`) + read-only connection pool (`r2d2` or small `Vec<Connection>` mutex pool).
5. **How:**
   1. Open existing Orca SQLite DB files with identical `PRAGMA journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=5000`, `foreign_keys=ON`.
   2. Port `sqlite-schema-write-floor` and `harden-database-files` (0o600 POSIX / owner-only DACL Windows).
   3. Port `journal-file-lock` locking semantics directly using `fs2` / `flock` / `LockFileEx` (keep `native/journal-file-lock` only if external processes share the exact protocol).
   4. Guarantee zero SQLite calls on the GPUI UI thread.
6. **Expected RAM and CPU effect:** Removes `node:sqlite` + JS wrapper objects + dedicated DB utility process overhead (closed PR #60388 showed the journal reader alone used **59 MiB** under Electron). **Estimate:** **3–6 MiB** RAM per DB pool with bounded page cache (`PRAGMA cache_size = -2000`, 2 MiB max).
7. **Performance risk & regression prevention:** WAL bloat or UI stall on fsync. Configure bounded `wal_autocheckpoint` and benchmark 10k batch inserts + 1k concurrent reads (target: p99 read < 1 ms, write batch < 30 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same SQLite file format on mac/linux/windows so users can upgrade seamlessly from Electron Orca.
9. **Size & dependencies:** M | Deps: T01, T02, T04.

#### T07. Port profile state SQLite authority and atomic snapshots

1. **ID & Title:** T07 — Port profile state SQLite authority and atomic snapshots
2. **Current Orca code:** `src/main/persistence/profile-state` (12,666 lines, 94 files), `src/main/persistence/atomic-snapshot-writer.ts`, `src/main/orca-profiles` (10,348 lines, 77 files), `src/shared/orca-profiles` (1,843 lines)
3. **What it does today:** Stores profile settings, project catalogs, repo state, automation runs, document parts, and backups in SQLite via a worker authority.
4. **Rust replacement:** `orca-db::profile_state` running on the dedicated writer thread from T06. Replaces `profile-state-writer-worker-entry` and `profile-state-backup-worker-entry`.
5. **How:**
   1. Map existing tables and document-part keys 1:1 for zero-data-loss upgrade from Electron Orca.
   2. Implement debounced atomic commits with crash-safe WAL recovery and backup rotation.
   3. Port `orca-profiles` multi-profile directory switching, locks, and project transfer.
   4. Retain `profile-state/offline-access` read-only mode when another Orca process holds the write lock.
6. **Expected RAM and CPU effect:** Drops 2 Node worker threads (~20–30 MiB combined). **Estimate:** ~2–4 MiB active state.
7. **Performance risk & regression prevention:** Large JSON blobs parsed repeatedly on startup. Store hot fields in indexed columns and lazy-load cold document parts; benchmark profile load (target: ≤ 25 ms for 100 workspaces).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserve Windows unreadable-secret-file preservation (refuse to overwrite if DACL denies read). Works identically for git worktrees and folder workspaces.
9. **Size & dependencies:** L | Deps: T06.

#### T08. Port loading-store, caches, and terminal topology persistence

1. **ID & Title:** T08 — Port loading-store, caches, and terminal topology persistence
2. **Current Orca code:** `src/main/persistence/loading-store` (18,438 lines, 117 files), `src/main/persistence/terminal-topology` (4,914 lines, 32 files), `src/main/persistence/tracking-repos` (3,967 lines), `src/main/persistence/restoring-sessions` (3,114 lines), `src/main/persistence/applying-settings` (1,954 lines), `src/main/persistence/scheduling-automations` (1,947 lines), `src/main/persistence/leasing-ssh-ptys` (1,126 lines), `src/shared/settings` (2,977 lines), `src/shared/workspace-session` (3,797 lines)
3. **What it does today:** Loads workspace sessions, terminal tab/split topologies, GitHub caches, SSH PTY leases, settings, and workspace lineage at startup.
4. **Rust replacement:** Typed `orca-db` repositories backed by T06. Replaces `github-cache-writer-worker-entry` and `worktree-catalog-worker-entry`.
5. **How:**
   1. Port `terminal-topology` leaf-move and concurrent-close invariants with unit tests.
   2. Port `leasing-ssh-ptys` durable lease table (excluding legacy-relay `bridgedPtyIds` unless telemetry still requires it).
   3. Port `github-cache` writer with bounded TTL eviction.
   4. Port settings application pipeline and migration cohort flags (preserving defaults for existing profiles).
6. **Expected RAM and CPU effect:** Drops `github-cache-writer-worker-entry` thread. **Estimate:** ~3–6 MiB vs ~25–40 MiB JS object graphs in Electron main.
7. **Performance risk & regression prevention:** Startup blocked waiting on GitHub cache commits. Make cache loads lazy/background; benchmark cold startup restore (target: ≤ 40 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserve `closed-terminal-tab-write-fence` and SSH PTY lease durability across app restarts.
9. **Size & dependencies:** L | Deps: T06, T07.

#### T09. Port foreign SQLite readers (OpenCode, Chromium cookies, iMessage)

1. **ID & Title:** T09 — Port foreign SQLite readers
2. **Current Orca code:** `src/main/foreign-sqlite-readers` (3,077 lines, 27 files), `src/main/browser/cookies/chromium` (part of `src/main/browser/cookies` 11,752 lines), `src/main/imessage` (3,238 lines)
3. **What it does today:** Safely opens third-party SQLite DBs (copying locked files when needed) in isolated Node workers to avoid crashes and heap spikes.
4. **Rust replacement:** `rusqlite` opened `SQLITE_OPEN_READ_ONLY` (with temp snapshot copy via `std::fs::copy` + WAL/SHM siblings when locked) on `spawn_blocking`.
5. **How:**
   1. Port safe snapshot-copy helper checking max file size and symlink guards (`O_NOFOLLOW` on Unix).
   2. Port OpenCode session SQLite row reader.
   3. Port Chromium/Firefox cookie table reader (decryption handled by T63).
   4. Port macOS `chat.db` iMessage snapshot reader (gated by Full Disk Access check).
6. **Expected RAM and CPU effect:** Eliminates `foreign-sqlite-reader-entry` and `browser-cookie-source-sites-worker-entry` and `imessage-worker-entry` Node processes/threads. **Estimate:** saves ~40–60 MiB peak RSS; ~1–2 MiB transient during scan.
7. **Performance risk & regression prevention:** Large foreign DB copy stalling I/O. Stream-copy with byte cap and run on dedicated blocking thread; target < 100 ms for 50 MB DB.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** iMessage macOS-only. Chromium cookie paths guarded for macOS/Linux/Windows. Support WSL OpenCode DB paths via T34.
9. **Size & dependencies:** M | Deps: T06.

#### T10. Build one-shot legacy JSON importer (replace ongoing dual-write)

1. **ID & Title:** T10 — Build one-shot legacy JSON importer
2. **Current Orca code:** `src/main/persistence/profile-state/legacy-json` (479 lines, 7 files), `src/main/persistence/moving-wsl-projects` (15,644 lines, 116 files), `src/main/persistence/migrating-orcad-catalog` (9,416 lines, 69 files), `src/shared/orcad-migration` (3,401 lines), `src/shared/wsl-move` (2,623 lines)
3. **What it does today:** Imports pre-SQLite JSON state files, migrates legacy `orcad` catalogs, and manages moving WSL projects between drives.
4. **Rust replacement:** Standalone `orca-db::import` module run only when no SQLite DB exists (or via `orca migrate` CLI). Keep `moving-wsl-projects` logic as a dedicated task service.
5. **How:**
   1. Detect legacy JSON files on first launch and import inside a single SQLite transaction.
   2. Never overwrite or delete the original JSON file; rename to `.bak` only after commit + integrity check.
   3. Port only the active WSL project move state machine (drop dead legacy migration shims).
6. **Expected RAM and CPU effect:** **Estimate:** 0 MiB steady-state RAM (runs once, frees immediately).
7. **Performance risk & regression prevention:** Huge JSON import spike. Use streaming `serde_json` deserializer; test against 100 MB synthetic profile.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Windows/WSL move flow must respect MSYS/drive path conversions and preserve git metadata.
9. **Size & dependencies:** M | Deps: T07, T08.

### C. Terminal & Daemon Host

#### T11. Reuse and extend `native/orca-terminal-host`

1. **ID & Title:** T11 — Reuse and extend `native/orca-terminal-host`
2. **Current Orca code:** `native/orca-terminal-host` (10,715 lines, 9 files; `src/` 8 files, 9,451 lines), `src/main/pty/rust-pty-host` (2,839 lines, 16 files), `src/main/pty` (12,367 lines, 105 files)
3. **What it does today:** Thin Rust PTY host supporting `pty-bridge-v1` framed protocol, Unix PTY (`portable-pty`) and Windows ConPTY (`CreatePseudoConsole`), detached server mode, live handover buffering (4 MiB/PTY), 16 MiB write queue, and foreground pgid inspection.
4. **Rust replacement:** Keep `native/orca-terminal-host` as-is as the detached PTY owner. Add a Rust client crate (`orca-pty`) speaking `pty-bridge-v1` directly over Unix socket / Windows Named Pipe / stdio. Remove `node-pty` fallback completely.
5. **How:**
   1. Extract wire types (`CMD_JSON`, `CMD_WRITE`, `CMD_FENCED_WRITE`, `EVT_JSON`, `EVT_DATA`) into shared `orca-pty-wire` module so host and daemon share one schema.
   2. Keep the ownership contract strict: no VT emulation and no domain concepts inside `orca-terminal-host`.
   3. Port `src/main/pty` shell launch planning (`createPtyShellLaunchPlan`, login flags, fish/zsh/bash/pwsh/cmd/Git Bash rules, PATH injection) into `orca-pty`.
   4. Remove `ORCA_USE_RUST_PTY_HOST` fallback flag and `node-pty@1.1.0.patch`.
6. **Expected RAM and CPU effect:** Already Rust; removing `node-pty` eliminates ~5–10 MiB native addon + JS buffering copies. **Estimate:** ~2–4 MiB per host process + active PTY buffers.
7. **Performance risk & regression prevention:** Extra socket copy overhead vs in-process PTY. Benchmark raw throughput (`yes | head -c 100M`) and fenced-write latency (target: ≥ 400 MB/s pipe throughput, p99 write latency < 0.5 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserve Windows ConPTY `dwFlags = 0` fix, Job Objects without `JOB_OBJECT_LIMIT_BREAKAWAY_OK`, `PATHEXT` sanitization, macOS `LC_UUID` + TCC attribution (`docs/agents-md-refs/macos-daemon-tcc-attribution.md`), and Linux `IUTF8`. Works on local, SSH (`orcad`), and WSL hosts.
9. **Size & dependencies:** M | Deps: T01, T02, T05.

#### T12. Build headless VT engine with `alacritty_terminal`

1. **ID & Title:** T12 — Build headless VT engine with `alacritty_terminal`
2. **Current Orca code:** `src/main/daemon/emulation` (2,927 lines, 24 files), `config/patches/xterm-upstream.json` (167 lines; patches `@xterm/headless` 6.1.0-beta.338 and `@xterm/addon-serialize` 0.15.0-beta.334)
3. **What it does today:** Runs patched `@xterm/headless` inside the JS daemon to maintain terminal grids, scrollback, OSC/CSI state, and serialized replay snapshots.
4. **Rust replacement:** `alacritty_terminal` (`Term`, `Grid`, `vte::Parser`) with custom snapshot serializer (compact binary or ANSI replay stream). Best choice: battle-tested, fast VT parser, zero JS allocation.
5. **How:**
   1. Audit every patch in `config/patches/xterm-src/@xterm__headless@6.1.0-beta.338.src.patch` and `@xterm__addon-serialize@0.15.0-beta.334.src.patch` and list required behavioral invariants (e.g., partial escape tail handling, kitty keyboard, synchronized output DECSET 2026, OSC 52/7/8/133).
   2. Implement `TerminalEngine` wrapping `alacritty_terminal::Term` with configurable scrollback cap and memory limit.
   3. Implement snapshot serialize/deserialize for attach/replay and remote SSH/mobile clients.
   4. Port partial-escape-tail handling and multiplex ACK pacing.
6. **Expected RAM and CPU effect:** Replaces V8 `@xterm/headless` JS grid (~10–30 MiB per active heavy terminal). **Estimate:** ~1–3 MiB per 10k-line terminal grid in Rust; ~3–5× faster VT parsing CPU.
7. **Performance risk & regression prevention:** Missing xterm.js quirk breaks TUIs (Claude Code, vim, tmux, htop). Run `bench:terminal-partial-escape-tail` equivalent + `vtebench` (target: ≥ 2× `@xterm/headless` throughput, ≤ 200 µs per 64 KB chunk).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same VT engine runs in desktop app and headless `orcad` (SSH/WSL). Mobile receives ANSI replay frames compatible with its existing terminal view.
9. **Size & dependencies:** L | Deps: T01, T02, T11.

#### T13. Port daemon server, sessions, and live handover (Protocol v75)

1. **ID & Title:** T13 — Port daemon server, sessions, and live handover
2. **Current Orca code:** `src/main/daemon` (71,057 lines, 507 files: `launch` 6,866 lines, `server` 3,472 lines, `sessions` 3,583 lines, `protocol` 1,831 lines, `provider-relay` 7,468 lines, `executable-host` 3,814 lines, `shell-readiness` 1,454 lines), `src/main/runtime/terminal` (72,292 lines, 449 files)
3. **What it does today:** Owns terminal session identity, attach/replay, multiplexed streaming with backpressure, live daemon handover across updates (Protocol v75), macOS launchd stable copy, and Windows daemon-host relocation.
4. **Rust replacement:** `orca-daemon` crate using `tokio`, `orca-pty` (T11), and `orca-terminal` (T12). Supports Protocol v75 wire format for seamless handoff.
5. **How:**
   1. Implement framed Unix socket / owner-only Windows Named Pipe server with constant-time bearer token auth.
   2. Implement session registry, attach/detach, cold-park/reveal (releasing cached UI textures while keeping VT state), and fenced kill/write.
   3. Port live handover (`prepareHandover` -> `claimController` -> `resumeStream`) with zero dropped bytes/exits.
   4. Port macOS launchd stable copy launch (`AssociatedBundleIdentifiers`, same `com.stablyai.orca` identifier and `LC_UUID`, cleanup via `lsof +D` rules) and Windows `%LOCALAPPDATA%` relocation.
6. **Expected RAM and CPU effect:** Eliminates the entire Node `daemon-entry.js` process (~50–90 MiB RSS). **Estimate:** `orca-daemon` idle ≤ **8–12 MiB** RSS with 0 PTYs, +1–3 MiB per active PTY.
7. **Performance risk & regression prevention:** Backpressure bug causes memory blowup under noisy build output. Enforce per-client ring bounds + ACK pacing (matching `bench:terminal-multiplex-ack-pacing`); benchmark cold-start (`bench:daemon-coldstart` equivalent, target: ≤ 40 ms vs Node daemon).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Must keep macOS TCC grants across auto-updates (`docs/agents-md-refs/macos-daemon-tcc-attribution.md`) and survive Windows auto-update via relocated copy.
9. **Size & dependencies:** XL | Deps: T05, T11, T12.

#### T14. Port terminal shell readiness, hooks, and quick commands

1. **ID & Title:** T14 — Port terminal shell readiness, hooks, and quick commands
2. **Current Orca code:** `src/main/daemon/shell-readiness` (1,454 lines, 11 files), `src/main/daemon/process-scopes` (part of `src/main/daemon`), `src/main/pty/shell-startup/`, `src/renderer/src/components/terminal-quick-commands` (1,321 lines), `src/shared/shell` (4,249 lines)
3. **What it does today:** Detects shell prompt readiness via OSC 133/shell integration scripts, handles bash/zsh/fish/pwsh/cmd wrappers, tracks cwd changes, and runs quick commands.
4. **Rust replacement:** Embedded shell integration scripts (`include_str!`) in `orca-daemon::shell_readiness` + OSC parser hooks in T12.
5. **How:**
   1. Embed shell rc/integration scripts for zsh, bash, fish, PowerShell, and nushell.
   2. Parse OSC 7 (cwd), OSC 133 (prompt/command start/exit), and title sequences directly in the VT event handler.
   3. Port Windows setup/issue-command `.cmd` vs `#!` rule (never invoke `.cmd` via bare `cmd.exe /c` from Git Bash).
   4. Port quick-command store and dispatch.
6. **Expected RAM and CPU effect:** **Estimate:** < 0.5 MiB RAM; removes JS regex scanning of raw PTY stdout.
7. **Performance risk & regression prevention:** Slow shell startup from heavy rc wrappers. Benchmark shell spawn-to-prompt time (target: ≤ +5 ms overhead vs raw login shell).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserve `--shell` vs `--command` distinction on Windows; fence WSL login shell banners using `buildWslCapturedLoginShellCommand` equivalent.
9. **Size & dependencies:** M | Deps: T12, T13.

#### T15. Build GPU-accelerated terminal pane in GPUI

1. **ID & Title:** T15 — Build GPU-accelerated terminal pane in GPUI
2. **Current Orca code:** `src/renderer/src/components/terminal-pane` (93,376 lines, 837 files), `src/renderer/src/components/terminal` (9,830 lines, 86 files), `src/renderer/src/components/floating-terminal` (4,770 lines, 47 files), `src/renderer/src/lib/terminal` (860 lines), `src/renderer/src/store/terminals` (11,963 lines), `config/patches/@xterm__xterm@6.1.0-beta.340.patch`, `@xterm__addon-webgl`, `@xterm__addon-image`, `@xterm__addon-search`, `@xterm__addon-ligatures`, `src/renderer/src/components/standalone-terminal` (971 lines), `src/renderer/src/components/plain-ssh-terminal` (609 lines), `src/renderer/src/constants` (87 lines)
3. **What it does today:** Renders terminals via patched xterm.js + WebGL addon in Chromium, with split panes, search, ligatures, clickable links, inline images (Sixel/iTerm/Kitty), IME, selection, and floating overlay.
4. **Rust replacement:** Custom GPUI `TerminalElement` reading `Arc<FairMutex<Term>>` directly (same architecture as Zed's terminal), using Metal (macOS), Vulkan/DX12/wgpu (Linux/Windows).
5. **How:**
   1. Render batched glyph runs, background rects, box-drawing chars, underlines, and cursors directly in GPUI `paint()` with zero DOM.
   2. Implement font fallback, ligature shaping (via GPUI's CoreText/DirectWrite/HarfBuzz shaper), bold/italic, and Unicode width (East Asian / emoji clusters).
   3. Port selection, word/line double/triple click, drag-scroll, copy/paste (bracketed paste), search overlay (regex + highlight), OSC 8 + URL hover/click links, and IME preedit.
   4. Port inline image protocol (Kitty/iTerm2/Sixel) texture cache with LRU eviction and idle freeing.
   5. Port split-pane layout tree, terminal pane card header (`h-pane-card-header`, polarity following terminal bg per `docs/STYLEGUIDE.md`), and floating terminal window.
6. **Expected RAM and CPU effect:** Biggest single renderer win. Replaces Chromium DOM + xterm.js + WebGL context (~80–150 MiB across renderer + GPU process). **Estimate:** **5–15 MiB** total for 4 open terminals (including glyph atlas + scrollback).
7. **Performance risk & regression prevention:** Frame drops or sluggish scrolling on huge outputs. Benchmark:
   - Key-to-glyph latency p99 ≤ **8 ms**
   - `cat` 100 MB log throughput ≥ Electron xterm+WebGL
   - 50k-line scrollback at 120 fps (macOS ProMotion) / 60 fps (60 Hz)
   - Spinner rendering CPU (`bench:spinners` equivalent) ≤ 1% single core.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Mac `Cmd` vs Linux/Windows `Ctrl` shortcuts. Preserve Mac dead-key and Option-as-Alt behavior. Handle 50–200 ms SSH latency with optimistic local echo option / clear stall state.
9. **Size & dependencies:** XL | Deps: T03, T12, T13, T73.

### D. RPC, IPC Removal & Mobile/CLI Compatibility

#### T16. Port RPC server transport, auth, and device registry (`orca-rpc`)

1. **ID & Title:** T16 — Port RPC server transport, auth, and device registry
2. **Current Orca code:** `src/main/runtime/rpc/server` (part of `src/main/runtime/rpc` 107,726 lines, 857 files), `src/main/runtime/rpc/transports`, `src/main/runtime/rpc/callers`
3. **What it does today:** Hosts RPC over Unix domain sockets (POSIX), owner-only Named Pipes (Windows), and WebSockets (`ws`), with caller identity scoping, permissions, and device pairing/registry.
4. **Rust replacement:** `tokio` + `tokio-tungstenite` + `axum` (HTTP upgrade + health/hooks) + `interprocess` or direct `tokio::net::UnixListener` / `named_pipe::ServerOptions`.
5. **How:**
   1. Preserve exact endpoint metadata files, orphan-socket sweep on startup, and per-runtime Windows Named Pipe suffixing.
   2. Port bearer token + peer-UID (`SO_PEERCRED` / `getpeereid` / Windows SID) authentication.
   3. Port caller identity (`desktop`, `cli`, `agent`, `mobile`, `bot-share`) and permission checks before dispatching any method.
   4. Port `orca-devices.json` / SQLite device registry with atomic durability and unreadable-secret preservation.
6. **Expected RAM and CPU effect:** Replaces `ws` + Node `http`/`net` buffers. **Estimate:** ~2–4 MiB idle RAM.
7. **Performance risk & regression prevention:** Head-of-line blocking when one client stalls. Give each connection a bounded outbound channel with slow-client eviction; benchmark 50 concurrent clients × 1k RPC/s (target: p99 < 2 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Must match exact handshake and auth frames expected by `mobile/` and `cloud/apps/relay`.
9. **Size & dependencies:** L | Deps: T02, T06, T07.

#### T17. Port wire-compatible RPC dispatcher (full method surface)

1. **ID & Title:** T17 — Port wire-compatible RPC dispatcher
2. **Current Orca code:** `src/main/runtime/rpc` (107,726 lines, 857 files — `core.ts`, `dispatcher.ts`, `dispatch/`, `methods/`), `src/shared/rpc-contract` (19,160 lines), `mobile/rpc-foundation` (118 golden recordings)
3. **What it does today:** Dispatches hundreds of typed RPC methods (workspaces, terminals, files, git, browser, agents, bots, automations, pairing, settings, orchestration, UI state) to runtime services.
4. **Rust replacement:** Static `match` / generated dispatch table in `orca-rpc::dispatch` mapping method strings to async Rust handlers returning `Result<T, RpcError>`.
5. **How:**
   1. Generate the method catalog list from existing `verify:rpc-params-catalog` JSON output so no method is missed.
   2. Implement handlers incrementally per subsystem (Phase 1 covers core/workspaces/terminals/git/files/settings; Phase 4 adds browser/agents/bots/integrations).
   3. Keep error codes, optional fields, and `client_state` / `ui_state` schemas byte-compatible with `mobile/` and `src/cli`.
   4. Add golden wire-trace replay tests captured from Electron Orca + mobile.
6. **Expected RAM and CPU effect:** Eliminates Zod parsing + dynamic JS closure routing per RPC call. **Estimate:** ~1–2 MiB static dispatch table; 5–10× lower CPU per RPC call.
7. **Performance risk & regression prevention:** Large JSON payloads (file lists, git diffs, session lists) stalling allocator. Stream large payloads or cap via pagination; benchmark `worktrees.list` and `git.status` RPC round-trip (target: < 5 ms local).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Guarantee `mobile/` Expo app works with zero code changes against `orca-rpc`.
9. **Size & dependencies:** XL | Deps: T02, T16.

#### T18. Port binary channels, mobile E2EE, pairing, and cloud relays

1. **ID & Title:** T18 — Port binary channels, mobile E2EE, pairing, and cloud relays
2. **Current Orca code:** `src/main/runtime/mobile-desktop-relay` (6,957 lines), `src/main/runtime/mobile-cloud-relay` (6,866 lines), `src/main/runtime/push` (4,943 lines), `src/main/runtime/rpc/server/runtime-binary-channels.ts`, `src/main/runtime/rpc/server/pairing/`, `src/shared/mobile-bridge` (12 lines), `cloud/packages/relay-contract` (1,228 lines), `cloud/packages/push-contract` (322 lines)
3. **What it does today:** Handles QR pairing offers, ticket exchange, NaCl (`tweetnacl`) E2EE framing over `cloud/apps/relay`, delegated mobile devices, binary terminal/browser streams, and push notification triggers.
4. **Rust replacement:** `crypto_box` / `xsalsa20poly1305` (exact `tweetnacl` wire compatibility), `qrcode` crate (SVG/matrix generation), `tokio-tungstenite` outbound relay client.
5. **How:**
   1. Verify `crypto_box` / nonce / framing byte-for-byte against `mobile/src/transport/encryption/` test vectors.
   2. Port pairing offer minting (Relay invite before device-registry write), ticket exchange, and key rotation.
   3. Port binary channel multiplexer (terminal stream frames, file chunks, browser screencast frames).
   4. Port relay reconnect/backoff director and push webhook dispatch to `cloud/apps/push`.
6. **Expected RAM and CPU effect:** **Estimate:** ~1–3 MiB idle RAM; native crypto eliminates JS `tweetnacl` CPU spikes during high-throughput terminal streaming to mobile.
7. **Performance risk & regression prevention:** Crypto nonce or framing mismatch breaks mobile pairing. Test end-to-end with real `mobile/` test vectors and simulate 200 ms relay latency + disconnect/reconnect.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Critical for mobile parity and paired desktop-to-desktop relay. Keep `cloud/` apps completely unchanged.
9. **Size & dependencies:** L | Deps: T16, T17.

#### T19. Remove `src/preload` and `src/main/ipc` Electron shim

1. **ID & Title:** T19 — Remove `src/preload` and `src/main/ipc` Electron shim
2. **Current Orca code:** `src/preload` (24,418 lines, 272 files), `src/main/ipc` (114,257 lines, 962 files)
3. **What it does today:** Exposes `window.api` via Electron `contextBridge`/`ipcRenderer` and routes it to `ipcMain` handlers.
4. **Rust replacement:** Direct in-process `AppServices` trait handles inside the GPUI app (and `orca-rpc` client when talking to a remote `orcad` or detached daemon).
5. **How:**
   1. Track IPC channel coverage as each GPUI view lands.
   2. Do not invent a fake local IPC hop inside the desktop app — call Rust services directly via async `tokio` handles.
   3. Delete `src/preload` and `src/main/ipc` only at Phase 5 cutover once parity passes.
6. **Expected RAM and CPU effect:** Eliminates Electron structured-clone serialization between main and renderer on every UI call. **Estimate:** saves ~15–30 MiB RAM and removes 100% of IPC latency for local UI calls.
7. **Performance risk & regression prevention:** Calling blocking backend work directly from GPUI event handlers freezes frames. Enforce async handles returning `Task<Result<T>>` with frame-budget asserts in debug builds.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Remote hosts still go through `orca-rpc` over SSH/relay behind the same service trait.
9. **Size & dependencies:** S (deletion/audit at cutover) | Deps: T73–T79, T82.

### E. Git, Worktrees & Source Control

#### T20. Port `git` CLI runner with admission control and WSL/SSH routing

1. **ID & Title:** T20 — Port `git` CLI runner with admission control and WSL/SSH routing
2. **Current Orca code:** `src/main/git/command-runner` (7,759 lines, 64 files), `docs/agents-md-refs/git-workflow.md` (31 lines), `src/shared/git` (12,944 lines)
3. **What it does today:** Executes the user's `git` binary (floor: Git 2.25) with `GIT_OPTIONAL_LOCKS=0`, concurrency admission tiers, 10 MiB buffer bounds, streaming stdout, termination barriers, and WSL/SSH routing.
4. **Rust replacement:** `orca-git::runner` built on `orca-core::ProcessHost` (T05). Uses `tokio::sync::Semaphore` per admission tier (`interactive`, `status`, `checkout`, `background`).
5. **How:**
   1. Preserve `GIT_OPTIONAL_LOCKS=0` default for reads, `DEFAULT_GIT_MAX_BUFFER` (10 MiB), `allowTruncatedOutput`, and `maxStderrBuffer`.
   2. Preserve admission tiers, `canStart` / `beforeStart` rechecks, and `terminationBarrier` (waiting for full POSIX process group / Windows Job tree exit on writes).
   3. Enforce git-scan safety rules from `docs/agents-md-refs/git-workflow.md`: never fan out `ref × ls-tree -r`, always pass `--max-count` and bounded output.
   4. Route `wslDistro` calls through `buildWslExecArgs` (`--exec`, never `--`) unless `hostGit` is set.
6. **Expected RAM and CPU effect:** Streaming stdout directly into Rust parsers avoids V8 string overflow and UTF-16 doubling. **Estimate:** ~1–2 MiB idle RAM; cuts peak diff/log RSS by 50–70% vs Node.
7. **Performance risk & regression prevention:** Unbounded git fan-out stalls disk/CPU. Benchmark `bench:worktree-refresh-churn` equivalent against a 50k-file repo (target: ≤ Electron baseline CPU and zero stuck lock files).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Treat Git 2.25 as floor on native, WSL, and SSH hosts. Folder workspaces bypass git commands cleanly.
9. **Size & dependencies:** M | Deps: T05.

#### T21. Add `gix` fast read path for status, refs, and log metadata

1. **ID & Title:** T21 — Add `gix` fast read path for status, refs, and log metadata
2. **Current Orca code:** `src/main/git/refs` (5,058 lines, 32 files), `src/main/git/repositories` (1,712 lines), `src/main/git/objects` (278 lines), `src/main/git/remotes` (3,662 lines)
3. **What it does today:** Forks `git` CLI processes for every ref list, HEAD read, repo discovery, remote lookup, and status refresh.
4. **Rust replacement:** `gix` (gitoxide) for safe local read-only operations (discover repo, resolve HEAD, list refs/branches, read config/remotes, commit graph headers), with automatic fallback to `orca-git::runner` (T20) for unsupported config, SSH/WSL hosts, or worktree extensions.
5. **How:**
   1. Start with read-only metadata: `discover`, `head`, `refs`, `remotes`, `config`, `rev-parse`.
   2. Keep all write operations (commit, checkout, rebase, push, pull, merge, stash, worktree add/remove) on `git` CLI (T20) to match user hooks, signing, LFS, and Git 2.25 behavior.
   3. Benchmark `gix` status vs `git status --porcelain=v2 -z` on large monorepos; enable `gix` status only where it equals or beats `git` CLI (and respects fsmonitor/untracked-cache).
6. **Expected RAM and CPU effect:** Eliminates hundreds of short-lived `git` process forks per minute. **Estimate:** cuts background refresh CPU by **30–60%** and Windows CreateProcess overhead dramatically; ~2–5 MiB mapped pack index cache (evictable).
7. **Performance risk & regression prevention:** `gix` ignoring a user git config (e.g., `core.fsmonitor`, `includeIf`, LFS, partial clone) gives wrong status or slow scan. Fallback to `git` CLI whenever unsupported repo extensions exist; verify parity on test repo suite.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Local native repos only; WSL and SSH remotes always use T20 on the host side (no `gix` over network FS).
9. **Size & dependencies:** L | Deps: T20.

#### T22. Port worktree lifecycle and CoW clone helper

1. **ID & Title:** T22 — Port worktree lifecycle and CoW clone helper
2. **Current Orca code:** `src/main/git/worktrees` (12,782 lines, 79 files), `native/worktree-cow-clone/main.c` (1,454 lines), `src/main/ipc/worktrees` (18,056 lines, 122 files)
3. **What it does today:** Creates, lists, stats, locks, prunes, and deletes git worktrees, including APFS/reflink CoW cloning of ignored build dirs (`node_modules`, `.venv`, etc.) via `native/worktree-cow-clone`.
4. **Rust replacement:** `orca-git::worktrees` invoking `git` CLI (T20) + reusing `native/worktree-cow-clone` (compiled via `cc` crate or invoked as helper binary).
5. **How:**
   1. Port worktree creation pipeline (branch check, checkout admission budget, setup script launch, CoW clone of configured paths).
   2. Port deletion with owned concurrency bounds and background `stat` worker replacement (`spawn_blocking`).
   3. Reuse `native/worktree-cow-clone/main.c` unchanged to preserve tested APFS `clonefile` / Linux `FICLONE` / safety logic.
   4. Port worktree refresh coalescing and sparse checkout helpers.
6. **Expected RAM and CPU effect:** Removes `worktree-stat-worker-entry` and `worktree-catalog-worker-entry` Node threads. **Estimate:** ~1–2 MiB RAM; fast CoW creation identical to current C helper.
7. **Performance risk & regression prevention:** Deleting a worktree while git index lock or watcher is active. Keep `terminationBarrier` and watcher unsubscribe before delete; benchmark create/switch/delete cycle (target: ≤ current Electron baseline).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Folder workspaces never call worktree APIs. CoW clone gracefully falls back when filesystem lacks reflink.
9. **Size & dependencies:** L | Deps: T20, T21.

#### T23. Port source-control mutations and unified diff engine

1. **ID & Title:** T23 — Port source-control mutations and unified diff engine
2. **Current Orca code:** `src/main/git/source-control` (10,335 lines, 77 files), `src/main/source-control` (3,189 lines, 32 files), `src/shared/source-control` (13,698 lines), `src/main/workspace-hooks` (2,383 lines)
3. **What it does today:** Stages/unstages files and hunks, commits, amends, pushes, pulls, fetches, rebases, resolves conflicts, stashes, and streams unified diffs.
4. **Rust replacement:** `orca-git::source_control` over T20 (`git` CLI) + `similar` crate for in-memory intra-line/word diff highlighting.
5. **How:**
   1. Port status parsing (`--porcelain=v2 -z`), diff parsing (streaming byte parser, no full-file regex), and hunk patch construction.
   2. Port commit/push/pull/stash/revert/cherry-pick/conflict flows preserving exit-code and error classification.
   3. Stream large diffs with line/byte caps and lazy hunk expansion.
   4. Port `workspace-hooks` (2,383 lines) pre/post hooks cleanly.
6. **Expected RAM and CPU effect:** Streaming Rust diff parser eliminates large JS string/array allocations. **Estimate:** 5k-line diff uses < 2 MiB transient memory vs 20–50 MiB in JS.
7. **Performance risk & regression prevention:** Word-level diff quadratic blowup on minified files. Skip intra-line diff for lines > 1,000 chars or binary/minified blobs; benchmark 5k-line diff parse + word diff (target: ≤ 30 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Works on local, SSH (`orcad`), and WSL hosts. Respects user GPG/SSH commit signing.
9. **Size & dependencies:** L | Deps: T20, T21.

#### T24. Port multi-provider git hosts (GitHub, GitLab, Azure DevOps, Bitbucket, Gitea)

1. **ID & Title:** T24 — Port multi-provider git hosts
2. **Current Orca code:** `src/main/github` (32,857 lines, 224 files), `src/main/gitlab` (5,835 lines, 45 files), `src/main/azure-devops` (1,494 lines), `src/main/bitbucket` (1,389 lines), `src/main/gitea` (1,273 lines), `src/shared/github` (4,293 lines), `src/shared/work-items` (1,425 lines), `src/shared/gitlab` (505 lines), `src/shared/bitbucket` (48 lines)
3. **What it does today:** Fetches PRs/MRs, issues, checks, reviews, diffs, comments, and projects via `gh`/`glab` CLIs and REST/GraphQL APIs, respecting provider-agnostic concepts and `gh` rate limits.
4. **Rust replacement:** `orca-integrations::git_hosts` using `reqwest` (`rustls-tls`) + `orca-core::ProcessHost` for `gh`/`glab` CLI auth/batching + `orca-db` cache (T08).
5. **How:**
   1. Define provider-agnostic `GitHostProvider` trait (no GitHub-only naming for generic review concepts per `docs/agents-md-refs/git-workflow.md`).
   2. Implement GitHub (batch GraphQL queries to protect `gh` API rate limits, PR checks rerun-failed-jobs, issue creation).
   3. Implement GitLab (REST/GraphQL, MR workflows).
   4. Implement Azure DevOps, Bitbucket, and Gitea adapters behind explicit provider checks.
6. **Expected RAM and CPU effect:** **Estimate:** ~2–4 MiB RAM with disk-backed cache vs large in-memory Octokit/JSON trees.
7. **Performance risk & regression prevention:** Rate-limit exhaustion from polling storms. Enforce ETag/If-None-Match caching, request coalescing, and exponential backoff; benchmark cache hit latency (< 2 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same `gh`/token lookup rules on mac/linux/windows. Credentials stored via T63.
9. **Size & dependencies:** XL | Deps: T02, T05, T08, T63.

### F. Filesystem, Watching, Search & Ports

#### T25. Integrate `native/orca-sidecar` watcher engine in-process

1. **ID & Title:** T25 — Integrate `native/orca-sidecar` watcher engine in-process
2. **Current Orca code:** `native/orca-sidecar` (8,979 lines, 12 files; `src/` 11 files, 8,450 lines), `src/main/ipc/filesystem` (15,157 lines, 130 files — watcher-process subset), `src/shared/file-watch` (186 lines)
3. **What it does today:** Standalone Rust watcher sidecar (`FSEvents` + `SeenCreatedCache` on macOS, direct `inotify` + `eventfd` on Linux, `ReadDirectoryChangesW` on Windows) with shallow `.git` allowlists, 50 ms coalescing, overflow recovery, and delivery health canary.
4. **Rust replacement:** Convert `native/orca-sidecar` into a library crate (`lib.rs`) + thin binary wrapper (still usable by SSH relay if needed). Embed it directly inside `orca-fs` — zero extra sidecar process or JSON pipe!
5. **How:**
   1. Split `native/orca-sidecar/src/main.rs` into `lib.rs` exposing an async `tokio::sync::mpsc` event stream.
   2. Keep `SeenCreatedCache`, `filter.rs` shallow `.git` mode (no `stat()` on excluded/TCC dirs), 50 ms coalescing, overflow draining, and `canary.rs` health check unchanged.
   3. Remove `@parcel/watcher` npm dep and `parcel-watcher-process-entry`.
6. **Expected RAM and CPU effect:** Eliminates `@parcel/watcher` C++ addon + separate Node watcher supervisor process. **Estimate:** **2–5 MiB** total RAM (saves ~20–35 MiB vs Node + sidecar IPC).
7. **Performance risk & regression prevention:** OS watcher stall or Linux `max_user_watches` exhaustion. Keep canary restart logic and overflow-to-rescan path; benchmark burst of 10k file edits (target: single coalesced batch, < 5% single-core CPU).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** macOS avoids TCC prompts on excluded dirs. Linux uses direct `inotify`. Windows releases directory handles cleanly on unsubscribe.
9. **Size & dependencies:** M | Deps: T01, T02.

#### T26. Port workspace filesystem operations, previews, and archives

1. **ID & Title:** T26 — Port workspace filesystem operations, previews, and archives
2. **Current Orca code:** `src/main/filesystem` (4,889 lines, 46 files), `src/main/ipc/filesystem` (15,157 lines, 130 files), `src/main/archive` (97 lines), `src/main/runtime/files` (4,791 lines), `src/shared/file-preview` (2,324 lines), `src/shared/file-access` (1,449 lines), `src/shared/file-listing` (704 lines), `src/shared/file-content` (653 lines), `src/shared/file-links` (594 lines), `src/shared/file-write` (511 lines), `src/shared/filesystem` (259 lines), `src/shared/file-import` (241 lines), `src/shared/source-scan` (234 lines), `src/shared/host-copy` (157 lines), `src/shared/file-names` (43 lines), `src/shared/archives` (43 lines)
3. **What it does today:** Lists directories, reads/writes files with encoding detection (`chardet`), guards path traversal/symlinks, extracts archives (`tar`, `fflate`), and serves file previews.
4. **Rust replacement:** `orca-fs` using `tokio::fs`, `ignore` (gitignore-aware walking), `encoding_rs` + `chardetng`, `tar` + `flate2` + `zip`, `mime_guess`.
5. **How:**
   1. Port strict path-boundary checks (reject traversal outside allowed workspace root, handle symlink canonicalization).
   2. Port binary/encoding detection and atomic write (`temp` + `fsync` + `rename`).
   3. Port archive unpacker with zip-slip protection and size caps.
   4. Route remote workspace reads/writes through `orca-ssh` (T33) / `orcad` (T31).
6. **Expected RAM and CPU effect:** **Estimate:** ~1–2 MiB idle RAM; native streaming read/write avoids Node Buffer copies.
7. **Performance risk & regression prevention:** Unbounded directory listing on `node_modules`. Enforce pagination, ignore filters, and max entries; benchmark listing 10k-file dir (target: ≤ 25 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserve Windows case-insensitivity and UNC/WSL path handling.
9. **Size & dependencies:** M | Deps: T02, T05, T25.

#### T27. Port ripgrep search integration

1. **ID & Title:** T27 — Port ripgrep search integration
2. **Current Orca code:** `src/main/ripgrep` (478 lines, 6 files), `config/bundled-ripgrep-resources.cjs`, `src/shared/quick-open` (1,110 lines), `src/shared/file-search` (685 lines), `src/shared/ripgrep` (612 lines), `src/shared/text-search` (138 lines)
3. **What it does today:** Runs bundled `rg` binary across local, WSL, and SSH hosts for fast workspace text and file search.
4. **Rust replacement:** Keep bundled `rg` binary (or link `ripgrep`'s `grep-searcher` + `ignore` crates directly for zero-fork local search; keep `rg` CLI for WSL/SSH per `docs/agents-md-refs/cross-platform-support.md`).
5. **How:**
   1. Stream `rg --json` output with cancellation token (`AbortSignal` equivalent) and result count cap.
   2. Keep bundled `rg` discovery for mac/linux/windows/WSL/SSH remotes. Do not add git/readdir fallbacks locally.
   3. Add fuzzy filename index (`nucleo` crate) for instant command-palette / quick-open.
6. **Expected RAM and CPU effect:** **Estimate:** ~2–5 MiB during active search, 0 MiB idle (no persistent index daemon).
7. **Performance risk & regression prevention:** Huge single-line minified matches stalling UI. Truncate match preview lines at 500 chars and cap total matches; benchmark search in Orca repo (target: ≤ 100 ms cold, ≤ 40 ms warm).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Identical behavior on mac/linux/windows, WSL, and SSH hosts.
9. **Size & dependencies:** S | Deps: T05, T26.

#### T28. Port local/remote port scanning and forwarding

1. **ID & Title:** T28 — Port local/remote port scanning and forwarding
2. **Current Orca code:** `src/main/ports` (6,251 lines, 44 files), `src/main/network` (3,335 lines), `native/socket-owner-macos/main.swift` (105 lines), `src/cli/workspace-ports` (237 lines), `src/shared/network` (2,132 lines)
3. **What it does today:** Discovers listening TCP ports owned by workspace processes (remember: moving this to a Bun helper raised RAM by **5 MB** and was dropped), manages proxy/network settings, and tracks port forwards.
4. **Rust replacement:** In-process `orca-fs::ports` using native OS APIs (macOS: `proc_pidinfo`/`libproc` replacing `native/socket-owner-macos`; Linux: `/proc/net/tcp{,6}` + `/proc/*/fd`; Windows: `GetExtendedTcpTable` via `windows-sys`) on a low-priority `spawn_blocking` task.
5. **How:**
   1. Poll only when workspace view is active and debounce on process spawn/exit.
   2. Map listening PIDs to workspace process trees without shelling out to `lsof`/`ss`/`netstat`.
   3. Port proxy settings (`http_proxy`, PAC/system proxy lookup) into shared `reqwest` client builder.
6. **Expected RAM and CPU effect:** Zero helper process! Reverses the rejected +5 MB Bun helper. **Estimate:** < 0.5 MiB RAM, < 0.1% CPU.
7. **Performance risk & regression prevention:** Scanning thousands of `/proc/*/fd` entries every second. Run on throttled interval (≥ 2 s when visible, paused when hidden/minimized); benchmark scan time (target: ≤ 5 ms macOS/Linux/Windows).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Remote/WSL hosts run the same scanner inside `orcad` / `wsl-guest`.
9. **Size & dependencies:** M | Deps: T05.

### G. Workspaces, Projects, SSH, WSL & Remote Hosts

#### T29. Port workspace, folder-workspace, and session-graph domain model

1. **ID & Title:** T29 — Port workspace, folder-workspace, and session-graph domain model
2. **Current Orca code:** `src/main/workspaces` (27,044 lines, 190 files), `src/main/runtime/workspaces` (30,636 lines, 207 files), `src/main/runtime/session-tabs` (16,827 lines), `src/main/runtime/session-lifecycle` (10,393 lines), `src/main/runtime/session-graph` (5,396 lines), `src/main/runtime/repositories` (4,440 lines), `src/main/runtime/workspace-layout` (4,325 lines), `src/main/runtime/sidebar-inputs` (4,540 lines), `src/shared/workspace` (1,712 lines), `src/shared/workspace-setup` (2,414 lines), `src/shared/workspace-attachments` (1,585 lines), `src/shared/folder-workspaces` (1,118 lines), `src/shared/repository` (969 lines), `src/shared/sidebar-feed-client` (216 lines), `src/shared/sidebar-list` (11,575 lines)
3. **What it does today:** Manages workspace lifecycle (git worktrees and plain folder workspaces), session tabs, split layouts, lineage graphs, sidebar input feeds, and ephemeral VMs (`src/main/ephemeral-vm`, 2,144 lines).
4. **Rust replacement:** `orca-core::workspace` state machine with immutable snapshots / per-ID change deltas (`tokio::sync::watch` + `broadcast`) feeding both GPUI and `orca-rpc`.
5. **How:**
   1. Model `Workspace` as enum/tagged struct supporting `GitWorktree`, `FolderWorkspace`, `RemoteWorkspace`, and `EphemeralVm`.
   2. Port per-ID dirty tracking so updating one workspace row never recomputes the whole map (matching `src/renderer/src/store/AGENTS.md` discipline).
   3. Port `session-tabs` and `workspace-layout` mutations atomically with persistence (T08).
   4. Port workspace creation/cleanup/archive flows and space-analysis scanner (`spawn_blocking`).
6. **Expected RAM and CPU effect:** Replaces duplicated main + renderer Zustand workspace maps (~40–80 MiB combined in Electron). **Estimate:** **2–5 MiB** single source of truth in Rust.
7. **Performance risk & regression prevention:** O(N) full-map fan-out on status ticks. Emit fine-grained `(WorkspaceId, FieldMask)` deltas; benchmark 500 workspaces × 100 updates/s (target: < 1 ms total dispatch).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Never assume a workspace is a git worktree. Preserve host-qualified IDs everywhere.
9. **Size & dependencies:** XL | Deps: T02, T07, T08, T22.

#### T30. Port project groups, catalog, and space analysis

1. **ID & Title:** T30 — Port project groups, catalog, and space analysis
2. **Current Orca code:** `src/main/project-groups` (1,634 lines), `src/main/host-repo-catalog-snapshot` (158 lines), `src/main/workspaces/space-analysis/`, `src/main/runtime/hosts` (1,641 lines), `src/main/remote-layout-snapshot` (348 lines), `src/main/remote-policies` (300 lines), `src/shared/workspace-disk-space` (858 lines)
3. **What it does today:** Groups projects/repos in the sidebar, maintains host repo catalogs, computes workspace disk usage, and syncs remote layout/policy snapshots.
4. **Rust replacement:** `orca-core::projects` + `jwalk` parallel disk-usage walker replacing `workspace-space-scan-worker-entry`.
5. **How:**
   1. Port project group CRUD, ordering, icons, and collapse state.
   2. Port host catalog snapshot sync with versioned ETag/hash diffing.
   3. Port disk-usage scan using `jwalk` on `spawn_blocking` with cancel token and APFS/hardlink dedup (`dev`, `ino`).
   4. Port remote layout snapshot and team policy enforcement.
6. **Expected RAM and CPU effect:** Drops `workspace-space-scan-worker-entry` thread. **Estimate:** < 1 MiB idle RAM.
7. **Performance risk & regression prevention:** Disk scan saturating SSD I/O. Limit parallelism to 2–4 threads and yield on cancel; benchmark 100k-file workspace scan.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Handle Windows NTFS reparse points / WSL mounts without infinite loops.
9. **Size & dependencies:** M | Deps: T07, T26, T29.

#### T31. Build standalone Rust `orcad` daemon binary

1. **ID & Title:** T31 — Build standalone Rust `orcad` daemon binary
2. **Current Orca code:** `src/main/orcad` (21,411 lines, 176 files), `src/main/server` (270 lines), `src/main/backend` (4,981 lines), `src/main/backend-desktop` (1,473 lines), `src/main/core-desktop` (1,722 lines), `src/shared/backend` (2,132 lines)
3. **What it does today:** Headless server binary (`orcad`) that runs on local desktop, Linux/macOS/Windows servers, and SSH hosts, currently built as a Node or Bun AOT bundle.
4. **Rust replacement:** Single static/small Rust binary `orcad` linking `orca-rpc`, `orca-db`, `orca-daemon`, `orca-git`, `orca-fs`, `orca-agents`, `orca-chat`, `orca-bots`, `orca-integrations`. Zero Node/Bun runtime required.
5. **How:**
   1. Implement `instance-lock`, readiness stdout boundary (`serve-stdout-boundary.ts`), and pairing output JSON.
   2. Support headless serve mode (`orca serve`), local desktop-attached mode, and remote SSH host mode.
   3. Cross-compile release binaries for `darwin-{arm64,x64}`, `linux-{x64,arm64}` (glibc 2.31 + musl option), and `win32-{x64,arm64}`.
   4. Drop `build:orcad:bun`, `build:orcad:bun-aot`, `build:orcad-template`, and `orcad-local-serve-selection-entry`.
6. **Expected RAM and CPU effect:** Massive win for remote hosts and headless servers. Node/Bun `orcad` uses ~120–250 MiB idle. **Estimate:** Rust `orcad` idle ≤ **15–35 MiB** RSS and binary size ~12–25 MB (vs ~124 MB Mac helper / Node bundle).
7. **Performance risk & regression prevention:** Cold start regression or bloated binary. Measure `bench:daemon-coldstart` equivalent (target: RPC ready ≤ 150 ms) and check binary size in CI.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same binary runs locally, over SSH, and inside WSL. Keeps `mobile/` pairing identical.
9. **Size & dependencies:** XL | Deps: T06–T14, T16–T18, T20–T23, T25–T30.

#### T32. Port managed remote server lifecycle and artifact updates

1. **ID & Title:** T32 — Port managed remote server lifecycle and artifact updates
2. **Current Orca code:** `src/main/managed-server` (29,085 lines, 222 files: `install/`, `activation/`, `lifecycle/`, `host-state/`, `migration/`)
3. **What it does today:** Uploads, verifies, activates, monitors, rolls back, and updates `orcad` on remote SSH hosts and local managed slots.
4. **Rust replacement:** `orca-ssh::managed_server` managing single-binary upload (with zstd compression + SHA-256 verification), atomic slot swap, and live handover trigger (T13).
5. **How:**
   1. Simplify artifact slots drastically: one `orcad` binary instead of Node runtime + `node_modules` tarball + `orca-sidecar` + `orca-terminal-host`.
   2. Keep staged upload, hash verification, lock file, rollback-on-failed-health-check, and remote updater policy gates.
   3. Trigger Protocol v75 live handover so updating `orcad` keeps remote terminals alive.
6. **Expected RAM and CPU effect:** **Estimate:** < 1 MiB idle RAM; upload size drops by **~70–85%** (single ~15 MB compressed binary vs > 80 MB JS+Node+native payload).
7. **Performance risk & regression prevention:** Half-uploaded binary leaving remote host stuck. Atomic rename after SHA-256 verify + fallback to previous slot; test simulated disconnect mid-upload.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Supports Linux/macOS/Windows SSH targets and WSL distros.
9. **Size & dependencies:** L | Deps: T31, T33.

#### T33. Port SSH client (`russh`), SFTP, port forwarding, and remote exec

1. **ID & Title:** T33 — Port SSH client, SFTP, port forwarding, and remote exec
2. **Current Orca code:** `src/main/ssh` (27,138 lines, 203 files, excluding `legacy-relay` 5,326 lines), `src/main/provider-relay` (8,515 lines, 67 files), `src/main/runtime/window-ownership` (12,458 lines), `src/main/runtime/client` (4,373 lines), `src/shared/window-ownership` (4,461 lines), `src/renderer/src/ssh` (1,111 lines)
3. **What it does today:** Parses `~/.ssh/config`, connects via patched `ssh2` (1.17.0) or system OpenSSH, validates `known_hosts`, authenticates (agent/key/password/MFA), transfers files, forwards ports, and tunnels RPC + provider relays.
4. **Rust replacement:** `russh` + `russh-keys` + `russh-sftp` (pure Rust async SSH, zero OpenSSL dep with `rustls`/ring) with optional system `ssh` transport fallback for exotic `ProxyCommand`/FIDO2 configs.
5. **How:**
   1. Port `~/.ssh/config` parser (`Match`, `ProxyJump`, `IdentityFile`, `Include`).
   2. Port `known_hosts` verification and interactive host-key trust prompt (using security dialog surface).
   3. Port connection multiplexing, keepalive, reconnect backoff, SFTP transfer, and local/remote port forwarding.
   4. Port `provider-relay` framing and flow control (Protocol v63/v65/v68).
   5. Do **not** port `src/main/ssh/legacy-relay` (see Section 6).
6. **Expected RAM and CPU effect:** Replaces `ssh2` JS crypto/buffers (~15–30 MiB per busy SSH session). **Estimate:** **2–5 MiB** per SSH connection; faster SFTP/tunnel throughput.
7. **Performance risk & regression prevention:** Bulk-open freeze (`repro:live-remote-bulk-open-freeze`). Coalesce concurrent RPCs over one SSH channel, cap parallel SFTP ops, and enforce per-channel flow control; test under 150 ms simulated RTT + 50 concurrent opens.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Windows OpenSSH agent named pipe (`\\.\pipe\openssh-ssh-agent`), Unix `SSH_AUTH_SOCK`. Supports remote folder workspaces and git repos.
9. **Size & dependencies:** XL | Deps: T02, T05, T16, T63.

#### T34. Port WSL host integration and Rust `wsl-guest` binary

1. **ID & Title:** T34 — Port WSL host integration and Rust `wsl-guest` binary
2. **Current Orca code:** `src/main/wsl` (25,679 lines, 224 files), `src/wsl-guest` (7,345 lines, 53 files), `src/main/ipc/wsl` (3,093 lines), `src/wsl-guest/agent-hooks` (2,901 lines), `src/wsl-guest/transport` (2,774 lines), `src/wsl-guest/commands` (645 lines), `src/wsl-guest/plugins` (833 lines), `config/scripts/remote-host-build` (81 lines)
3. **What it does today:** Discovers WSL distros, runs commands via `wsl.exe --exec`, manages WSL `orcad` lifecycle, forwards browser networking, and relays agent hooks from Linux guests to Windows host.
4. **Rust replacement:** `orca-wsl` (Windows host side) + tiny static Linux Rust binary `orca-wsl-guest` (replacing Node `src/wsl-guest` scripts).
5. **How:**
   1. Enforce `buildWslExecArgs` rule: always `--exec` (never `--`, which expands `$name`). Fence stdout when capturing interactive login shells (`buildWslCapturedLoginShellCommand`).
   2. Port `wsl-agent-hook-relay`, `wsl-browser-network-relay`, and plugin/command guest bridges into `orca-wsl-guest`.
   3. Port WSL distro start/stop detection, UNC/POSIX path conversion, and WSL transcript FS reads.
   4. Replace `wsl-transcript-fs-process-entry` with direct `orca-wsl-guest` RPC stream.
6. **Expected RAM and CPU effect:** Eliminates Node runtime inside every active WSL distro for guest relays (~40–80 MiB per distro). **Estimate:** `orca-wsl-guest` idle **2–4 MiB** RSS.
7. **Performance risk & regression prevention:** Slow hook relay reattach or git shell calls. Run `bench:wsl-hook-relay-reattach` and `bench:wsl-git-shell` equivalents (target: ≤ Electron baseline latency).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Windows-only host feature; compiles cleanly as no-op stub on macOS/Linux. Supports WSL folder workspaces and git repos.
9. **Size & dependencies:** L | Deps: T05, T20, T31.

### H. Browser Pane & Agent Browser Automation

#### T35. Build user-visible embedded browser pane with `wry`

1. **ID & Title:** T35 — Build user-visible embedded browser pane with `wry`
2. **Current Orca code:** `src/main/browser/guest-lifecycle` (16,449 lines, 113 files), `src/main/browser/backends` (1,152 lines), `src/main/browser/routing` (5,416 lines), `src/main/browser/client-hosts` (5,328 lines), `src/main/browser/client-pages` (5,151 lines), `src/main/runtime/browser` (13,929 lines), `src/main/runtime/browser-host` (7,059 lines), `src/shared/browser` (10,294 lines)
3. **What it does today:** Embeds Chromium guest views (`WebContentsView` / offscreen `BrowserWindow`), manages tab lifecycle, idle freeing, navigation routing, and multi-client mirroring.
4. **Rust replacement:** `wry` child webview mounted over GPUI pane bounds (WKWebView macOS, WebKitGTK Linux, WebView2 Windows). Zero Chromium bundled inside Orca.
5. **How:**
   1. Create a `BrowserPaneController` syncing GPUI layout rects (position, size, visibility, DPR, clip/hide when modal or tab inactive) to native `wry` child window handles.
   2. Implement tab create/switch/hibernate/close: destroy or detach hidden background webviews after idle timeout to reclaim OS webview memory.
   3. Bridge navigation events, title, favicon, load progress, zoom, find-in-page, and DevTools toggle via `wry` callbacks and IPC handler.
   4. Handle z-order carefully: hide/screenshot-substitute `wry` surface whenever a GPUI popover/dialog/command palette opens above it (native OS child views paint over GPUI surfaces).
6. **Expected RAM and CPU effect:** **Estimate:** **0 MiB** inside Orca when no browser pane is open. When 1 tab is open, uses OS WebView helper (~40–80 MiB shared system framework vs ~220+ MiB bundled Chromium GPU+renderer overhead).
7. **Performance risk & regression prevention:** Child-view z-order flicker, resize lag, or focus traps when splitting panes. Benchmark resize sync at 60/120 fps and verify modal overlays never render underneath the webview.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** WKWebView (macOS), WebKitGTK 4.1 (Linux — document distro package dep), WebView2 (Windows — Evergreen runtime check). Remote/mobile mirroring streams screencast frames from T36/T37.
9. **Size & dependencies:** XL | Deps: T02, T73.

#### T36. Build `chromiumoxide` CDP client and Lightpanda default engine

1. **ID & Title:** T36 — Build `chromiumoxide` CDP client and Lightpanda default engine
2. **Current Orca code:** `src/main/browser/cdp` (12,876 lines, 86 files), `src/main/browser/agent-browser` (7,784 lines, 62 files), `src/main/browser/desktop-browser-bridge` (1,101 lines)
3. **What it does today:** Drives agent browser automation via `webContents.debugger` and the external `agent-browser` (0.45.0) npm package, plus `playwright-core`.
4. **Rust replacement:** `chromiumoxide` (async Tokio CDP client) connected by default to a managed **Lightpanda** subprocess (`lightpanda serve` over loopback CDP WebSocket). Stops automatically after **60–120 s** idle.
5. **How:**
   1. Wrap `chromiumoxide` behind an `AgentBrowserEngine` trait matching existing `AgentBrowserBridge` operations (`navigate`, `click`, `dblclick`, `hover`, `fill`, `type`, `select`, `snapshot`/AX tree, `eval`, `console`, `network`, `cookies`, `viewport`, `intercept`, `har`).
   2. Enforce caller permission & path safety (`assertAgentBrowserPassthroughStaysOnPage`, `isTeamBrowserAgentCookieAccessBlocked`, caller path resolution).
   3. Start Lightpanda lazily on first agent browser command; track last command timestamp and send graceful stop after configurable idle timeout (default **90 s**, range **60–120 s**).
   4. Do **not** spawn Lightpanda at app startup.
6. **Expected RAM and CPU effect:** **0 MiB** at app idle. **Estimate:** Lightpanda uses **~25–60 MiB** when active (vs ~250–400 MiB full Chromium), returning to **0 MiB** after 60–120 s idle.
7. **Performance risk & regression prevention:** Lightpanda lacks screenshots and may fail on complex SPAs/WebGL/Shadow DOM. Build automatic error/capability classifier that promotes only that session/request to `chrome-headless-shell` (T37). Benchmark click/snapshot round-trip (target: ≤ 50 ms on local page).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Package or auto-download platform Lightpanda binary (check Windows availability; fall back to T37 if unavailable on a platform). Works in headless `orcad` too.
9. **Size & dependencies:** XL | Deps: T02, T05, T17.

#### T37. Add on-demand `chrome-headless-shell` fallback and idle reaper

1. **ID & Title:** T37 — Add on-demand `chrome-headless-shell` fallback and idle reaper
2. **Current Orca code:** `src/main/browser/cdp/commands/cdp-screenshot-stitch-worker-entry.ts` (part of `src/main/browser/cdp` 12,876 lines), `src/main/orcad/browser-providers` (part of `src/main/orcad` 21,411 lines)
3. **What it does today:** Captures tiled screenshots, renders PDFs, and automates full-fidelity pages using Electron's embedded Chromium.
4. **Rust replacement:** On-demand **`chrome-headless-shell`** managed by `orca-browser::headless_fallback`, driven by the same `chromiumoxide` client (T36). Stops after **60–120 s** idle.
5. **How:**
   1. Resolve system Chrome/Chromium/Edge or download version-pinned `chrome-headless-shell` on first need (do not bloat the default installer if avoidable; expose clear UI progress).
   2. Trigger fallback automatically when: (a) caller requests a screenshot / PDF / visual capture, (b) Lightpanda returns an unsupported CDP method / crash / known failure, or (c) platform lacks Lightpanda.
   3. Port tiled screenshot stitching directly in Rust using `image` crate (replaces `cdp-screenshot-stitch-worker-entry` Node worker).
   4. Attach the same idle reaper (default **90 s**, clamped **60–120 s**) + kill-on-app-exit Job/process group.
6. **Expected RAM and CPU effect:** **0 MiB** at app idle and during normal Lightpanda-only browsing. **Estimate:** ~120–200 MiB transiently while capturing screenshots/fallback, strictly reclaimed after 60–120 s idle.
7. **Performance risk & regression prevention:** Orphaned headless Chrome zombie processes leaking RAM. Bind child to Job Object (Windows) / `PR_SET_PDEATHSIG` + parent watchdog (Linux/macOS) and test forced `SIGKILL` of parent.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Works on mac/linux/windows and headless `orcad` servers. Remote mobile gets JPEG/PNG screenshots streamed over binary channel (T18).
9. **Size & dependencies:** L | Deps: T05, T36.

#### T38. Port browser cookies, sessions, network, site settings, WebAuthn, and downloads

1. **ID & Title:** T38 — Port browser cookies, sessions, network, site settings, WebAuthn, and downloads
2. **Current Orca code:** `src/main/browser/cookies` (11,752 lines, 93 files), `src/main/browser/network` (8,439 lines), `src/main/browser/sessions` (3,261 lines), `src/main/browser/site-settings` (1,336 lines), `src/main/browser/import` (1,173 lines), `src/main/browser/identity` (1,155 lines), `src/main/browser/webauthn` (878 lines), `src/main/browser/downloads` (487 lines), `src/main/browser/certificate-trust` (470 lines), `src/main/browser-passwords` (2,569 lines)
3. **What it does today:** Manages isolated browser profiles, cookie import/export/delete, network interception/tunnels, permissions, downloads, certificate overrides, WebAuthn prompts, and password vault.
4. **Rust replacement:** `orca-browser::profiles` backed by `orca-db` (T06) + `wry` data directories + CDP cookie/network APIs (T36) + `keyring` (T63).
5. **How:**
   1. Map profile partitions to isolated OS WebView data dirs (WKWebsiteDataStore non-persistent/custom, WebKitGTK WebsiteDataManager, WebView2 user data folder).
   2. Port filtered `deleteCookieByName` invariant (never wipe entire cookie jar!).
   3. Port browser history/cookie/password import using T09 foreign SQLite readers + T63 decryption.
   4. Port certificate override security confirmation and download manager (`reqwest` / webview delegate with safe filename sanitization).
   5. Document `wry` limitations (e.g., per-request HAR/intercept works in T36/T37 CDP engines, partial in `wry`).
6. **Expected RAM and CPU effect:** **Estimate:** ~2–4 MiB RAM for metadata/stores; eliminates Chromium `session` object duplication.
7. **Performance risk & regression prevention:** Cookie import blocking UI. Run on `spawn_blocking` and cap rows per batch; test 10k-cookie import (target: ≤ 200 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Windows DPAPI (`src/main/windows-dpapi`) needed for Chrome Local State AES key decryption. Linux Secret Service for Chrome Safe Storage.
9. **Size & dependencies:** L | Deps: T09, T35, T36, T63.

#### T39. Port element grab, document preview, link preview, and dictation bridge

1. **ID & Title:** T39 — Port element grab, document preview, link preview, and dictation bridge
2. **Current Orca code:** `src/main/browser/element-grab` (4,474 lines, 38 files), `src/main/browser/document-preview` (1,906 lines), `src/main/link-preview` (1,075 lines), `src/main/browser/dictation` (92 lines), `src/main/lib/html-to-pdf.ts`, `src/shared/document-preview` (828 lines)
3. **What it does today:** Injects an inspector script for grabbing DOM elements/CSS into agent chat, previews PDF/Markdown/HTML/images, fetches OpenGraph link cards, and exports HTML to PDF.
4. **Rust replacement:** Lightweight JS injection script inside `wry` (T35) for element-grab; pure Rust `scraper` + `reqwest` for link previews (SSRF-guarded); `pdfium-render` or `wry` PDF viewer for PDFs; `chrome-headless-shell` `Page.printToPDF` (T37) for HTML-to-PDF.
5. **How:**
   1. Keep element-grab JS payload minimal and inject only when grab mode is active.
   2. Port SSRF-safe OpenGraph fetcher (reject loopback/private IPs unless explicitly local workspace preview, enforce 2 MB cap and 5 s timeout).
   3. Port document preview via `wry` custom protocol or native GPUI image/text viewers (`image` crate handles PNG/JPEG/WebP/GIF/TIFF; add `libheif` optional feature if HEIC needed).
6. **Expected RAM and CPU effect:** Eliminates bundled `pdfjs-dist` JS/WASM overhead (~15–30 MiB when viewing PDFs). **Estimate:** ~1–2 MiB idle RAM.
7. **Performance risk & regression prevention:** Link-preview fetches hanging UI or opening SSRF holes. Run async with strict IP filter and timeout; target < 50 ms cache hit.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same across mac/linux/windows.
9. **Size & dependencies:** M | Deps: T35, T37.

#### T40. Build browser pane GPUI chrome

1. **ID & Title:** T40 — Build browser pane GPUI chrome
2. **Current Orca code:** `src/renderer/src/components/browser-pane` (59,432 lines, 457 files), `src/renderer/src/lib/browser` (6,295 lines), `src/renderer/src/components/link-actions` (518 lines)
3. **What it does today:** Renders browser address bar, back/forward/reload, tabs, profile switcher, device viewport presets, grab button, download indicator, certificate warning banner, and security surface.
4. **Rust replacement:** GPUI `BrowserPaneView` hosting the `wry` child view (T35) with thin monochrome chrome matching `docs/STYLEGUIDE.md`.
5. **How:**
   1. Implement URL/omnibox input, history autocomplete, navigation controls, and tab strip.
   2. Implement viewport/mobile-preset selector, profile switcher, download popover, and `SecuritySurface`-style cert override card.
   3. Wire element-grab toggle directly into native chat composer attachment state.
   4. Show clear state when agent is driving Lightpanda/`chrome-headless-shell` vs user `wry` tab.
6. **Expected RAM and CPU effect:** **Estimate:** < 2 MiB GPUI state/layout.
7. **Performance risk & regression prevention:** Janky layout when dragging split dividers beside `wry`. Throttle native bounds updates to display refresh (vsync) and debounce expensive geometry sync.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Mac traffic-light inset safety when pane is top-left; `Cmd+L`/`Ctrl+L` focus shortcut.
9. **Size & dependencies:** L | Deps: T03, T35, T38, T39, T73.

### I. Agent Providers, Hooks & Accounts

#### T41. Build provider trait, JSONL RPC client, and reuse `native/provider-exec`

1. **ID & Title:** T41 — Build provider trait, JSONL RPC client, and reuse `native/provider-exec`
2. **Current Orca code:** `src/main/providers` (14,577 lines, 99 files), `src/main/provider-process` (5,503 lines), `src/main/jsonl-rpc` (1,038 lines), `src/main/agent-launch` (3,273 lines), `src/main/runtime/agent-senders` (2,134 lines), `src/main/runtime/agent-state-rules` (1,686 lines), `native/provider-exec/provider-exec.c` (2,249 lines), `src/shared/json-stream` (1,032 lines)
3. **What it does today:** Defines unified agent provider lifecycle, launches agent CLIs through `orca-provider-exec` owner process (surviving app restarts), parses JSONL-RPC streams, and computes agent status rules.
4. **Rust replacement:** `orca-agents::core` defining `AgentProvider` trait + async `JsonlRpcClient` + reusing `native/provider-exec/provider-exec.c` unchanged.
5. **How:**
   1. Compile and package `native/provider-exec` as-is (keeps tested owner-pipe detach/reconnect semantics).
   2. Implement streaming line-buffered JSONL RPC over `tokio::io` with bounded line caps (avoid OOM on huge tool outputs).
   3. Port `agent-launch` intent builder and `agent-state-rules` finite state machine (`idle`, `thinking`, `tool_use`, `awaiting_approval`, `errored`, `done`) with table-driven unit tests.
   4. Port `agent-identity-worker-entry` logic inline using async `tokio` tasks.
6. **Expected RAM and CPU effect:** Eliminates `agent-identity-worker-entry` and JS JSONL string buffering. **Estimate:** ~1–3 MiB base + active stream buffers.
7. **Performance risk & regression prevention:** Huge single JSONL event (e.g. base64 image in tool output) stalling parser. Parse incrementally with byte limit and spill large blobs to disk; benchmark 100 MB JSONL replay (target: ≥ 400 MB/s).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Works locally, over SSH (`orcad`), and in WSL. Preserves macOS hosted provider launch folder-access check (`docs/agents-md-refs/macos-daemon-tcc-attribution.md`).
9. **Size & dependencies:** L | Deps: T02, T05, T13.

#### T42. Port Codex and Claude adapters, accounts, and usage scanners

1. **ID & Title:** T42 — Port Codex and Claude adapters, accounts, and usage scanners
2. **Current Orca code:** `src/main/codex` (75,159 lines, 507 files), `src/main/claude` (38,610 lines, 274 files), `src/main/codex-accounts` (9,004 lines), `src/main/claude-accounts` (7,345 lines), `src/main/claude-usage` (3,874 lines), `src/main/codex-usage` (2,463 lines), `src/main/codex-cli` (442 lines), `src/shared/agent-accounts` (2,324 lines)
3. **What it does today:** Drives Codex and Claude CLI/SDK (`@anthropic-ai/claude-agent-sdk`), parses transcripts/rollouts, forks conversations, manages multi-account profiles/trust grants, and scans disk/token usage.
4. **Rust replacement:** `orca-agents::codex` and `orca-agents::claude` speaking CLI/stdio/JSONL protocols directly over T41. Replaces 5 Node workers (`claude-conversation-fork`, `claude-profile-setup`, `codex-history-disk-usage`, `codex-account-copies`, `codex-rollout-history-references`, `codex-project-trust`, `usage-scan`).
5. **How:**
   1. Implement Claude streaming protocol adapter (remove `@anthropic-ai/claude-agent-sdk` Node dep; talk directly to CLI protocol).
   2. Implement Codex app-server/CLI protocol adapter, rollout parser, and project trust ledger writer (TOML via `toml_edit` preserving comments).
   3. Port account switching, credential isolation (T63), and WSL config sync (`codex-config-sync`, `claude-profile-wsl`).
   4. Port conversation fork and usage scanning on `spawn_blocking` with cancellation.
6. **Expected RAM and CPU effect:** Eliminates 6–7 background Node workers + SDK heap. **Estimate:** saves ~60–100 MiB peak RSS during scans; ~2–5 MiB idle.
7. **Performance risk & regression prevention:** Codex rollout files can reach hundreds of MB. Stream-read with `BufReader` and byte offsets (never `read_to_string` whole file); benchmark 200 MB rollout scan (target: < 500 ms, < 8 MiB peak RSS).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserve Windows path casing, macOS keychain isolation, and WSL profile sync. Mobile `accounts.list` / re-auth RPC remains wire-compatible.
9. **Size & dependencies:** XL | Deps: T06, T34, T41, T63.

#### T43. Port ACP and Antigravity adapters

1. **ID & Title:** T43 — Port ACP and Antigravity adapters
2. **Current Orca code:** `src/main/acp` (45,029 lines, 279 files), `src/main/antigravity` (28,172 lines, 142 files), `config/scripts/acp/generate-protocol.mjs`
3. **What it does today:** Implements the Agent Client Protocol (ACP) generated schemas/transport and Antigravity CLI/account integration.
4. **Rust replacement:** `orca-agents::acp` (types generated from ACP schema JSON using build script/`typify` or `serde` structs) and `orca-agents::antigravity`.
5. **How:**
   1. Generate Rust ACP protocol structs directly from the schema source used by `generate:acp-protocol`.
   2. Port ACP session lifecycle, tool permission requests, streaming updates, and MCP bridge.
   3. Port Antigravity account store, launch plan, and transcript reader.
   4. Verify `verify:acp-protocol` parity against captured traces.
6. **Expected RAM and CPU effect:** **Estimate:** ~1–3 MiB idle RAM.
7. **Performance risk & regression prevention:** Schema drift on upstream ACP updates. Add CI check comparing generated Rust types against ACP JSON schema.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Local, SSH, and WSL execution.
9. **Size & dependencies:** XL | Deps: T41, T63.

#### T44. Port remaining agent provider adapters (table-driven)

1. **ID & Title:** T44 — Port remaining agent provider adapters
2. **Current Orca code:** `src/main/pi` (11,314 lines), `src/main/opencode` (7,549 lines), `src/main/opencode2` (469 lines), `src/main/hermes` (2,568 lines), `src/main/dsh` (1,652 lines), `src/main/grok` (1,225 lines), `src/main/zcode` (1,204 lines), `src/main/kimi` (1,003 lines), `src/main/copilot` (982 lines), `src/main/kiro` (925 lines), `src/main/droid` (885 lines), `src/main/cursor` (734 lines), `src/main/jcode` (698 lines), `src/main/devin` (560 lines), `src/main/muse` (544 lines), `src/main/omp` (440 lines), `src/main/amp` (422 lines), `src/main/command-code` (400 lines), `src/main/gemini` (374 lines), `src/main/minimax` (340 lines), `src/main/qwen-code` (258 lines), `src/main/mimo` (227 lines), `src/main/deepseek` (136 lines), `src/main/codebuddy` (125 lines), `src/main/qoder` (122 lines), `src/main/qoder-cn` (115 lines), `src/main/goose` (107 lines), `src/main/auggie` (57 lines), `src/main/kilo` (53 lines), `src/main/cline` (48 lines), `src/main/opencode-usage` (1,656 lines), `src/main/muse-usage` (836 lines), `src/shared/hermes` (64 lines)
3. **What it does today:** Integrates 25+ smaller agent CLIs with hook installation, config patching, transcript import, and usage readers.
4. **Rust replacement:** Declarative TOML/struct provider registry + custom adapter modules only for `pi`, `opencode`, `hermes`, `dsh`, `zcode` (everything under ~1,000 lines is config-driven).
5. **How:**
   1. Define `ProviderSpec` (binary names, args, hook format, env vars, transcript path pattern, capabilities).
   2. Port `pi`, `opencode` (with T09 SQLite reader), `hermes`, `dsh`, and `zcode` custom logic.
   3. Express the other 20+ providers as data specs — drastically shrinking code volume (~20k lines -> ~3k lines).
   4. Port `opencode-usage` and `muse-usage`.
6. **Expected RAM and CPU effect:** **Estimate:** < 1 MiB RAM (static specs).
7. **Performance risk & regression prevention:** Missing hook-path edge case for a niche CLI. Keep one golden hook-install fixture test per active provider.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same CLI lookup respecting Windows unbudgeted merged PATH rule (`docs/agents-md-refs/cross-platform-support.md`).
9. **Size & dependencies:** L | Deps: T09, T41, T45.

#### T45. Port agent hooks listener server and reuse `native/windows-agent-hook`

1. **ID & Title:** T45 — Port agent hooks listener server and reuse `native/windows-agent-hook`
2. **Current Orca code:** `src/main/agent-hooks` (28,288 lines, 204 files), `src/shared/agent-hook-listener` (24,766 lines), `native/windows-agent-hook` (937 lines, 4 files)
3. **What it does today:** Listens on loopback HTTP/Unix socket/Named Pipe for agent lifecycle hook callbacks (tool use, stop, permission ask, async question), manages hook installation, and dispatches status updates.
4. **Rust replacement:** `axum` loopback listener + Unix socket/Named Pipe in `orca-agents::hooks` + reuse `native/windows-agent-hook` (already Rust, std-only, small PE!) unchanged.
5. **How:**
   1. Keep exact hook HTTP routes, auth nonces, bounded stdin caps, and payload schemas so installed CLI hooks keep working without reinstall.
   2. Reuse `native/windows-agent-hook` binary unchanged.
   3. Port hook installation/uninstallation and idempotent config patching (JSON/TOML).
   4. Keep async-question awake lease hooks wired to T68.
6. **Expected RAM and CPU effect:** **Estimate:** < 1 MiB idle RAM; microsecond hook ingest latency (vs Node HTTP event-loop jitter).
7. **Performance risk & regression prevention:** Hook timeout delaying agent turns. Respond immediately with ACK after enqueueing to bounded channel; benchmark 1k hooks/s (target: p99 < 1 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** On WSL, guest hooks forward through `orca-wsl-guest` (T34). On SSH, hooks forward through `orcad` (T31).
9. **Size & dependencies:** L | Deps: T02, T05, T16, T41.

#### T46. Port rate limits, usage aggregation, and agent CLI updater

1. **ID & Title:** T46 — Port rate limits, usage aggregation, and agent CLI updater
2. **Current Orca code:** `src/main/rate-limits` (28,652 lines, 161 files), `src/main/usage` (4,540 lines), `src/main/agent-cli-update` (6,185 lines), `src/main/managed-agent-cli` (198 lines), `src/shared/agent-usage` (3,490 lines)
3. **What it does today:** Polls/parses quota & rate-limit windows across providers (Claude, Codex, Cursor, etc.), aggregates historical token/cost usage, and checks/updates agent CLIs.
4. **Rust replacement:** `orca-agents::rate_limits` + `orca-agents::usage` + `orca-agents::cli_update` using `reqwest`, `orca-db`, and `semver` crate.
5. **How:**
   1. Port quota parsers and reset-window math with strict unit tests.
   2. Run usage history aggregation on `spawn_blocking` (replaces `usage-scan-worker-entry`).
   3. Port CLI version checks (throttled, offline-safe, never spam `npm`/`brew` on focus).
   4. Keep Cursor Windows safe-storage reader using T63 DPAPI.
6. **Expected RAM and CPU effect:** Drops `usage-scan-worker-entry` Node worker. **Estimate:** ~1–2 MiB idle RAM.
7. **Performance risk & regression prevention:** Focus-triggered usage probes stalling UI. Run on background timer with jitter and cache TTL ≥ 5 min; target 0 ms main-thread block.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Respect host-scoped CLI installs (local vs SSH vs WSL).
9. **Size & dependencies:** L | Deps: T05, T06, T42, T63.

### J. Native Chat, AI Vault, Search & Bots

#### T47. Port agent session journal & transcript store (`rusqlite`)

1. **ID & Title:** T47 — Port agent session journal & transcript store
2. **Current Orca code:** `src/main/native-chat/agent-session-journal` (71,959 lines, 517 files — part of `src/main/native-chat` 176,589 lines), `src/main/native-chat/transcript-filesystem`
3. **What it does today:** Persists and streams structured agent chat turns, tool calls, diffs, and attachments in SQLite using `journal-sql-reader-entry` and `journal-sql-worker-entry` (measured at **59 MiB** idle in Electron!).
4. **Rust replacement:** `orca-chat::journal` on `rusqlite` (T06) directly in-process — no separate Node reader process. (Unlike closed PR #60388 inside Electron, there is no Electron main/GPU bloat to offset the win.)
5. **How:**
   1. Keep exact SQLite schema for seamless history retention from Electron Orca.
   2. Implement streaming append writer + paged reverse-chronological reader (`LIMIT/OFFSET` or cursor by `(session_id, seq)`).
   3. Port transcript FS sync (including WSL route via T34, replacing `wsl-transcript-fs-process-entry`).
   4. Port hot-path write batching (matching `bench:session-write-hot-path`).
6. **Expected RAM and CPU effect:** Directly eliminates the **59 MiB** journal reader process measured in baseline. **Estimate:** **2–5 MiB** active RSS (savings: **~54–57 MiB** on this subsystem alone).
7. **Performance risk & regression prevention:** Write amplification on rapid streaming tokens. Coalesce delta appends in memory and flush every 50–100 ms in a single transaction; benchmark `bench:session-write-hot-path` equivalent (target: ≥ 2× Electron baseline throughput, p99 write < 5 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same DB schema across mac/linux/windows. Mobile reads paged turns over wire-compatible RPC (T17).
9. **Size & dependencies:** XL | Deps: T06, T34, T41.

#### T48. Port AI Vault session scanner (replacing PR #60377 sidecar)

1. **ID & Title:** T48 — Port AI Vault session scanner
2. **Current Orca code:** `src/main/ai-vault` (40,123 lines, 280 files; `scan-service/` 3,289 lines), `src/shared/ai-vault` (4,589 lines)
3. **What it does today:** Scans disk histories across Claude, Codex, OpenCode, ACP, and other providers to index past sessions (measured at **62 MiB** idle in Electron!).
4. **Rust replacement:** `orca-chat::vault_scanner` running as a bounded `tokio` / `spawn_blocking` background task with `walkdir` + streaming JSONL parsers (`serde_json` line-by-line).
5. **How:**
   1. Port incremental mtime/size watermark tracking in `orca-db` so rescans skip unchanged files.
   2. Stream-parse JSONL files line by line (zero full-file loads).
   3. Reuse T09 for OpenCode SQLite scanning.
   4. Schedule scans lazily after startup (not on critical launch path) and yield between batches.
6. **Expected RAM and CPU effect:** Directly eliminates the **62 MiB** session scanner process measured in baseline. **Estimate:** **< 1 MiB** idle, **3–8 MiB** peak during active scan (savings: **~54–61 MiB**).
7. **Performance risk & regression prevention:** Startup disk thrash on machines with 10k+ transcript files. Rate-limit I/O concurrency to 2 workers and defer initial scan 5 s after launch; target < 1 s incremental rescan.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Supports local, WSL, and SSH remote session roots.
9. **Size & dependencies:** L | Deps: T06, T09, T47.

#### T49. Port AI Vault full-text search (SQLite FTS5)

1. **ID & Title:** T49 — Port AI Vault full-text search
2. **Current Orca code:** `src/main/ai-vault-search` (11,141 lines, 78 files), `src/cli/session-search` (392 lines), `src/renderer/src/components/session-search` (236 lines)
3. **What it does today:** Builds and queries a full-text search index over agent sessions in `session-search-worker-entry`.
4. **Rust replacement:** SQLite **FTS5** (built into `rusqlite` bundled SQLite — no extra index engine or dependency like `tantivy` needed unless benchmarks demand it).
5. **How:**
   1. Verify FTS5 tokenizer (`unicode61`) + snippet/highlight queries match current search ranking.
   2. Index incrementally from T48 scan deltas on the writer thread (T06).
   3. Expose `session.search` RPC with pagination and provider/workspace/date filters.
   4. Delete `session-search-worker-entry`.
6. **Expected RAM and CPU effect:** Drops `session-search-worker-entry` Node worker. **Estimate:** **1–3 MiB** RSS with bounded SQLite cache (saves ~20–40 MiB peak).
7. **Performance risk & regression prevention:** Full re-index spike on upgrade. Build index in throttled background chunks; benchmark search over 50k turns (target: p95 ≤ 25 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Works identically on mac/linux/windows and remote `orcad`.
9. **Size & dependencies:** M | Deps: T06, T48.

#### T50. Port native chat runtime and multi-agent orchestrator

1. **ID & Title:** T50 — Port native chat runtime and multi-agent orchestrator
2. **Current Orca code:** `src/main/native-chat` (remaining ~104,630 lines outside `agent-session-journal`), `src/main/runtime/orchestration` (94,827 lines, 667 files; `db/` 33,459 lines), `src/main/runtime/agent-session` (20,779 lines), `src/main/memory` (3,406 lines), `src/shared/native-chat` (33,913 lines), `src/shared/orchestration` (4,867 lines), `src/shared/agent-conversations` (249 lines), `src/cli/orchestration` (5,432 lines)
3. **What it does today:** Coordinates multi-agent dispatches, worker docks, task DAGs, ask/reply mail, conversation adoption/recovery, steering/interrupts, memory blocks, and visual attachments.
4. **Rust replacement:** `orca-chat::runtime` + `orca-chat::orchestration` backed by `rusqlite` (replaces `orchestration-reader-entry` Node worker) and `tokio` actor tasks per active session.
5. **How:**
   1. Port `orchestration/db` schema and reader/writer invariants (idempotent dispatch IDs, worker dock states, mail delivery guarantees).
   2. Port session turn state machine (queue, send, stream, interrupt, fork, adopt, recover after crash).
   3. Port memory store (`src/main/memory`).
   4. Keep `resources/native-chat-visuals` asset loading intact (no `app.asar` assumptions).
   5. Keep CLI `orca orchestration` commands (T80) wired to the exact same RPC methods.
6. **Expected RAM and CPU effect:** Eliminates `orchestration-reader-entry` worker and massive JS chat runtime heap. **Estimate:** **4–10 MiB** idle, +1–2 MiB per live streaming conversation.
7. **Performance risk & regression prevention:** Dropped/duplicate orchestration messages or race on concurrent dispatch. Enforce SQLite unique constraints + transaction state transitions; write state-machine invariant tests.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Must work across local/remote/WSL worker locations and keep mobile native-chat RPC byte-compatible.
9. **Size & dependencies:** XL | Deps: T06, T17, T41, T45, T47.

#### T51. Port Bots runtime and DB

1. **ID & Title:** T51 — Port Bots runtime and DB
2. **Current Orca code:** `src/main/bots` (76,020 lines, 513 files; `db-worker/` 334 lines), `src/shared/bots` (28,805 lines), `src/cli/bots` (3,015 lines)
3. **What it does today:** Runs autonomous bot agents with shared rooms, open questions, linked workers, bot-share devices/offers, follow-ups, and a dedicated SQLite DB worker.
4. **Rust replacement:** `orca-bots` crate backed by `rusqlite` (T06) + `tokio` state-machine runner (replaces `bots-db-worker-entry`).
5. **How:**
   1. Port bots SQLite tables and migrations 1:1 (items, rooms, open questions, linked workers, shares).
   2. Port bot-share device auth and invite/revoke flows (sharing T18 device store).
   3. Port bot lifecycle scheduler connecting to T50 orchestration and T53 chat connectors.
   4. Keep `src/cli/bot-orchestration-eval` and `bot-automation-eval` outside the app binary (call via RPC).
6. **Expected RAM and CPU effect:** Eliminates `bots-db-worker-entry` worker + JS bot graphs. **Estimate:** **2–5 MiB** idle RAM.
7. **Performance risk & regression prevention:** Runaway bot wake loops burning CPU/API quota. Enforce per-bot rate caps, circuit breakers, and persisted cooldowns.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Mobile displays relayed bot groups and open questions — keep RPC payloads identical.
9. **Size & dependencies:** XL | Deps: T06, T18, T50.

### K. Integrations, Connectors, Skills, MCP & Automations

#### T52. Port issue trackers and Google Workspace integration

1. **ID & Title:** T52 — Port issue trackers and Google Workspace integration
2. **Current Orca code:** `src/main/google` (9,657 lines, 64 files), `src/main/linear` (8,323 lines, 56 files), `src/main/jira` (5,536 lines, 42 files), `src/main/host-oauth` (192 lines), `src/main/runtime/integrations` (10,801 lines), `src/shared/google` (2,030 lines), `src/shared/linear` (1,894 lines), `src/shared/jira` (1,347 lines)
3. **What it does today:** Integrates Linear, Jira, and Google (Drive/Docs/PDF/OAuth) with caching, issue search, creation, and PDF text extraction (`google-pdf-text-worker-entry`).
4. **Rust replacement:** `orca-integrations::{linear,jira,google}` using `reqwest`, `oauth2` crate, and `pdf-extract`/`lopdf` on `spawn_blocking` (replacing `google-pdf-text-worker-entry`).
5. **How:**
   1. Port unified OAuth PKCE loopback callback helper storing tokens via T63.
   2. Port Linear GraphQL client (preserving save confirmation & markdown handling).
   3. Port Jira REST client (issues, transitions, comments, creation).
   4. Port Google APIs and streaming PDF text extractor with page/byte cap.
6. **Expected RAM and CPU effect:** Drops `google-pdf-text-worker-entry` Node worker. **Estimate:** **1–2 MiB** idle RAM.
7. **Performance risk & regression prevention:** Large PDF blocking runtime or exhausting RAM. Enforce max PDF size + streaming timeout on blocking thread; target < 200 ms for 50-page PDF.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** OAuth loopback works on mac/linux/windows; remote hosts use `host-oauth` redirect flow.
9. **Size & dependencies:** L | Deps: T06, T63, T69.

#### T53. Port chat connectors (Lark, Telegram, iMessage, Composio, Webhooks, Connector Cloud)

1. **ID & Title:** T53 — Port chat connectors
2. **Current Orca code:** `src/main/external-conversations` (14,017 lines, 81 files), `src/main/connector-cloud` (11,281 lines), `src/main/lark` (10,999 lines), `src/main/telegram` (6,155 lines), `src/main/imessage` (3,238 lines), `src/main/composio` (2,478 lines), `src/main/webhooks` (2,135 lines), `src/main/local-connectors` (963 lines), `src/main/connector-avatars` (162 lines), `src/main/managed-data-accounts` (1,206 lines), `src/shared/connectors` (2,760 lines), `src/shared/composio` (254 lines), `cloud/packages/connector-contract` (5,158 lines)
3. **What it does today:** Bridges external messaging apps and cloud webhooks into Orca bots and native chat conversations.
4. **Rust replacement:** `orca-integrations::connectors` using `reqwest`, `tokio-tungstenite`, `axum` webhook listener, and T09 for macOS iMessage `chat.db`.
5. **How:**
   1. Define common `ExternalConnector` trait (inbound events, outbound send, avatar fetch, reconnect).
   2. Port Lark, Telegram (long-poll/webhook), iMessage (macOS only), Composio, local connectors, and `connector-cloud` wake client (talks to `cloud/apps/connector-wake`).
   3. Port webhook receiver with HMAC signature verification and replay bounds.
   4. Cache avatars on disk with LRU cap.
6. **Expected RAM and CPU effect:** **Estimate:** **1–3 MiB** idle RAM across active connectors.
7. **Performance risk & regression prevention:** Webhook flood or reconnect loop spiking CPU. Enforce bounded queue, exponential backoff with jitter, and signature check before JSON parse.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** iMessage gated behind macOS + FDA check. Other connectors run on all OSes and headless `orcad`.
9. **Size & dependencies:** XL | Deps: T06, T09, T51, T63.

#### T54. Port MCP server host and client

1. **ID & Title:** T54 — Port MCP server host and client
2. **Current Orca code:** `src/main/mcp-servers` (10,008 lines, 66 files), `src/main/mcp-skills` (802 lines), `src/cli/mcp` (936 lines), `src/shared/mcp` (1,145 lines), `src/shared/mcp-servers` (1,106 lines)
3. **What it does today:** Manages configured MCP servers (stdio + HTTP/SSE), proxies tools/resources/prompts to agents, and exposes Orca's own MCP endpoints using `@modelcontextprotocol/sdk`.
4. **Rust replacement:** Official Rust MCP SDK (`rmcp`) or thin JSON-RPC 2.0 MCP client/server over `tokio::process` stdio and `reqwest` Streamable HTTP/SSE.
5. **How:**
   1. Port MCP server config registry, env injection (secret refs resolved from T63), and health/restart policy.
   2. Port stdio and Streamable HTTP transports with strict message size limits and timeouts.
   3. Port tool/resource discovery caching and permission scoping.
   4. Remove `@modelcontextprotocol/sdk` npm dep.
6. **Expected RAM and CPU effect:** **Estimate:** **1–2 MiB** Rust host overhead (user-configured external MCP servers still use their own RSS).
7. **Performance risk & regression prevention:** Dead MCP child blocking agent startup. Lazy-connect with 5 s timeout and auto-kill on idle/shutdown via ProcessHost (T05).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Runs on local, SSH (`orcad`), and WSL hosts with proper PATH preparation.
9. **Size & dependencies:** L | Deps: T05, T41, T63.

#### T55. Port skills bundling, registry, and freshness checks

1. **ID & Title:** T55 — Port skills bundling, registry, and freshness checks
2. **Current Orca code:** `src/main/skills` (17,008 lines, 132 files), `src/shared/skills` (3,197 lines), `src/cli/skills` (6,616 lines), `resources/skills/`, `skills` (0 code (11 assets)), `src/cli/skills/guides` (0 code (45 assets)), `src/cli/skills/stubs` (0 code (12 assets))
3. **What it does today:** Installs, validates, hashes, updates, and discovers bundled and user skills pinned to `ORCA_BUILD_COMMIT`.
4. **Rust replacement:** `orca-integrations::skills` using `serde_yaml`/`toml`, `sha2`, and embedded commit constant (`env!("ORCA_BUILD_COMMIT")`).
5. **How:**
   1. Bundle `resources/skills` alongside the binary (plain disk files so external agent CLIs can read them by path).
   2. Port freshness check, install/sync/remove, and skill bundle manifest verification.
   3. Port CLI `orca skills` commands (T80).
6. **Expected RAM and CPU effect:** **Estimate:** < 0.5 MiB idle RAM.
7. **Performance risk & regression prevention:** Re-hashing thousands of skill files on every focus. Cache manifest hashes by `(mtime, size)` and verify lazily on install/command.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserve symlink/junction safety on Windows and path mapping on WSL/SSH.
9. **Size & dependencies:** M | Deps: T01, T26, T63.

#### T56. Port automations scheduler and run engine

1. **ID & Title:** T56 — Port automations scheduler and run engine
2. **Current Orca code:** `src/main/automations` (10,308 lines, 70 files), `src/shared/automations` (5,988 lines), `src/cli/automations` (2,885 lines)
3. **What it does today:** Schedules cron/interval/one-shot/webhook agent automations, handles overrun/hang recovery, retry dispatch, and persisted run history.
4. **Rust replacement:** `orca-bots::automations` using `cron` crate + single `tokio::time::sleep_until` scheduler loop (no polling timer spam!).
5. **How:**
   1. Compute next wakeup from persisted run state and sleep until that exact instant.
   2. Port launch acceptance/withdrawal, once-retry, overrun guard, and wake-settle invariants.
   3. Persist run rows in `orca-db` (T06/T07) and dispatch agent/bot runs via T50/T51.
   4. Port wake assertions via T68 when automations are running.
6. **Expected RAM and CPU effect:** Event-driven `sleep_until` = **0.00% idle CPU**, **< 1 MiB** RAM.
7. **Performance risk & regression prevention:** Missed runs across sleep/wake or duplicate fire after restart. Recompute due jobs on `powerMonitor` resume event (T68) and use atomic SQLite lease claim.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Local and headless `orcad` execution; mobile lists/toggles automations via RPC (T17).
9. **Size & dependencies:** M | Deps: T07, T50, T68.

### L. Plugins System

#### T57. Port declarative plugins, manifest, catalog, consent, and storage

1. **ID & Title:** T57 — Port declarative plugins, manifest, catalog, consent, and storage
2. **Current Orca code:** `src/main/plugins` (29,385 lines, 250 files — excluding `workers/` 6,126 lines and `panels/` 3,930 lines), `src/shared/plugins` (23,218 lines), `src/cli/plugins` (5,008 lines), `src/main/ipc/plugins` (1,155 lines)
3. **What it does today:** Discovers, validates, installs, approves (provenance/security consent), enables, and stores state/secrets for bundled and user plugins, including declarative themes, commands, hooks, and status-bar items.
4. **Rust replacement:** `orca-plugins` using `serde_json`, `sha2` integrity verification, `rusqlite` storage, and `keyring` (T63) for plugin secrets.
5. **How:**
   1. Port manifest validation, integrity hash verification, and user consent state (security dialog required before activation).
   2. Port declarative contributions: themes (fed into T03), commands, keybindings, hooks, and status-bar items.
   3. Port plugin storage and secrets stores preserving existing on-disk layouts.
   4. Port `resources/plugins/launch` bootstrap on clean profile.
6. **Expected RAM and CPU effect:** **Estimate:** **1–2 MiB** idle RAM.
7. **Performance risk & regression prevention:** Bad plugin blocking startup. Load plugins asynchronously with per-plugin timeout/error isolation.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Works on local, SSH, and WSL hosts (`src/wsl-guest/plugins` ported in T34).
9. **Size & dependencies:** L | Deps: T03, T06, T26, T63.

#### T58. Decide and port sandboxed JS plugin runtime and custom panels

1. **ID & Title:** T58 — Port sandboxed JS plugin runtime and custom panels
2. **Current Orca code:** `src/main/plugins/workers` (6,126 lines, 51 files), `src/main/plugins/panels` (3,930 lines, 35 files), `src/main/plugins/view` (1,419 lines), `src/preload/plugins` (176 lines)
3. **What it does today:** Runs imperative JS plugin workers in isolated Node processes (`plugin-host-entry`), transpiles panel source (`plugin-source-transpile-worker-entry`), and renders plugin panels in sandboxed Electron views.
4. **Rust replacement:** Two options — **recommended:** embed **`rquickjs`** (QuickJS, ~1–2 MiB RAM, strict memory/timeout sandbox) for imperative plugin logic + `wry` sandboxed panel frame (no Node, no `sucrase`, optional `oxc_transformer` if JSX transpile is needed). Alternative: run only declarative plugins in v1 and add `rquickjs` in Phase 4b.
5. **How:**
   1. Run each imperative plugin in its own bounded `rquickjs` runtime (hard memory cap e.g. 16 MiB, interrupt handler for CPU timeout).
   2. Expose only the explicit Orca plugin host API (no `fs`, `net`, or `process` access without manifest capability + consent).
   3. Render custom HTML/JS plugin panels inside an isolated `wry` webview with custom scheme and CSP (never inside GPUI).
   4. Drop `plugin-host-entry` Node process and `sucrase` dep.
6. **Expected RAM and CPU effect:** Replaces one Node `plugin-host-entry` process (~35–60 MiB RSS). **Estimate:** **2–6 MiB** per active JS plugin runtime.
7. **Performance risk & regression prevention:** Misbehaving plugin stalling UI or blowing memory. Enforce `rquickjs` memory limit + execution deadline on a dedicated worker thread; benchmark cold plugin activation (target: ≤ 20 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** `rquickjs` builds cleanly on mac/linux/windows (glibc 2.31 compatible).
9. **Size & dependencies:** L | Deps: T35, T57.

### M. Media, Speech, Computer Use & Emulator

#### T59. Port speech-to-text dictation

1. **ID & Title:** T59 — Port speech-to-text dictation
2. **Current Orca code:** `src/main/speech` (5,501 lines, 47 files), `src/renderer/src/components/dictation` (4,836 lines), `src/shared/speech` (1,786 lines)
3. **What it does today:** Records microphone audio, runs local Whisper inference via `transcribe-cpp` (0.6.0, Metal/Vulkan/CPU) inside `stt-worker`, or calls OpenAI Whisper API.
4. **Rust replacement:** `cpal` (cross-platform mic capture) + **`whisper-rs`** (lazy-loaded model, unloaded after idle) + `reqwest` multipart client for OpenAI API fallback.
5. **How:**
   1. Open mic stream only while dictating; close immediately on stop (no persistent audio device hold).
   2. Lazy-load Whisper model on first local dictation; unload model weights after **120 s** idle.
   3. Store OpenAI API key via T63.
   4. Remove `stt-worker` Node worker and `transcribe-cpp` npm addon.
6. **Expected RAM and CPU effect:** **0 MiB** at app idle (model unloaded). **Estimate:** ~150–500 MiB transiently only during local model inference, freed after 120 s idle.
7. **Performance risk & regression prevention:** Audio glitch or UI stall during transcription. Run inference on dedicated thread with ring-buffer capture; benchmark RTF (real-time factor) vs `transcribe-cpp` (target: ≤ equal).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Request macOS microphone permission (`NSMicrophoneUsageDescription`). Metal on macOS arm64, Vulkan/CPU on Linux/Windows.
9. **Size & dependencies:** M | Deps: T02, T63.

#### T60. Port computer-use host (reuse existing native helpers)

1. **ID & Title:** T60 — Port computer-use host
2. **Current Orca code:** `src/main/computer` (5,440 lines, 45 files), `src/cli/computer` (1,412 lines), `native/computer-use-macos` (9,897 lines Swift), `native/computer-use-windows/runtime.ps1` (3,083 lines), `native/computer-use-linux/runtime.py` (2,770 lines), `src/shared/computer` (645 lines)
3. **What it does today:** Manages OS-level background accessibility/input automation helpers via `computer-sidecar.ts` IPC.
4. **Rust replacement:** `orca-os::computer_use` spawning and supervising the **existing** `native/computer-use-macos`, `native/computer-use-windows/runtime.ps1`, and `native/computer-use-linux/runtime.py` helpers directly (do NOT rewrite 15.7k lines of battle-tested AX/input code during this migration).
5. **How:**
   1. Replace `computer-sidecar.ts` Node wrapper with direct Tokio stdio/socket client to the existing helpers.
   2. Preserve macOS owner-loss hangup detection (`AuthenticatedConnectionHangupMonitor`) and verify script (`verify-computer-native.mjs` equivalent).
   3. Stop helper when idle / no active session.
6. **Expected RAM and CPU effect:** Eliminates `computer-sidecar` Node process (~30–45 MiB when active). **Estimate:** **0 MiB** idle, **< 1 MiB** Rust supervisor overhead when active.
7. **Performance risk & regression prevention:** Orphaned helper on crash or owner loss. Preserve authenticated hangup monitor and verify `bench:macos-computer-helper-owner-loss` equivalent.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserves all 3 OS backends unchanged. Windows EDR: keep existing signed script strategy and review before changes.
9. **Size & dependencies:** M | Deps: T05, T17.

#### T61. Port emulator/simulator pane (`serve-sim` replacement)

1. **ID & Title:** T61 — Port emulator/simulator pane
2. **Current Orca code:** `src/main/emulator` (7,153 lines, 68 files), `src/cli/emulator` (431 lines), `src/renderer/src/components/emulator-pane` (5,401 lines), `src/renderer/src/lib/simulator` (1,822 lines), `src/shared/emulator` (378 lines)
3. **What it does today:** Wraps patched `serve-sim` (0.1.50) to stream and control iOS Simulator / Android Emulator screens inside Orca.
4. **Rust replacement:** `orca-os::emulator` supervising `xcrun simctl` / `adb` directly (plus MJPEG/framebuffer decode via `image` crate into GPUI texture) — or run `serve-sim` standalone binary only if installed externally.
5. **How:**
   1. Audit `config/patches/serve-sim@0.1.50.patch` to capture required fixes (touch mapping, lifecycle, frame pacing).
   2. Port device discovery (`simctl list -j`, `adb devices -l`), boot/shutdown, install, screenshot, and input injection.
   3. Render streamed frames into a GPUI `Image` texture buffer with zero-copy ring swap.
6. **Expected RAM and CPU effect:** **Estimate:** **0 MiB** idle; removes `serve-sim` Node runtime when active.
7. **Performance risk & regression prevention:** High frame-decode CPU when simulator idle. Pause stream when pane is hidden/unfocused and drop stale frames (never queue backpressure).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** iOS Simulator macOS-only; Android Emulator mac/linux/windows.
9. **Size & dependencies:** L | Deps: T05, T73.

#### T62. Port text generation, avatars, media, notebooks, artifacts, and repo icons

1. **ID & Title:** T62 — Port text generation, avatars, media, notebooks, artifacts, and repo icons
2. **Current Orca code:** `src/main/text-generation` (5,060 lines), `src/main/avatar-generation` (1,625 lines), `src/main/media` (1,050 lines), `src/main/notebook` (416 lines), `src/main/artifacts` (1,876 lines), `src/main/repository-icons` (418 lines), `src/main/external-editors` (703 lines), `src/main/editor` (165 lines), `src/shared/text-generation` (914 lines), `src/shared/artifacts` (252 lines), `src/shared/avatar-generation` (69 lines), `resources/notebook` (118 lines)
3. **What it does today:** Generates PR/commit/branch names via LLM APIs, caches avatars/repo icons, serves media/artifacts, opens external editors (VS Code/Cursor/Zed), and formats text.
4. **Rust replacement:** Small modules in `orca-integrations::misc` (`reqwest`, `image`, `orca-db` cache, `open`/`ProcessHost`).
5. **How:**
   1. Port LLM text-generation prompt runner (API key from T63, strict timeouts, abort support).
   2. Port artifact share/upload/download with size caps and streaming.
   3. Port repo icon & avatar disk caches with LRU limit.
   4. Port external editor launcher (macOS bundle IDs, Windows registry/PATH lookup, Linux desktop/PATH).
   5. Port basic Jupyter `.ipynb` JSON parser for read-only notebook preview.
6. **Expected RAM and CPU effect:** **Estimate:** **< 1 MiB** idle RAM.
7. **Performance risk & regression prevention:** Unbounded image cache growth. Cap decoded texture cache and resize thumbnails on ingest (`image::imageops::thumbnail`).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** External editor open supports SSH remote URIs where editor supports them.
9. **Size & dependencies:** M | Deps: T05, T06, T26, T63.

### N. OS Integration & Security

#### T63. Port secure secret storage (`safeStorage` replacement)

1. **ID & Title:** T63 — Port secure secret storage
2. **Current Orca code:** `src/main/credentials` (2,370 lines), `src/main/host/electron-secret-store.ts` (128 lines), `src/main/host/safe-storage-availability.ts`, `src/main/macos-keychain` (161 lines), `src/main/linux-secret-service` (969 lines), `src/main/windows-dpapi` (67 lines), `native/windows-security` (1,143 lines), `src/shared/secure-storage` (1,827 lines)
3. **What it does today:** Seals API keys, OAuth tokens, and pairing keys via Electron `safeStorage`, macOS Keychain, Linux Secret Service D-Bus, and Windows DPAPI.
4. **Rust replacement:** `orca-os::secrets` calling OS APIs directly: macOS `security-framework`, Windows `windows-sys` (`CryptProtectData` / `CryptUnprotectData`), Linux `oo7` / `zbus` Secret Service (preserving exact Keychain service names so existing secrets stay readable!).
5. **How:**
   1. Keep exact dev/prod Keychain service names (`dev-instance-identity.ts`) and Linux backend detection (`gnome-libsecret`, `kwallet6`, fallback gap warning).
   2. Implement async strict macOS encryption check (never silently fall back to plaintext).
   3. Replace `native/windows-security` N-API addon (`connection-owner`, `isolated-spawn`, ACL helpers) with direct Rust `windows-sys` calls.
   4. Port Chromium Local State AES-key DPAPI unprotect for T38 cookie import.
6. **Expected RAM and CPU effect:** Eliminates `native/windows-security` N-API overhead and Electron Keychain wrapper. **Estimate:** < 0.5 MiB RAM.
7. **Performance risk & regression prevention:** Repeated macOS Keychain prompts or slow D-Bus probes on startup. Probe once and cache availability per session; never block UI thread on Keychain prompt.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** On headless Linux/SSH without secret service, report `SecretProtectionLevel::Unavailable` clearly (matching current `electron-secret-store.ts` warning).
9. **Size & dependencies:** M | Deps: T01, T02, T04.

#### T64. Port OS notifications and focus-state suppression

1. **ID & Title:** T64 — Port OS notifications and focus-state suppression
2. **Current Orca code:** `src/main/notifications` (1,080 lines, 11 files), `src/main/ipc/notifications` (1,717 lines), `native/notification-status-macos/main.swift` (28 lines), `native/windows-notifications` (47 lines), `src/shared/notifications` (778 lines), `src/renderer/src/components/notifications` (558 lines), `resources/notification-sounds` (9 audio files)
3. **What it does today:** Delivers native notifications for agent completions/approvals, suppresses duplicates when user is focused on the workspace, and tracks desktop away state for mobile push routing.
4. **Rust replacement:** `orca-os::notifications`: macOS `objc2-user-notifications`, Linux `notify-rust` (D-Bus), Windows WinRT Toast (`windows` crate). Remove `native/windows-notifications` N-API addon.
5. **How:**
   1. Port `announced-notification-registry` dedup and `notification-delivery-service` focus suppression rules.
   2. Port macOS permission status check (replacing `native/notification-status-macos` or calling directly via `objc2`).
   3. Wire click callback to focus window + jump to target workspace/tab/pane.
   4. Report desktop away state to `cloud/apps/push` router (T18).
6. **Expected RAM and CPU effect:** **Estimate:** < 0.5 MiB RAM.
7. **Performance risk & regression prevention:** Blocking D-Bus notification call on UI thread. Send notifications from async `tokio` task with 2 s timeout.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserve Windows `AppUserModelID` and macOS bundle ID so notifications group cleanly.
9. **Size & dependencies:** S | Deps: T02, T18, T68.

#### T65. Port menu bar, system tray, and dock unread badge

1. **ID & Title:** T65 — Port menu bar, system tray, and dock unread badge
2. **Current Orca code:** `src/main/tray` (1,423 lines, 13 files), `src/main/dock` (321 lines, 3 files), `native/menu-bar-macos/main.swift` (208 lines), `native/linux-launcher-badge/launcher-badge.py` (162 lines), `resources/tray` (2 PNG template icons)
3. **What it does today:** Shows macOS menu bar item (custom Swift helper with attention icon + dev badge), Linux/Windows tray icon, and unread count dock/taskbar badge.
4. **Rust replacement:** `tray-icon` + `muda` (Linux/Windows/macOS) — or keep `native/menu-bar-macos` if custom dynamic attention rendering is needed; dock badge via `objc2-app-kit` (`NSApp.dockTile`), Linux Unity Launcher D-Bus (`zbus`, replacing Python `launcher-badge.py`), Windows `ITaskbarList3` overlay icon (`windows`).
5. **How:**
   1. Port attention icon + dev badge compositing (`tiny-skia` / `image`).
   2. Port tray menu (show window, quick status, active agents count, quit).
   3. Pause tray health/heartbeat across system sleep (wired to T68).
   4. Wire unread count coordinator directly to workspace state deltas (T29).
6. **Expected RAM and CPU effect:** Drops `launcher-badge.py` Python process on Linux (saves ~15–25 MiB). **Estimate:** < 1 MiB RAM.
7. **Performance risk & regression prevention:** Rebuilding tray icon bitmap on every tick. Diff unread count/status and repaint only on change.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Respect macOS template icons (light/dark auto-invert), Linux SNI tray absence (fail softly).
9. **Size & dependencies:** M | Deps: T03, T29, T68.

#### T66. Port app menus, keyboard layouts, dead keys, and global keybindings

1. **ID & Title:** T66 — Port app menus, keyboard layouts, dead keys, and global keybindings
2. **Current Orca code:** `src/main/menu` (1,019 lines, 12 files), `src/main/keybindings` (815 lines, 5 files), `src/shared/keybindings` (4,394 lines), `native/keyboard-layout-macos/main.swift` (110 lines), `native/macos-menu-dead-key` (97 lines), `src/renderer/src/lib/keyboard` (745 lines), `src/renderer/src/lib/keyboard-layout` (539 lines)
3. **What it does today:** Registers platform app menus, loads user keybinding JSON/JSONC (with BOM handling), maps physical/logical keys across international layouts, and works around macOS menu dead-key conflicts.
4. **Rust replacement:** GPUI native menu bar (`cx.set_menus`) + GPUI `Keymap` + `jsonc-parser` (or `serde_json5`) + `objc2` Text Input Sources (or reuse `native/keyboard-layout-macos` Swift helper). Remove `native/macos-menu-dead-key` N-API addon.
5. **How:**
   1. Port `keybinding-file-parser` (preserving UTF-8 BOM tolerance and floating-workspace sync).
   2. Enforce platform shortcuts: `cmd` on macOS, `ctrl` on Linux/Windows; UI chips render `⌘`/`⇧` vs `Ctrl+`/`Shift+`.
   3. Test international dead keys (US International, German, French AZERTY, Japanese IME) directly inside GPUI terminal & editor.
   4. Port app menu roles (Edit, View, Window, Help, Quit, About, Move Workspace/Tab).
6. **Expected RAM and CPU effect:** **Estimate:** < 0.5 MiB RAM; eliminates Electron menu-rebuild churn.
7. **Performance risk & regression prevention:** Broken key chords or swallowed IME input. Verify keybinding dispatch latency (< 0.1 ms) and test on macOS/Linux/Windows layouts.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Dynamic menu rebuild throttled on focus/selection changes.
9. **Size & dependencies:** M | Deps: T02, T73.

#### T67. Port clipboard (text, images, file paths, Wayland/X11)

1. **ID & Title:** T67 — Port clipboard
2. **Current Orca code:** `src/main/window/clipboard` (2,005 lines, 26 files), `src/renderer/src/lib/clipboard` (1,091 lines), `native/wayland-clipboard` (782 lines, 5 files), `src/shared/clipboard` (396 lines), `src/renderer/src/components/clipboard` (314 lines)
3. **What it does today:** Reads/writes text, HTML, images (PNG/JPEG), and copied file paths (`NSFilenamesPboardType`, `CF_HDROP`, `text/uri-list`), with Wayland/X11 background publishing helper.
4. **Rust replacement:** GPUI clipboard for text + `arboard` for images/rich formats + native file-path format readers (`objc2-app-kit` / `windows-sys` / X11) + keep `native/wayland-clipboard` C helper on Linux Wayland.
5. **How:**
   1. Port `clipboard-image-temp-file` and `clipboard-copied-file-paths` (for pasting screenshots/files straight into agent chat or terminal).
   2. Port image format conversion (`image` crate) and max-size guard (reject > 50 MB raw bitmaps).
   3. Keep `native/wayland-clipboard` binary for reliable Linux Wayland clipboard persistence.
6. **Expected RAM and CPU effect:** **Estimate:** < 1 MiB idle RAM; frees decoded image buffers immediately after paste/save.
7. **Performance risk & regression prevention:** Large bitmap clipboard read blocking UI thread. Decode PNG/TIFF on `spawn_blocking` and stream directly to temp file.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Remote/SSH image paste uploads via RPC binary channel (T18).
9. **Size & dependencies:** M | Deps: T05, T73.

#### T68. Port power monitor, keep-awake blockers, and WSL host awake

1. **ID & Title:** T68 — Port power monitor, keep-awake blockers, and WSL host awake
2. **Current Orca code:** `src/main/power` (2,488 lines, 20 files), `native/windows-power` (138 lines, 2 files)
3. **What it does today:** Tracks system sleep/wake/lid/battery events, holds keep-awake assertions while agents/automations run (respecting team policy), and keeps Windows host awake for WSL agents.
4. **Rust replacement:** `orca-os::power`: macOS IOKit `IOPMAssertionCreateWithName` + `IORegisterForSystemPower`; Windows `PowerCreateRequest`/`PowerSetRequest` via `windows-sys` (replacing `native/windows-power` N-API addon); Linux logind D-Bus `Inhibit` (`zbus`).
5. **How:**
   1. Port lease-based `AwakeBlocker` (multiple independent holds: agent turn, automation, user toggle, WSL host).
   2. Broadcast `SystemResume` event to RPC, tray, SSH reconnect, and automation scheduler.
   3. Release all OS power assertions cleanly on exit/panic.
6. **Expected RAM and CPU effect:** **Estimate:** < 0.2 MiB RAM, 0% idle CPU.
7. **Performance risk & regression prevention:** Leaked assertion draining laptop battery. Use RAII `AwakeGuard` drop handles + unit tests for lease refcounting.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserves Linux lid-sleep assertion and WSL host-agent awake mode gate.
9. **Size & dependencies:** S | Deps: T02, T04.

#### T69. Port deep links (`orca://`), single-instance lock, dialogs, and shell open

1. **ID & Title:** T69 — Port deep links, single-instance lock, dialogs, and shell open
2. **Current Orca code:** `src/main/startup/open-routing` (217 lines), `src/main/startup/profile-startup` (668 lines), `native/windows-registry` (215 lines, 2 files)
3. **What it does today:** Registers `orca://` protocol handler (Windows HKCU, macOS `Info.plist`, Linux `.desktop`), enforces single-instance lock forwarding args/URLs, opens native dialogs, and launches external URLs/folders.
4. **Rust replacement:** `rfd` (native dialogs), `open` crate (scheme-allowlisted URL/file open), `single-instance` / local socket lock (forwards argv/`orca://` URL to running instance), and direct `windows-sys` registry calls (replacing `native/windows-registry` N-API addon).
5. **How:**
   1. Register `orca://` only for packaged desktop launches (never dev/test/serve, matching `orca-protocol-registration.ts`).
   2. Validate `openExternal` schemes (`https:`, `http:`, `mailto:` only; block `file:`/`javascript:`/`cmd:`).
   3. Port macOS `open-url` event handling in GPUI and Windows/Linux second-instance socket forwarding.
   4. Port `Reveal in Finder / Explorer / File Manager`.
6. **Expected RAM and CPU effect:** **Estimate:** < 0.2 MiB RAM.
7. **Performance risk & regression prevention:** Blocking main thread on file dialog. Use `rfd::AsyncFileDialog` exclusively.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Preserves dev/prod profile isolation so dev builds never hijack production `orca://`.
9. **Size & dependencies:** S | Deps: T02, T04.

### O. Reliability, Crash Reporting & Auto-Update

#### T70. Port crash capture (minidumps) and lightweight hang watchdog

1. **ID & Title:** T70 — Port crash capture and lightweight hang watchdog
2. **Current Orca code:** `src/main/crash-reporting` (5,434 lines, 38 files: `capture/`, `minidumps/`, `memory/`, `process-exits/`, `recovery/`, `reports/`, `breadcrumbs/`), `src/main/hang-watchdog` (4,010 lines, 33 files), `src/shared/crash-reporting` (815 lines)
3. **What it does today:** Runs Electron Crashpad locally (no upload server), parses `.dmp` signatures, prunes dumps (128 MiB / 64 dumps cap), tracks breadcrumbs/process exits, and watches for main-thread hangs.
4. **Rust replacement:** `crash-handler` + `minidumper` (local-only `.dmp` capture, same 128 MiB / 64 dump prune budget) + `minidump` crate signature parser + ~200-line tokio heartbeat hang watchdog thread.
5. **How:**
   1. Install panic hook (`std::panic::set_hook`) + `minidumper` out-of-process handler writing local dumps with `O_NOFOLLOW` safety.
   2. Enforce exact pruning limits (`64 MiB` max single dump, `128 MiB` total, `64` files max).
   3. Write breadcrumb ring buffer (`ArrayDeque` of last 64 events) to disk on crash.
   4. Run heartbeat watchdog pinging GPUI main thread every 1 s; write incident marker if stalled > 3 s (do NOT port Electron/AppKit 26 deadlock workarounds).
6. **Expected RAM and CPU effect:** **Estimate:** **1–2 MiB** for minimal crash handler process (replaces Chromium Crashpad + `main-thread-hang-watchdog-entry` worker; saves ~10–15 MiB).
7. **Performance risk & regression prevention:** Watchdog overhead during idle. Use `condvar::wait_timeout` (1 Hz wakeup, < 0.01% CPU); test simulated panic + forced abort dump capture.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same dump format across mac/linux/windows.
9. **Size & dependencies:** M | Deps: T04, T06.

#### T71. Port cross-platform auto-updater

1. **ID & Title:** T71 — Port cross-platform auto-updater
2. **Current Orca code:** `src/main/updater` (12,103 lines, 78 files: `lifecycle/`, `linux-package/`, `mac-install/`, `windows-bridge-onehop/`, `releases/`, `nudges/`, `rollout/`), `native/macos-shipit-scheduling` (95 lines), `src/shared/updater` (881 lines)
3. **What it does today:** Checks release feeds (stable/rc/hourly/adhoc), downloads updates via patched `electron-updater` (6.8.12), verifies signatures, handles macOS ShipIt deferred restart, Linux deb/rpm/AppImage installs, and Windows NSIS upgrades.
4. **Rust replacement:** `orca-os::updater` using `reqwest` + `ed25519-dalek` signature verification + `sha2` + atomic platform installer helpers (remove `electron-updater` + `native/macos-shipit-scheduling`).
5. **How:**
   1. Keep separate channel feeds (`stable`, `rc`, `orca-hourly`, `orca-adhoc`), rollout gating, and update nudge UX.
   2. Verify Ed25519 signature + SHA-256 checksum on every downloaded artifact before staging.
   3. **macOS:** extract signed `.app` bundle to staging sibling, verify `codesign --verify --strict`, swap atomically on quit/restart via tiny detached helper (never touch `daemon-host/macos/terminal-host-<cdhash>` so TCC grants survive).
   4. **Windows:** launch signed NSIS/MSI installer on quit; preserve `%LOCALAPPDATA%` daemon host copy.
   5. **Linux:** atomic AppImage swap or `pkexec`/package-manager diagnostic for deb/rpm.
   6. Coordinate `orca-daemon` handover (T13) and `serve-update-handoff` cleanly on restart.
6. **Expected RAM and CPU effect:** Eliminates `electron-updater` bundled module (~1,250 JS files that froze cold Windows Defender scans!). **Estimate:** **0 MiB** idle RAM (runs only on check timer).
7. **Performance risk & regression prevention:** Broken update bricking install or losing terminal sessions. Test full download-verify-swap-rollback cycle in VM for macOS, Linux AppImage, and Windows NSIS.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Respect `docs/agents-md-refs/macos-daemon-tcc-attribution.md` on macOS and Windows dual publisher certificate bridge (`SignPath Foundation` + `Lovecast Inc. d/b/a Stably AI`).
9. **Size & dependencies:** L | Deps: T04, T13, T31, T81.

#### T72. Port uninstall, preflight, environment doctor, and macOS permissions

1. **ID & Title:** T72 — Port uninstall, preflight, environment doctor, and macOS permissions
2. **Current Orca code:** `src/main/uninstall` (1,016 lines), `src/main/preflight` (1,419 lines), `src/main/environment-doctor` (726 lines), `src/main/macos-permissions` (637 lines), `src/main/macos-update-requirement` (64 lines), `src/main/environment-providers` (417 lines), `src/main/local-builds` (553 lines), `src/shared/uninstall` (153 lines), `src/renderer/src/components/macos-update-requirement` (276 lines)
3. **What it does today:** Checks startup prerequisites, diagnoses shell/git/rg/keyring/WSL/SSH health, monitors macOS TCC/Full Disk Access grants (app vs terminal host separately), enforces minimum macOS version, and runs clean uninstall.
4. **Rust replacement:** `orca-os::doctor` + `orca-os::macos_permissions` (using `objc2` / `tcc` probes without spawning lingering `log stream` orphans).
5. **How:**
   1. Port startup preflight checks (writable data dir, OS version floor, glibc floor info, WebView2 presence on Windows, WebKitGTK presence on Linux).
   2. Port macOS FDA check reporting app vs `Orca Agents` terminal host status separately.
   3. Port clean uninstall routine (stopping launchd/daemon jobs, removing optional CLI symlink, preserving user repos).
   4. Port environment-doctor diagnostic report exporter.
6. **Expected RAM and CPU effect:** **Estimate:** **0 MiB** idle RAM (on-demand checks).
7. **Performance risk & regression prevention:** Startup preflight blocking first paint. Defer non-fatal doctor checks until after window opens.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Reports WSL/SSH/git versions cleanly.
9. **Size & dependencies:** M | Deps: T04, T05, T13.

### P. GPUI Desktop UI

#### T73. Build GPUI app shell, window management, and design system primitives (`orca-ui`)

1. **ID & Title:** T73 — Build GPUI app shell, window management, and design system primitives
2. **Current Orca code:** `src/main/window` (19,938 lines, 164 files), `src/main/startup` (17,535 lines, 163 files), `src/renderer/src/app-shell` (9,705 lines), `src/renderer/src/components/ui` (7,716 lines, 76 files), `src/renderer/src/store` (125,842 lines, 997 files), `src/renderer/src/hooks` (24,447 lines), `src/renderer/src/components/dashboard-popout`, `src/renderer/src/components/window-ownership`, `src/renderer/src/startup` (627 lines), `src/renderer/src/components/shared` (1,262 lines), `src/renderer/src/components/dismiss` (534 lines), `src/renderer/src/components/icons` (321 lines), `src/renderer/src/components/error-boundaries` (125 lines), `src/renderer/src/components/workspace-space` (249 lines), `src/shared/app-lifecycle` (807 lines), `src/shared/ui-chrome` (783 lines), `src/shared/agent-icons` (0 code (40 assets))
3. **What it does today:** Manages Electron main/popout/space windows, visual lifecycle, splash/startup, Radix/shadcn UI primitives, Tailwind styling, and Zustand renderer store.
4. **Rust replacement:** `orca-ui` + `orca-app` built on **GPUI** (`gpui::Application`, `cx.open_window`, `Entity<T>` reactive state, component primitives mirroring `docs/STYLEGUIDE.md`).
5. **How:**
   1. Implement monochrome design-system primitives matching `docs/STYLEGUIDE.md`: `Button` (`default`, `secondary`, `outline`, `ghost`, `ghost-inset`, `link`, `destructive`), `Input`, `Select`, `Popover`, `DropdownMenu`, `ContextMenu`, `Dialog` (including `surface="security"`), `Tooltip`, `Badge`, `Toast`, `SettingsGroup`, `PaneCard`, `ShortcutKeyCombo`, sleek scrollbar.
   2. Implement shell chrome: `--shell-frame`, rounded hairline workspace card, 1 px `--split-divider` seams, pill tabs (`h-pill`), macOS traffic-light gutter padding (`titlebar-traffic-light-pad`).
   3. Port multi-window management (main window, pop-out dashboard window, space window, floating always-on-top terminal window) with geometry persistence.
   4. Replace Zustand subscriptions with fine-grained GPUI `Entity` observations (matching `src/renderer/src/store/AGENTS.md` per-ID update discipline).
6. **Expected RAM and CPU effect:** **Core architectural win.** Removes Chromium main+GPU+renderer baseline (**241 + 221 + 280 = ~742 MiB**!). **Estimate:** bare GPUI shell + design tokens idle at **~25–45 MiB** RSS on macOS arm64.
7. **Performance risk & regression prevention:** First-frame compile/shader hitch or layout thrashing on resize. Pre-warm GPUI Metal/Vulkan pipelines, avoid allocating inside `render()`, and gate: startup to first painted shell ≤ **300 ms**; resize at **120 fps** macOS / **60 fps** Linux & Windows.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Native window decorations / CSD per OS; `Geist` font + Lucide SVG icons bundled cleanly; reduced-motion setting respected.
9. **Size & dependencies:** XL | Deps: T01, T02, T03, T04, T29.

#### T74. Build sidebar, app rail, tab bar, tab groups, status bar, and command palette

1. **ID & Title:** T74 — Build sidebar, app rail, tab bar, tab groups, status bar, and command palette
2. **Current Orca code:** `src/renderer/src/components/sidebar` (118,391 lines), `src/renderer/src/components/right-sidebar` (102,007 lines), `src/renderer/src/components/status-bar` (35,986 lines), `src/renderer/src/components/tab-bar` (23,067 lines), `src/renderer/src/components/tab-group` (7,195 lines), `src/renderer/src/components/app-rail` (3,685 lines), `src/renderer/src/components/worktree-jump` (9,192 lines), `src/renderer/src/components/cmd-j` (4,422 lines), `src/renderer/src/components/new-workspace` (13,956 lines), `src/renderer/src/components/host-picker`, `src/renderer/src/lib/workspace` (37,340 lines), `src/renderer/src/lib/pane-manager` (19,304 lines), `src/renderer/src/components/repo` (3,558 lines), `src/renderer/src/components/worktree-creation` (2,108 lines), `src/renderer/src/components/file-actions` (1,973 lines), `src/renderer/src/components/rail-page` (1,213 lines), `src/renderer/src/components/source-control` (604 lines), `src/renderer/src/components/workspace-emoji` (566 lines), `src/renderer/src/components/pane-resize` (557 lines), `src/renderer/src/components/ports` (426 lines), `src/renderer/src/components/wsl-host-mark` (99 lines), `src/shared/palette-match` (2,223 lines), `src/shared/new-workspace` (1,368 lines), `src/shared/workspace-view` (738 lines), `src/shared/workspace-cards` (603 lines), `src/shared/status-bar` (207 lines), `src/shared/new-tab-menu` (120 lines)
3. **What it does today:** Provides the primary IDE navigation: project/workspace tree (virtualized), drag-and-drop tabs and split groups, right sidebar (files/git/ports/changes), status bar, `Cmd+J`/quick-jump palette, host picker, and new-workspace modal.
4. **Rust replacement:** GPUI `uniform_list` / virtualized tree views + drag-and-drop layout tree + `nucleo` fuzzy palette.
5. **How:**
   1. Build virtualized left sidebar (host badges, project groups, git/folder workspaces, unread/agent status dots, collapse state).
   2. Build pane-group tab bar with pill tabs, drag-to-split/reorder, focus dimming, and overflow menu.
   3. Build right sidebar with file explorer (T26), source-control panel (T23), ripgrep search (T27), and ports (T28).
   4. Build status bar (host indicator, branch/git summary, running agents, background tasks, updates).
   5. Build `Cmd+J` / worktree-jump fuzzy palette using `nucleo` (< 1 ms match on 10k items).
6. **Expected RAM and CPU effect:** Eliminates massive React fiber tree + `@dnd-kit` + `@tanstack/react-virtual` overhead (~40–70 MiB). **Estimate:** **~5–10 MiB** for full shell chrome with 200 workspaces.
7. **Performance risk & regression prevention:** O(N) sidebar re-render on agent status ticks. Use `uniform_list` and per-ID entity observation; benchmark 500 workspaces + 20 active agent spinners (target: < 2 ms frame time, ≤ 1% idle CPU).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Mac `⌘` vs Linux/Windows `Ctrl+` shortcut chips. Distinct icons/badges for git worktrees, folder workspaces, WSL, and SSH hosts.
9. **Size & dependencies:** XL | Deps: T15, T23, T26, T27, T28, T29, T30, T66, T73.

#### T75. Build code editor and diff viewer in GPUI

1. **ID & Title:** T75 — Build code editor and diff viewer in GPUI
2. **Current Orca code:** `src/renderer/src/components/editor` (91,985 lines, 758 files), `src/renderer/src/lib/editor` (12,796 lines), `src/renderer/src/lib/monaco-languages` (3,784 lines), `src/renderer/src/lib/syntax-highlighting` (1,010 lines), `src/renderer/src/components/diff-comments` (3,484 lines), `config/patches/monaco-editor@0.55.1.patch`, `src/shared/editor` (759 lines), `src/shared/editor-language` (285 lines), `src/shared/file-review` (280 lines)
3. **What it does today:** Hosts Monaco Editor (with Vim mode via `monaco-vim`), `@pierre/diffs` + Shiki/tree-sitter/oniguruma syntax highlighting, combined diff review view, and inline diff comments.
4. **Rust replacement:** **Rope-backed GPUI text editor** (`ropey` + `tree-sitter` incremental highlighting + optional minimal Vim modal state machine) + virtualized split/unified diff viewer reusing `similar` (T23). (Alternative: evaluate extracting Zed's `editor`/rope design patterns without dragging in all of Zed.)
5. **How:**
   1. Implement `Buffer` backed by `ropey::Rope` with undo/redo tree, line wrapping option, multi-cursor basics, find/replace, dirty state, save-on-cmd-s, and external file-change conflict detection (T25).
   2. Add incremental `tree-sitter` highlighting (lazy-load grammars on demand only for opened languages — never preload 50 grammars at startup).
   3. Build unified and side-by-side combined diff viewer with virtualized hunk scrolling, syntax highlighting, intra-line highlights, stage/unstage/discard hunk actions, and inline diff comments.
   4. Add lightweight Vim normal/insert/visual/command mode toggle (optional Phase 3b).
6. **Expected RAM and CPU effect:** Eliminates Monaco + Shiki/Oniguruma + web worker bundles (**~60–120 MiB** saved when editor/diff panes open!). **Estimate:** **3–10 MiB** for 5 open files + 5k-line diff.
7. **Performance risk & regression prevention:** Huge file (> 10 MB) or 5k-line combined diff lag. Use `ropey` O(log N) edits, cap tree-sitter parse time per frame (incremental), virtualize diff rows; benchmark 5k-line combined diff open ≤ **150 ms**, typing latency p99 ≤ **6 ms**.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Detect CRLF vs LF line endings and preserve on save. Works over SSH/WSL via T26.
9. **Size & dependencies:** XL | Deps: T03, T23, T25, T26, T73.

#### T76. Build native chat, recovery, and markdown UI in GPUI

1. **ID & Title:** T76 — Build native chat, recovery, and markdown UI in GPUI
2. **Current Orca code:** `src/renderer/src/components/native-chat` (164,326 lines, 1,212 files), `src/renderer/src/components/native-chat-recovery` (4,864 lines), `src/renderer/src/components/comment-markdown` (3,380 lines), `src/renderer/src/components/agent` (14,681 lines), `src/renderer/src/lib/agent-session` (30,772 lines), `src/shared/markdown` (3,695 lines), `src/shared/attachment-text` (518 lines), `src/renderer/src/components/agent-session-continuation` (511 lines), `src/renderer/src/components/agent-command-failure` (415 lines), `src/renderer/src/components/agent-workspace-trust` (25 lines), `src/renderer/src/components/notes` (100 lines), `src/renderer/src/components/orchestration` (89 lines)
3. **What it does today:** Renders streaming agent conversations, rich markdown/GFM/math (KaTeX)/code blocks/tables/diagrams, tool-call cards, approval security cards, composer (Tiptap/ProseMirror), file/image/@-mention attachments, recovery view, and inline Orca visuals.
4. **Rust replacement:** GPUI virtualized transcript list + `pulldown-cmark` AST renderer + `tree-sitter` code block highlighting + custom composer (`ropey` + `@`-mention popup) + optional `wry` mini-frame **only** for interactive HTML chat visuals (`orca-chat-visuals`).
5. **How:**
   1. Render markdown incrementally (cache parsed AST per message; re-parse only the trailing streaming message!).
   2. Render tables, lists, blockquotes, links, inline code, and syntax-highlighted fenced blocks natively in GPUI; render LaTeX math via `typst`/math font layout or lightweight SVG rasterizer (`usvg`/`resvg`).
   3. Build tool-call collapsible cards, diff previews, approval cards (`SecuritySurface` styling per `docs/STYLEGUIDE.md`), and recovery banner.
   4. Build composer with multi-line input, history, drag/paste images (T67), `@` file/workspace mentions, and dictation button (T59).
   5. Keep native chat visual scale/color rules from `docs/styleguide/native-chat.md`.
6. **Expected RAM and CPU effect:** Replaces Tiptap/ProseMirror + React-markdown + remark/rehype + KaTeX + Shiki (**~50–100 MiB** saved in renderer). **Estimate:** **5–12 MiB** for an active 1,000-message chat.
7. **Performance risk & regression prevention:** Quadratic markdown re-parsing on long streaming replies (`bench:renderer-quadratic-scans` equivalent). Parse only the active streaming block incrementally and cache completed blocks; benchmark streaming 500 tokens/s at < 2 ms/frame.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same message list handles local, SSH, and WSL agents.
9. **Size & dependencies:** XL | Deps: T03, T47, T50, T59, T67, T73, T75.

#### T77. Build bots, automations, activity, task-page, and PR-page UI

1. **ID & Title:** T77 — Build bots, automations, activity, task-page, and PR-page UI
2. **Current Orca code:** `src/renderer/src/components/bots` (137,750 lines, 885 files), `src/renderer/src/components/task-page` (41,621 lines), `src/renderer/src/components/automations` (32,135 lines), `src/renderer/src/components/activity` (16,090 lines), `src/renderer/src/components/github-item-dialog` (10,253 lines), `src/renderer/src/components/pull-request-page` (9,069 lines), `src/renderer/src/components/github-project` (7,677 lines), `src/renderer/src/components/github` (7,382 lines), `src/renderer/src/components/gitlab-item-dialog` (2,607 lines), `src/renderer/src/components/gitlab` (223 lines), `src/shared/bot-mascots` (0 code (105 assets))
3. **What it does today:** Provides bot management/rooms/share dialogs, automation schedule editor/run logs, activity inbox, GitHub/GitLab/Jira/Linear task & PR pages, and project boards.
4. **Rust replacement:** GPUI views reusing `orca-ui` primitives (T73), virtualized lists, and markdown viewer (T76).
5. **How:**
   1. Build bots list, room view, open-questions queue, linked workers, and bot-share invite/device admin modal.
   2. Build automations list, cron/trigger editor, and run history log viewer.
   3. Build unified activity feed with unread filters and quick jump.
   4. Build provider-agnostic PR/MR review page (overview, checks, rerun failed checks, conversation, diff tab reusing T75) and task/issue dialogs (GitHub, GitLab, Jira, Linear).
6. **Expected RAM and CPU effect:** **Estimate:** **~3–8 MiB** when open, lazy-dropped when navigated away.
7. **Performance risk & regression prevention:** Huge PR pages (500+ comments) or bot feeds lagging scroll. Use `uniform_list` virtualization and lazy comment expansion.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Provider-agnostic naming per `docs/agents-md-refs/git-workflow.md`.
9. **Size & dependencies:** XL | Deps: T24, T51, T52, T56, T73, T75, T76.

#### T78. Build settings, onboarding, skills, plugins, integrations, and accounts UI

1. **ID & Title:** T78 — Build settings, onboarding, skills, plugins, integrations, and accounts UI
2. **Current Orca code:** `src/renderer/src/components/settings` (152,296 lines, 1,077 files), `src/renderer/src/components/plugins` (22,610 lines), `src/renderer/src/components/feature-wall` (14,388 lines), `src/renderer/src/components/skills` (14,141 lines), `src/renderer/src/components/onboarding` (7,995 lines), `src/renderer/src/components/feature-tips` (7,521 lines), `src/renderer/src/components/integrations` (4,690 lines), `src/renderer/src/components/contextual-tours` (3,088 lines), `src/renderer/src/components/languages` (2,765 lines), `src/renderer/src/components/provider-accounts` (2,337 lines), `src/renderer/src/components/agent-cli-update` (1,839 lines), `src/renderer/src/components/setup-guide` (1,383 lines), `src/renderer/src/components/managed-runtime` (1,067 lines), `src/renderer/src/components/orca-profiles` (874 lines), `src/renderer/src/components/network` (529 lines), `src/renderer/src/components/unexpected-signout` (302 lines), `src/renderer/src/components/machine-identity` (105 lines), `src/renderer/src/components/script-editor` (47 lines), `src/shared/feature-education` (1,816 lines), `src/shared/onboarding` (60 lines), `resources/onboarding` (37 files)
3. **What it does today:** Renders all settings categories (`SettingsGroup`, max 720 px column), onboarding wizard, skills browser, plugin catalog/consent dialogs, integration connectors, provider accounts, language picker, and CLI updater UI.
4. **Rust replacement:** Data-driven GPUI settings renderer (schema -> `SettingsGroup` rows) + focused modal/page views.
5. **How:**
   1. Define declarative `SettingsSection` / `SettingsRow` schema to replace repetitive React boilerplate (cuts ~152k lines dramatically).
   2. Enforce `docs/STYLEGUIDE.md` Settings density rules (720 px max column, 32 px side gutters, 44 px min row, 28 px selects, leading fold arrows).
   3. Use `DialogContent surface="security"` equivalent for plugin provenance/approval and trust decisions.
   4. Build provider accounts, skills, integrations, onboarding, and language views.
6. **Expected RAM and CPU effect:** **Estimate:** **~2–4 MiB** when open, lazy-dropped on close.
7. **Performance risk & regression prevention:** Loading all settings assets (feature-wall videos/images) at boot. Lazy-load onboarding/feature-wall assets only when visible.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Hide OS-irrelevant toggles dynamically (e.g., WSL on macOS/Linux, macOS TCC on Windows).
9. **Size & dependencies:** XL | Deps: T03, T07, T42, T46, T52, T53, T55, T57, T66, T73.

#### T79. Build stats, artifacts, workspace-cleanup, WSL-move, dashboard, and mobile-pairing UI

1. **ID & Title:** T79 — Build stats, artifacts, workspace-cleanup, WSL-move, dashboard, and mobile-pairing UI
2. **Current Orca code:** `src/renderer/src/components/dashboard` (7,476 lines), `src/renderer/src/components/workspace-cleanup` (7,002 lines), `src/renderer/src/components/wsl-move` (5,767 lines), `src/renderer/src/components/mobile` (5,604 lines), `src/renderer/src/components/stats` (4,675 lines), `src/renderer/src/components/artifacts` (4,049 lines), `src/renderer/src/components/wsl-drive-project` (2,109 lines), `src/renderer/src/components/maintenance`, `src/renderer/src/components/macos-permissions`, `src/renderer/src/components/crash-report`, `src/renderer/src/components/ssh-host-form`, `src/renderer/src/components/ssh-host-recovery`, `src/renderer/src/components/sparse`, `src/renderer/src/components/perf-notices` (796 lines), `src/renderer/src/components/runtime-access` (685 lines), `src/renderer/src/components/ssh-authentication` (234 lines), `src/renderer/src/components/wsl-host-stopped` (192 lines), `src/shared/workspace-cleanup` (1,446 lines)
3. **What it does today:** Provides usage dashboards/charts, artifact viewer, disk-space cleanup wizard, WSL project mover, mobile QR pairing screen, crash-report viewer, SSH host form/recovery, and sparse checkout UI.
4. **Rust replacement:** GPUI pages using simple native vector bar/line charts (no Chart.js/ECharts) + QR rendering via `qrcode` crate drawn as GPUI quads.
5. **How:**
   1. Render mobile pairing QR code directly from `qrcode` module matrix as crisp vector quads.
   2. Build lightweight usage stats charts using GPUI canvas painting.
   3. Port workspace cleanup, WSL move/drive-project wizards (Windows only), SSH host form/recovery, artifacts, and crash-report viewer.
   4. Do **not** port `pet` or `star-nag` (see Section 6).
6. **Expected RAM and CPU effect:** **Estimate:** **~1–3 MiB** when open.
7. **Performance risk & regression prevention:** Chart redraw cost. Cache chart geometry unless data or bounds change.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** QR pairing verified end-to-end with real Expo `mobile/` app. WSL UI Windows-only.
9. **Size & dependencies:** L | Deps: T10, T18, T30, T33, T34, T46, T70, T72, T73.

### Q. CLI, Packaging, Cutover & Electron Removal

#### T80. Build native Rust `orca` CLI binary (`clap`)

1. **ID & Title:** T80 — Build native Rust `orca` CLI binary
2. **Current Orca code:** `src/cli` (606 files, 80,980 lines — excluding eval harnesses `bot-orchestration-eval` 6,142 lines and `bot-automation-eval` 5,021 lines), `native/windows-cli-launcher` (538 lines, 5 files), `src/cli/runtime` (8,931 lines), `src/cli/workspaces` (4,301 lines), `src/cli/hosts` (2,171 lines), `src/cli/browser` (2,015 lines), `src/cli/google` (1,921 lines), `src/cli/linear` (1,842 lines), `src/cli/accounts` (1,791 lines), `src/cli/agents` (1,554 lines), `src/cli/discovery` (1,443 lines), `src/cli/terminals` (1,334 lines), `src/cli/workspace-selection` (1,015 lines), `src/cli/arguments` (867 lines), `src/cli/projects` (807 lines), `src/cli/slack` (805 lines), `src/cli/windows` (719 lines), `src/cli/server` (646 lines), `src/cli/jira` (631 lines), `src/cli/chat-apps` (546 lines), `src/cli/files` (540 lines), `src/cli/output` (437 lines), `src/cli/dispatch` (392 lines), `src/cli/references` (326 lines), `src/cli/webhooks` (288 lines), `src/cli/artifacts` (268 lines), `src/cli/profiles` (218 lines), `src/cli/tab-reference` (157 lines), `src/cli/screenshots` (96 lines), `src/cli/speech` (66 lines), `src/cli/lark` (10 lines), `src/shared/cli` (367 lines)
3. **What it does today:** Node CLI (`out/cli/index.js`) exposing all `orca` subcommands (workspaces, terminals, orchestration, bots, automations, plugins, skills, browser, computer, mcp, google, linear, accounts, hosts, server, files, profiles, windows, emulator, session-search, artifacts, webhooks).
4. **Rust replacement:** `orca-cli` binary built with `clap` v4 + `orca-rpc` client (T16/T17). Reuse `native/windows-cli-launcher` patterns (minimal PE, `panic = "abort"`, `opt-level = "z"`) so Windows EDR stays clean.
5. **How:**
   1. Generate CLI command definitions from `src/cli/specs` (6,780 lines) so flags, JSON output, and exit codes stay identical.
   2. Connect to running desktop app or `orcad` over Unix socket / Named Pipe / SSH.
   3. Preserve `orca serve` stdout readiness contract (`serve-pairing-readiness.ts`).
   4. Ship fast single binary (~5–10 MB) — eliminates Node startup + `build:cli:bun-aot`.
6. **Expected RAM and CPU effect:** CLI cold start drops from ~150–400 ms (Node) to **~5–15 ms** (Rust). **Estimate:** **~3–6 MiB** transient RSS per CLI invocation (important when agents call `orca` in loops).
7. **Performance risk & regression prevention:** Binary bloat hurting spawn speed. Keep `orca-cli` separate from `orca-ui`/`gpui` so it never links GPU/windowing libs; enforce CI startup check (`orca --version` < 15 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same CLI works inside native terminals, WSL, and SSH hosts. Preserve `windows-cli-launcher` OriginalFilename = `orca.exe`.
9. **Size & dependencies:** XL | Deps: T02, T16, T17, T31.

#### T81. Build cross-platform packaging, signing, notarization, and CI

1. **ID & Title:** T81 — Build cross-platform packaging, signing, notarization, and CI
2. **Current Orca code:** `config/electron-builder.config.cjs` (1,379 lines), `config/scripts/desktop-distribution/`, `config/scripts/native-build/`, `.github/workflows/rust-native.yml`, `Casks` (0 code (2 assets)), `config/nsis` (4 `.nsh` scripts), `config/docker` (6 smoke dirs), `config/scripts/release` (4,945 lines), `config/scripts/ci` (4,815 lines), `resources/build` (entitlements + icons), `resources/app-icons`, `resources/icon-source`, `resources/licenses`, `resources/darwin`, `resources/linux`, `resources/win32`
3. **What it does today:** Packages Electron bundles (DMG/zip, NSIS, AppImage/deb/rpm), builds native addons, signs/notarizes macOS with entitlements and stable `LC_UUID`, signs Windows via SignPath/Azure, and verifies glibc 2.31 floor.
4. **Rust replacement:** Lightweight Rust/shell packaging pipeline (no `electron-builder`, no `app.asar`, no `@electron/rebuild`, no `@electron/osx-sign`).
5. **How:**
   1. **macOS:** Assemble `Orca.app` (`Contents/MacOS/orca-app`, `orca-cli`, `orcad`, `orca-terminal-host`, `orca-provider-exec`, `rg`, `skills/`, `native-chat-visuals/`, `Info.plist` with `orca://`, `NSMicrophoneUsageDescription`, folder usage strings). Sign with `codesign` keeping `com.stablyai.orca` identifier and TN3179 `LC_UUID`, notarize with `xcrun notarytool`, build DMG/zip.
   2. **Windows:** Build signed NSIS (or WiX MSI) installing `orca-app.exe`, `orca.exe`, `orcad.exe`, `orca-terminal-host.exe`, `orca-agent-hook.exe`, `rg.exe`, `windows-cli-launcher`, WebView2 bootstrapper check. Dual-cert compatibility per `electron-builder.config.cjs`.
   3. **Linux:** Build inside Ubuntu 20.04 container (`glibc <= 2.31` verification check). Emit AppImage, `.deb` (deps: `libwebkit2gtk-4.1-0`, `libsecret-1-0`, `libnotify4`, `xdg-utils`, `libgtk-3-0`), and `.rpm`.
   4. Keep CI running `cargo clippy --all-targets --locked -- -D warnings`, `cargo nextest`, glibc check, and bundle-size + idle-RAM benchmarks.
6. **Expected RAM and CPU effect:** **Estimate:** Installer size drops from ~200–350 MB (Electron + Chromium + Node) to **~35–75 MB** (excluding optional on-demand `chrome-headless-shell` / Whisper models).
7. **Performance risk & regression prevention:** Broken TCC grants, broken `orca://`, missing WebKitGTK/WebView2, or glibc > 2.31 startup crash. Run automated smoke install + headless launch checks on clean macOS, Ubuntu 20.04, and Windows runners.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Must build release artifacts for mac arm64/x64, Linux x64/arm64, Windows x64/arm64.
9. **Size & dependencies:** L | Deps: T31, T71, T72, T80.

#### T82. Electron/Node removal, web-client decision, and final parity gate

1. **ID & Title:** T82 — Electron/Node removal, web-client decision, and final parity gate
2. **Current Orca code:** `src/main/`, `src/renderer/`, `src/preload/`, `src/shared/`, `src/cli/`, `src/wsl-guest/`, `src/packages/process-host/`, `electron.vite.config.ts`, `config/patches/`, `config/dark-build-switches.cjs`, `src/renderer/src/web` (14,782 lines), `src/shared/mobile-web-bundle` (458 lines), `src/shared/web-client` (57 lines)
3. **What it does today:** Houses the entire Electron desktop codebase plus a browser-served web client (`src/renderer/src/web`, `build:web-from-renderer`).
4. **Rust replacement:** Delete Electron/Node desktop code after parity sign-off. Decide explicitly whether to keep a slim static web client (`src/renderer/src/web`) talking to `orcad-rs` (zero desktop RAM cost) or retire it too.
5. **How:**
   1. Run the 10-run, 120 s idle macOS arm64 benchmark protocol (matching the **805.5 MiB** baseline) plus Linux/Windows checks.
   2. Verify all Phase 5 gates: idle RAM ≤ **200 MiB** (all features on), startup ≤ **400 ms**, key-to-glyph p99 ≤ **8 ms**, 120 fps scroll, Lightpanda/`chrome-headless-shell` idle reaper returns to 0 MiB after 60–120 s, mobile Expo app unchanged, SSH/WSL/folder workspaces passing.
   3. Confirm zero Electron, Chromium, Node, Bun, or `.node` addon artifacts exist inside the release bundle.
   4. Remove Electron deps, `electron.vite.config.ts`, `src/preload`, `src/main/ipc`, `config/patches/`, and superseded JS source dirs. Keep `mobile/` and `cloud/` untouched.
6. **Expected RAM and CPU effect:** Confirms full target realization: **805.5 MiB -> ≤ 200 MiB** (**≥ 75% idle RAM reduction**; realistic target **~80–160 MiB** typical idle with GPUI + `orcad` + `orca-terminal-host` and browser idle).
7. **Performance risk & regression prevention:** Premature deletion before parity causes feature regressions. Require side-by-side golden-journey sign-off across local, SSH, WSL, folder workspace, and mobile before removing the Electron branch.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Final release gate covers macOS, Linux, Windows, SSH, WSL, folder workspaces, and unchanged Expo `mobile/`.
9. **Size & dependencies:** M | Deps: T19, T74–T81.

---

### R. Shared Agent State & E2E Verification

#### T83. Port golden E2E journey verification harness

1. **ID & Title:** T83 — Port golden E2E journey verification harness
2. **Current Orca code:** `tests/e2e/golden-journeys` (25 files, 4,828 lines; covers worktree create/switch, file open/edit/save, source-control commit/diff, agent TUI launch, shell-after-agent-exit, tab-bar agent launch, fresh-profile terminal, multi-window, pi keepalive restart, POSIX profile index fsync, GitHub tasks clear-search, and shell command)
3. **What it does today:** Runs Playwright Electron E2E specs verifying Orca's critical user journeys against a packaged or dev desktop build.
4. **Rust replacement:** Automated E2E harness driving the Rust `orca-app` binary via `orca-cli` RPC + OS accessibility/input or GPUI test driver (`#[gpui::test]` headless checks for layout/state + smoke runner binary on mac/linux/windows CI).
5. **How:**
   1. Start in Phase 2 with `golden-fresh-profile-terminal`, `golden-shell-command`, `golden-agent-tui-launch`, and `golden-shell-after-agent-exit`.
   2. Add `golden-worktree-create-switch`, `golden-file-open-edit-save`, `golden-source-control-commit`, and `golden-source-control-open-diff` in Phase 3.
   3. Add `golden-multi-window`, `golden-pi-keepalive-restart`, `golden-posix-profile-index-fsync`, `golden-tab-bar-agent-launch`, and `golden-github-tasks-clear-search` in Phase 4/5.
   4. Keep the harness headless with `ORCA_BACKGROUND_LAUNCH=1` so it never steals desktop focus.
6. **Expected RAM and CPU effect:** **0 MiB** shipping runtime cost (test-only harness; removes Playwright/Chromium CI overhead once Electron retires).
7. **Performance risk & regression prevention:** Slow or flaky E2E runs hide regressions. Record startup time, idle RSS, and step durations in every run; fail CI on Phase 1–5 budget regressions.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Run core journeys on macOS, Linux (Xvfb/headless), and Windows, plus one SSH and one WSL smoke journey.
9. **Size & dependencies:** L | Deps: T15, T73, T74, T80 (full suite gated at T82).

#### T84. Port shared agent status, OSC program-status projector, and attention policy

1. **ID & Title:** T84 — Port shared agent status, OSC program-status projector, and attention policy
2. **Current Orca code:** `src/shared/agent-status` (184 files, 18,988 lines), `src/shared/program-status` (12 files, 1,250 lines), `src/renderer/src/attention` (26 files, 2,855 lines)
3. **What it does today:** Defines unified agent lifecycle states, approval/child-work/activity-mark contracts, OSC terminal program-status projection, and attention acknowledgement/auto-ack rules shared by backend, renderer, CLI, and mobile.
4. **Rust replacement:** `orca-agents::status` pure state-machine crate (no IO) feeding T12 (OSC scanner), T45 (hooks), T50 (orchestration), T64 (notifications), T65 (dock badge), T74 (sidebar dots), and T17 (RPC wire format).
5. **How:**
   1. Port `agent-status` contracts (`identity`, `lifecycle`, `approval`, `child-work`, `activity-marks`) as typed Rust enums/structs with serde wire parity.
   2. Port `program-status/osc-scanner` and `agent-status-projector` directly onto the `alacritty_terminal` OSC handler (T12).
   3. Port `attention` policy and auto-ack surface rules so focusing a pane/tab/workspace clears unread state consistently across desktop notifications and mobile push.
   4. Add table-driven state-transition invariant tests covering concurrent hook + OSC + exit updates.
6. **Expected RAM and CPU effect:** **Estimate:** **< 1 MiB** RAM (replaces duplicated TS status graphs across main and renderer). Zero regex scanning of terminal streams in JS.
7. **Performance risk & regression prevention:** Status flap storms triggering O(N) UI redraws. Coalesce transitions per `(workspace_id, session_id)` and emit per-ID deltas only; benchmark 10k status events/s (target: < 5 ms CPU).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Same status schema runs on local, SSH (`orcad`), and WSL hosts; keeps mobile notification badges and status pills wire-compatible.
9. **Size & dependencies:** L | Deps: T02, T12, T41.

#### T85. Port shared agent launch catalog, choices, and environment builder

1. **ID & Title:** T85 — Port shared agent launch catalog, choices, and environment builder
2. **Current Orca code:** `src/shared/agent-launch` (171 non-test files, 16,539 non-test lines; 17,340 including 801 lines in `fixtures/`)
3. **What it does today:** Holds the agent CLI launch catalog, model/mode choice schemas, workspace slug helpers, environment assembly, and launch-intent validation shared by desktop, `orcad`, CLI, and mobile.
4. **Rust replacement:** `orca-agents::launch` data-driven catalog (`const`/embedded TOML) + typed environment builder using `orca-core::ProcessHost` PATH rules (T05).
5. **How:**
   1. Export the catalog entries (binary names, flags, supported capabilities, model presets) as validated TOML embedded via `include_str!`.
   2. Port `environment` builder (inheriting clean env, merging account overrides, enforcing Windows 30,720/31,744-char PATH limits without logging PATH contents).
   3. Port `choices` and `contracts` with exact JSON serialization parity for mobile and CLI launch RPCs.
   4. Port `cursor-workspace-slug` and launch-intent validation helpers with golden fixture tests.
6. **Expected RAM and CPU effect:** **Estimate:** **< 0.5 MiB** static catalog memory; removes Zod schema compilation for launch intents in main/renderer.
7. **Performance risk & regression prevention:** Slow launch preflight from repeated PATH/binary probes. Cache resolved CLI paths with TTL and invalidate on PATH/account change; benchmark launch-plan build (target: < 0.2 ms).
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Must distinguish Windows `--shell` vs `--command`, handle WSL path translation, support folder workspaces (no git assumptions), and preserve mobile launch intent JSON.
9. **Size & dependencies:** L | Deps: T02, T05, T41.

#### T86. Decouple mobile dev scripts and RPC goldens from desktop `src/shared`

1. **ID & Title:** T86 — Decouple mobile dev scripts and RPC goldens from desktop `src/shared`
2. **Current Orca code:** `mobile/rpc-foundation` (122 files incl. 118 golden JSON recordings), `mobile/scripts` (41 code files, 6,203 lines — 10 files reference `../../src/shared`, `config/`, or root typecheck helpers)
3. **What it does today:** Mobile mock servers, lag repro scripts, and typecheck scripts import shared TypeScript contracts and helpers directly from the desktop `src/shared/` tree.
4. **Rust replacement:** Generated TypeScript type bundle / JSON Schema snapshot emitted from `orca-core` (`schemars`, T02) inside `mobile/` + CI golden-replay test in `orca-rpc` (T17, T18) consuming `mobile/rpc-foundation/goldens/`.
5. **How:**
   1. Wire `cargo test -p orca-rpc` to replay all 118 golden files in `mobile/rpc-foundation/goldens/` plus `pilot-scenarios.json`.
   2. Move or generate the minimal TS contract types needed by `mock-server-account-state.ts`, `mock-server-forked-chats-scenario.ts`, `mock-server-native-chat-scenario.ts`, `mock-server-rpc-handlers.ts`, `mock-server-session-tabs-fixture.ts`, `mobile-lag-scenario.ts`, and `repro-workspace-picker-lag.ts` into `mobile/`.
   3. Repoint `check-node-tests-typecheck.mjs`, `check-tests-typecheck-ratchet.mjs`, and `mobile-typecheck-compiler.mjs` to mobile-local configs with no dependency on desktop `config/`.
   4. Confirm `mobile/` builds and passes tests in isolation before `T82` deletes `src/shared/`.
6. **Expected RAM and CPU effect:** **0 MiB** desktop runtime cost (build/test decoupling only).
7. **Performance risk & regression prevention:** Wire drift between Rust RPC and Expo mobile breaks mobile silently. Gate CI on all 118 golden recordings passing against `orca-rpc`.
8. **Cross-platform / Remote / WSL / Folder / Mobile:** Protects iOS and Android Expo clients and mobile-web builds against breaking RPC changes.
9. **Size & dependencies:** M | Deps: T02, T17, T18 (must complete before T82).

## 8. Five Biggest Risks

1. **GPUI maturity and OS edge cases (especially Windows, Linux Wayland, IME, and accessibility).** GPUI excels on macOS Metal, but Linux/Windows IME, screen readers, fractional DPI, and multi-window bugs can stall Phase 2/3. Mitigation: stand up T73 + T15 on all 3 OSes in Phase 2 before building T74–T79.
2. **Code editor + diff viewer parity (replacing Monaco + Vim + Shiki + `@pierre/diffs`, 109k+ renderer lines).** Writing a rock-solid rope editor, incremental tree-sitter highlighting, multi-cursor, IME, and large diff review UI in GPUI (T75) is a multi-month project on its own. Mitigation: scope v1 strictly to Orca's core editing/review needs (not full VS Code parity).
3. **Child-webview (`wry`) compositing and z-order over GPUI.** Native OS webviews paint in a separate OS layer above GPUI, which breaks popovers, command palettes, dialogs, and smooth split-divider resizes (T35/T40). Mitigation: prototype z-order hiding/snapshot fallback in a standalone spike before committing T40.
4. **Lightpanda compatibility vs `chrome-headless-shell` fallback churn.** If real-world sites fail too often on Lightpanda, Orca will frequently spin up `chrome-headless-shell`, losing both RAM savings and latency (T36/T37). Mitigation: measure Lightpanda pass rate across top 20 agent browser test sites early and tune the 60–120 s idle reaper.
5. **Massive surface area (4.43M non-test lines across `src/main` + `src/renderer` + `src/shared` + `src/cli`).** A literal 1:1 port of every feature (25+ agent CLIs, 5 git hosts, 6 chat connectors, 152k-line settings UI, 164k-line native chat UI) risks multi-year drift against active Electron development. Mitigation: use data-driven specs (T44, T78), keep existing `native/` helpers (T11, T22, T25, T41, T45, T60), drop dead/low-value code (Section 6), and freeze non-essential Electron churn per subsystem as it migrates.

---

## Appendix A: Coverage Check

Every directory under `src/main` (173), `src/renderer/src` (16), `src/renderer/src/components` (100), `src/shared` (141), `src/cli` (43), `src/packages` (1), `src/wsl-guest` (4), `native` (24), `mobile/src` (49), and `cloud/apps` (6) — **557 directories** in the 10 core source roots below, plus **103 directories** in the 7 extended roots (`mobile`, `mobile/packages`, `cloud`, `cloud/packages`, `config`, `config/scripts`, `resources`) — **660 directories total** — is mapped below. Non-test counts exclude `node_modules`, `dist`, `out`, `target`, `.git`, `.cache`, `.expo`, `build`, `Pods`, `*.d.ts`, `*.test.*`, `*.spec.*`, `__tests__`, `__mocks__`, `fixtures`, and `testdata`.

### Top-Level Items Check

| Item                        | Exists at Repo Root? |                     Count | Mapping                                                                                              |
| --------------------------- | -------------------- | ------------------------: | ---------------------------------------------------------------------------------------------------- |
| `tests/e2e/golden-journeys` | Yes                  |     25 files, 4,828 lines | T83                                                                                                  |
| `Casks/`                    | Yes                  |        2 files, 105 lines | T81                                                                                                  |
| `orca.yaml`                 | Yes                  |           1 file, 4 lines | Not ported (section 6) — repo dev setup; user-workspace parser is `src/shared/workspace-setup` (T29) |
| `src/types/`                | Yes                  | 2 `.d.ts` files, 16 lines | Not ported (section 6)                                                                               |
| `skills/`                   | Yes                  |       11 files, 681 lines | T55                                                                                                  |
| `skill-guides/`             | No                   |                         — | Not present at repo root; actual source is `src/cli/skills/guides` (T55)                             |
| `skill-stubs/`              | No                   |                         — | Not present at repo root; actual source is `src/cli/skills/stubs` (T55)                              |

### `src/main` (173 directories)

| Directory                              |             Non-test Lines | Mapping                                               |
| -------------------------------------- | -------------------------: | ----------------------------------------------------- |
| `src/main/__mocks__`                   | 0 non-test (130 test/mock) | Not ported (section 6)                                |
| `src/main/acp`                         |                     45,029 | T43                                                   |
| `src/main/agent-cli-update`            |                      6,185 | T46                                                   |
| `src/main/agent-hooks`                 |                     28,288 | T45                                                   |
| `src/main/agent-launch`                |                      3,273 | T41                                                   |
| `src/main/ai-vault`                    |                     40,123 | T48                                                   |
| `src/main/ai-vault-search`             |                     11,141 | T49                                                   |
| `src/main/amp`                         |                        422 | T44                                                   |
| `src/main/antigravity`                 |                     28,172 | T43                                                   |
| `src/main/archive`                     |                         97 | T26                                                   |
| `src/main/artifacts`                   |                      1,876 | T62                                                   |
| `src/main/auggie`                      |                         57 | T44                                                   |
| `src/main/automations`                 |                     10,308 | T56                                                   |
| `src/main/avatar-generation`           |                      1,625 | T62                                                   |
| `src/main/azure-devops`                |                      1,494 | T24                                                   |
| `src/main/backend`                     |                      4,981 | T31                                                   |
| `src/main/backend-desktop`             |                      1,473 | T31                                                   |
| `src/main/bitbucket`                   |                      1,389 | T24                                                   |
| `src/main/bots`                        |                     76,020 | T51                                                   |
| `src/main/browser`                     |                    117,746 | T35–T39 (extensions/fixtures: Not ported (section 6)) |
| `src/main/browser-passwords`           |                      2,569 | T38                                                   |
| `src/main/claude`                      |                     38,610 | T42                                                   |
| `src/main/claude-accounts`             |                      7,345 | T42                                                   |
| `src/main/claude-usage`                |                      3,874 | T42                                                   |
| `src/main/cli`                         |                      6,119 | T80                                                   |
| `src/main/cline`                       |                         48 | T44                                                   |
| `src/main/codebuddy`                   |                        125 | T44                                                   |
| `src/main/codex`                       |                     75,159 | T42                                                   |
| `src/main/codex-accounts`              |                      9,004 | T42                                                   |
| `src/main/codex-cli`                   |                        442 | T42                                                   |
| `src/main/codex-usage`                 |                      2,463 | T42                                                   |
| `src/main/command-code`                |                        400 | T44                                                   |
| `src/main/composio`                    |                      2,478 | T53                                                   |
| `src/main/computer`                    |                      5,440 | T60                                                   |
| `src/main/configuration-import`        |                         15 | Not ported (section 6)                                |
| `src/main/connector-avatars`           |                        162 | T53                                                   |
| `src/main/connector-cloud`             |                     11,281 | T53                                                   |
| `src/main/copilot`                     |                        982 | T44                                                   |
| `src/main/core-desktop`                |                      1,722 | T31                                                   |
| `src/main/crash-reporting`             |                      5,434 | T70                                                   |
| `src/main/credentials`                 |                      2,370 | T63                                                   |
| `src/main/cursor`                      |                        734 | T44                                                   |
| `src/main/cursor-accounts`             |                         32 | Not ported (section 6)                                |
| `src/main/daemon`                      |                     71,057 | T12, T13, T14                                         |
| `src/main/deepseek`                    |                        136 | T44                                                   |
| `src/main/devin`                       |                        560 | T44                                                   |
| `src/main/diagnostics`                 |                      1,141 | T04                                                   |
| `src/main/dock`                        |                        321 | T65                                                   |
| `src/main/droid`                       |                        885 | T44                                                   |
| `src/main/dsh`                         |                      1,652 | T44                                                   |
| `src/main/editor`                      |                        165 | T62                                                   |
| `src/main/emulator`                    |                      7,153 | T61                                                   |
| `src/main/environment-doctor`          |                        726 | T72                                                   |
| `src/main/environment-providers`       |                        417 | T72                                                   |
| `src/main/ephemeral-vm`                |                      2,144 | T29                                                   |
| `src/main/external-conversations`      |                     14,017 | T53                                                   |
| `src/main/external-editors`            |                        703 | T62                                                   |
| `src/main/filesystem`                  |                      4,889 | T26                                                   |
| `src/main/foreign-sqlite-readers`      |                      3,077 | T09                                                   |
| `src/main/gemini`                      |                        374 | T44                                                   |
| `src/main/ghostty`                     |                      1,043 | T03                                                   |
| `src/main/git`                         |                     41,625 | T20–T23                                               |
| `src/main/gitea`                       |                      1,273 | T24                                                   |
| `src/main/github`                      |                     32,857 | T24                                                   |
| `src/main/gitlab`                      |                      5,835 | T24                                                   |
| `src/main/google`                      |                      9,657 | T52                                                   |
| `src/main/goose`                       |                        107 | T44                                                   |
| `src/main/grok`                        |                      1,225 | T44                                                   |
| `src/main/grok-accounts`               |                         36 | Not ported (section 6)                                |
| `src/main/hang-watchdog`               |                      4,010 | Not ported (section 6); replaced by T70               |
| `src/main/hermes`                      |                      2,568 | T44                                                   |
| `src/main/host`                        |                      2,115 | T63                                                   |
| `src/main/host-oauth`                  |                        192 | T52                                                   |
| `src/main/host-repo-catalog-snapshot`  |                        158 | T30                                                   |
| `src/main/i18n`                        |                        109 | T03                                                   |
| `src/main/imessage`                    |                      3,238 | T09, T53                                              |
| `src/main/ipc`                         |                    114,257 | Not ported (section 6); replaced by T19               |
| `src/main/jcode`                       |                        698 | T44                                                   |
| `src/main/jira`                        |                      5,536 | T52                                                   |
| `src/main/jsonl-rpc`                   |                      1,038 | T41                                                   |
| `src/main/keybindings`                 |                        815 | T66                                                   |
| `src/main/kilo`                        |                         53 | T44                                                   |
| `src/main/kimi`                        |                      1,003 | T44                                                   |
| `src/main/kiro`                        |                        925 | T44                                                   |
| `src/main/kitty`                       |                        425 | T03                                                   |
| `src/main/lark`                        |                     10,999 | T53                                                   |
| `src/main/lib`                         |                        567 | T05, T39                                              |
| `src/main/linear`                      |                      8,323 | T52                                                   |
| `src/main/link-preview`                |                      1,075 | T39                                                   |
| `src/main/linux-secret-service`        |                        969 | T63                                                   |
| `src/main/local-builds`                |                        553 | T72                                                   |
| `src/main/local-connectors`            |                        963 | T53                                                   |
| `src/main/macos-keychain`              |                        161 | T63                                                   |
| `src/main/macos-permissions`           |                        637 | T72                                                   |
| `src/main/macos-update-requirement`    |                         64 | T72                                                   |
| `src/main/managed-agent-cli`           |                        198 | T46                                                   |
| `src/main/managed-data-accounts`       |                      1,206 | T53                                                   |
| `src/main/managed-server`              |                     29,085 | T32                                                   |
| `src/main/mcp-servers`                 |                     10,008 | T54                                                   |
| `src/main/mcp-skills`                  |                        802 | T54                                                   |
| `src/main/media`                       |                      1,050 | T62                                                   |
| `src/main/memory`                      |                      3,406 | T50                                                   |
| `src/main/menu`                        |                      1,019 | T66                                                   |
| `src/main/mimo`                        |                        227 | T44                                                   |
| `src/main/minimax`                     |                        340 | T44                                                   |
| `src/main/muse`                        |                        544 | T44                                                   |
| `src/main/muse-usage`                  |                        836 | T44                                                   |
| `src/main/native-chat`                 |                    176,589 | T47, T50                                              |
| `src/main/network`                     |                      3,335 | T28                                                   |
| `src/main/node-runtime`                |                      3,395 | Not ported (section 6)                                |
| `src/main/notebook`                    |                        416 | T62                                                   |
| `src/main/notifications`               |                      1,080 | T64                                                   |
| `src/main/observability`               |                      2,176 | T04                                                   |
| `src/main/omp`                         |                        440 | T44                                                   |
| `src/main/openclaude`                  |                          8 | Not ported (section 6)                                |
| `src/main/opencode`                    |                      7,549 | T44                                                   |
| `src/main/opencode-usage`              |                      1,656 | T44                                                   |
| `src/main/opencode2`                   |                        469 | T44                                                   |
| `src/main/orca-profiles`               |                     10,348 | T07                                                   |
| `src/main/orcad`                       |                     21,411 | T31, T37                                              |
| `src/main/perf-notices`                |                        215 | T04                                                   |
| `src/main/persistence`                 |                     78,368 | T07, T08, T10                                         |
| `src/main/pi`                          |                     11,314 | T44                                                   |
| `src/main/plugins`                     |                     29,385 | T57, T58                                              |
| `src/main/ports`                       |                      6,251 | T28                                                   |
| `src/main/power`                       |                      2,488 | T68                                                   |
| `src/main/preflight`                   |                      1,419 | T72                                                   |
| `src/main/project-groups`              |                      1,634 | T30                                                   |
| `src/main/provider-process`            |                      5,503 | T41                                                   |
| `src/main/provider-relay`              |                      8,515 | T33                                                   |
| `src/main/providers`                   |                     14,577 | T41                                                   |
| `src/main/pty`                         |                     12,367 | T11, T14                                              |
| `src/main/qoder`                       |                        122 | T44                                                   |
| `src/main/qoder-cn`                    |                        115 | T44                                                   |
| `src/main/qwen-code`                   |                        258 | T44                                                   |
| `src/main/rate-limits`                 |                     28,652 | T46                                                   |
| `src/main/remote-layout-snapshot`      |                        348 | T30                                                   |
| `src/main/remote-policies`             |                        300 | T30                                                   |
| `src/main/repository-icons`            |                        418 | T62                                                   |
| `src/main/ripgrep`                     |                        478 | T27                                                   |
| `src/main/runtime`                     |                    465,821 | T13, T16–T18, T26, T29–T30, T33, T35, T41, T50, T52   |
| `src/main/schema-validation`           |                         17 | Not ported (section 6)                                |
| `src/main/server`                      |                        270 | T31                                                   |
| `src/main/skills`                      |                     17,008 | T55                                                   |
| `src/main/source-control`              |                      3,189 | T23                                                   |
| `src/main/speech`                      |                      5,501 | T59                                                   |
| `src/main/sqlite`                      |                      2,040 | T06                                                   |
| `src/main/ssh`                         |                     27,138 | T33 (legacy-relay: Not ported (section 6))            |
| `src/main/star-nag`                    |                        743 | Not ported (section 6)                                |
| `src/main/startup`                     |                     17,535 | T69, T73                                              |
| `src/main/stats`                       |                        518 | T04                                                   |
| `src/main/system`                      |                         59 | T05                                                   |
| `src/main/telegram`                    |                      6,155 | T53                                                   |
| `src/main/telemetry`                   |                      4,665 | T04                                                   |
| `src/main/terminal-config-import`      |                        219 | T03                                                   |
| `src/main/text-generation`             |                      5,060 | T62                                                   |
| `src/main/theme`                       |                        298 | T03                                                   |
| `src/main/tray`                        |                      1,423 | T65                                                   |
| `src/main/uninstall`                   |                      1,016 | T72                                                   |
| `src/main/updater`                     |                     12,103 | T71                                                   |
| `src/main/usage`                       |                      4,540 | T46                                                   |
| `src/main/utility-worker-host`         |                      1,784 | Not ported (section 6)                                |
| `src/main/warp-themes`                 |                      1,269 | T03                                                   |
| `src/main/webhooks`                    |                      2,135 | T53                                                   |
| `src/main/window`                      |                     19,938 | T67, T73                                              |
| `src/main/windows`                     |                      2,889 | T05                                                   |
| `src/main/windows-dpapi`               |                         67 | T63                                                   |
| `src/main/worker-thread-child-process` |                      1,460 | Not ported (section 6)                                |
| `src/main/worker-threads`              |                      2,036 | Not ported (section 6)                                |
| `src/main/workspace-hooks`             |                      2,383 | T23                                                   |
| `src/main/workspaces`                  |                     27,044 | T29, T30                                              |
| `src/main/wsl`                         |                     25,679 | T34                                                   |
| `src/main/zcode`                       |                      1,204 | T44                                                   |

### `src/renderer/src` (16 directories)

| Directory                             | Non-test Lines | Mapping                                                     |
| ------------------------------------- | -------------: | ----------------------------------------------------------- |
| `src/renderer/src/app-shell`          |          9,705 | T73                                                         |
| `src/renderer/src/assets`             |         11,784 | T03                                                         |
| `src/renderer/src/attention`          |          2,855 | T84                                                         |
| `src/renderer/src/component-fixtures` |          1,210 | Not ported (section 6)                                      |
| `src/renderer/src/components`         |      1,355,766 | T14–T15, T40, T59, T61, T73–T79 (see component table below) |
| `src/renderer/src/constants`          |             87 | T15                                                         |
| `src/renderer/src/diagnostics`        |          4,190 | T04                                                         |
| `src/renderer/src/hooks`              |         24,447 | T73                                                         |
| `src/renderer/src/i18n`               |            876 | T03                                                         |
| `src/renderer/src/lib`                |        152,341 | T15, T40, T61, T66, T67, T74, T75, T76                      |
| `src/renderer/src/runtime`            |         86,201 | T17, T19                                                    |
| `src/renderer/src/ssh`                |          1,111 | T33, T79                                                    |
| `src/renderer/src/startup`            |            627 | T73                                                         |
| `src/renderer/src/store`              |        125,842 | T15, T73                                                    |
| `src/renderer/src/test-support`       |             11 | Not ported (section 6)                                      |
| `src/renderer/src/web`                |         14,782 | T82                                                         |

### `src/renderer/src/components` (100 directories)

| Directory                                                |             Non-test Lines | Mapping                |
| -------------------------------------------------------- | -------------------------: | ---------------------- |
| `src/renderer/src/components/__mocks__`                  | 0 non-test (230 test/mock) | Not ported (section 6) |
| `src/renderer/src/components/activity`                   |                     16,090 | T77                    |
| `src/renderer/src/components/agent`                      |                     14,681 | T76                    |
| `src/renderer/src/components/agent-cli-update`           |                      1,839 | T78                    |
| `src/renderer/src/components/agent-command-failure`      |                        415 | T76                    |
| `src/renderer/src/components/agent-session-continuation` |                        511 | T76                    |
| `src/renderer/src/components/agent-workspace-trust`      |                         25 | T76                    |
| `src/renderer/src/components/app-rail`                   |                      3,685 | T74                    |
| `src/renderer/src/components/artifacts`                  |                      4,049 | T79                    |
| `src/renderer/src/components/automations`                |                     32,135 | T77                    |
| `src/renderer/src/components/bots`                       |                    137,750 | T77                    |
| `src/renderer/src/components/browser-pane`               |                     59,432 | T40                    |
| `src/renderer/src/components/clipboard`                  |                        314 | T67                    |
| `src/renderer/src/components/cmd-j`                      |                      4,422 | T74                    |
| `src/renderer/src/components/comment-markdown`           |                      3,380 | T76                    |
| `src/renderer/src/components/contextual-tours`           |                      3,088 | T78                    |
| `src/renderer/src/components/crash-report`               |                        790 | T79                    |
| `src/renderer/src/components/dashboard`                  |                      7,476 | T79                    |
| `src/renderer/src/components/dashboard-popout`           |                        393 | T73                    |
| `src/renderer/src/components/dictation`                  |                      4,836 | T59                    |
| `src/renderer/src/components/diff-comments`              |                      3,484 | T75                    |
| `src/renderer/src/components/dismiss`                    |                        534 | T73                    |
| `src/renderer/src/components/editor`                     |                     91,985 | T75                    |
| `src/renderer/src/components/emulator-pane`              |                      5,401 | T61                    |
| `src/renderer/src/components/error-boundaries`           |                        125 | T73                    |
| `src/renderer/src/components/feature-tips`               |                      7,521 | T78                    |
| `src/renderer/src/components/feature-wall`               |                     14,388 | T78                    |
| `src/renderer/src/components/file-actions`               |                      1,973 | T74                    |
| `src/renderer/src/components/floating-terminal`          |                      4,770 | T15                    |
| `src/renderer/src/components/github`                     |                      7,382 | T77                    |
| `src/renderer/src/components/github-item-dialog`         |                     10,253 | T77                    |
| `src/renderer/src/components/github-project`             |                      7,677 | T77                    |
| `src/renderer/src/components/gitlab`                     |                        223 | T77                    |
| `src/renderer/src/components/gitlab-item-dialog`         |                      2,607 | T77                    |
| `src/renderer/src/components/host-picker`                |                        464 | T74                    |
| `src/renderer/src/components/icons`                      |                        321 | T73                    |
| `src/renderer/src/components/integrations`               |                      4,690 | T78                    |
| `src/renderer/src/components/languages`                  |                      2,765 | T78                    |
| `src/renderer/src/components/link-actions`               |                        518 | T40                    |
| `src/renderer/src/components/machine-identity`           |                        105 | T78                    |
| `src/renderer/src/components/macos-permissions`          |                        521 | T79                    |
| `src/renderer/src/components/macos-update-requirement`   |                        276 | T72                    |
| `src/renderer/src/components/maintenance`                |                      2,229 | T79                    |
| `src/renderer/src/components/managed-runtime`            |                      1,067 | T78                    |
| `src/renderer/src/components/mobile`                     |                      5,604 | T79                    |
| `src/renderer/src/components/native-chat`                |                    164,326 | T76                    |
| `src/renderer/src/components/native-chat-recovery`       |                      4,864 | T76                    |
| `src/renderer/src/components/network`                    |                        529 | T78                    |
| `src/renderer/src/components/new-workspace`              |                     13,956 | T74                    |
| `src/renderer/src/components/notes`                      |                        100 | T76                    |
| `src/renderer/src/components/notifications`              |                        558 | T64                    |
| `src/renderer/src/components/onboarding`                 |                      7,995 | T78                    |
| `src/renderer/src/components/orca-profiles`              |                        874 | T78                    |
| `src/renderer/src/components/orchestration`              |                         89 | T76                    |
| `src/renderer/src/components/pane-resize`                |                        557 | T74                    |
| `src/renderer/src/components/perf-notices`               |                        796 | T79                    |
| `src/renderer/src/components/pet`                        |                      1,521 | Not ported (section 6) |
| `src/renderer/src/components/plain-ssh-terminal`         |                        609 | T15                    |
| `src/renderer/src/components/plugins`                    |                     22,610 | T78                    |
| `src/renderer/src/components/ports`                      |                        426 | T74                    |
| `src/renderer/src/components/provider-accounts`          |                      2,337 | T78                    |
| `src/renderer/src/components/pull-request-page`          |                      9,069 | T77                    |
| `src/renderer/src/components/rail-page`                  |                      1,213 | T74                    |
| `src/renderer/src/components/repo`                       |                      3,558 | T74                    |
| `src/renderer/src/components/right-sidebar`              |                    102,007 | T74                    |
| `src/renderer/src/components/runtime-access`             |                        685 | T79                    |
| `src/renderer/src/components/script-editor`              |                         47 | T78                    |
| `src/renderer/src/components/session-search`             |                        236 | T49                    |
| `src/renderer/src/components/settings`                   |                    152,296 | T78                    |
| `src/renderer/src/components/setup-guide`                |                      1,383 | T78                    |
| `src/renderer/src/components/shared`                     |                      1,262 | T73                    |
| `src/renderer/src/components/sidebar`                    |                    118,391 | T74                    |
| `src/renderer/src/components/skills`                     |                     14,141 | T78                    |
| `src/renderer/src/components/source-control`             |                        604 | T74                    |
| `src/renderer/src/components/sparse`                     |                      1,312 | T79                    |
| `src/renderer/src/components/ssh-authentication`         |                        234 | T79                    |
| `src/renderer/src/components/ssh-host-form`              |                        626 | T79                    |
| `src/renderer/src/components/ssh-host-recovery`          |                        339 | T79                    |
| `src/renderer/src/components/standalone-terminal`        |                        971 | T15                    |
| `src/renderer/src/components/star-nag`                   |                        507 | Not ported (section 6) |
| `src/renderer/src/components/stats`                      |                      4,675 | T79                    |
| `src/renderer/src/components/status-bar`                 |                     35,986 | T74                    |
| `src/renderer/src/components/tab-bar`                    |                     23,067 | T74                    |
| `src/renderer/src/components/tab-group`                  |                      7,195 | T74                    |
| `src/renderer/src/components/task-page`                  |                     41,621 | T77                    |
| `src/renderer/src/components/terminal`                   |                      9,830 | T15                    |
| `src/renderer/src/components/terminal-pane`              |                     93,376 | T15                    |
| `src/renderer/src/components/terminal-quick-commands`    |                      1,321 | T14                    |
| `src/renderer/src/components/ui`                         |                      7,716 | T73                    |
| `src/renderer/src/components/unexpected-signout`         |                        302 | T78                    |
| `src/renderer/src/components/window-ownership`           |                         79 | T73                    |
| `src/renderer/src/components/workspace-cleanup`          |                      7,002 | T79                    |
| `src/renderer/src/components/workspace-emoji`            |                        566 | T74                    |
| `src/renderer/src/components/workspace-space`            |                        249 | T73                    |
| `src/renderer/src/components/worktree-creation`          |                      2,108 | T74                    |
| `src/renderer/src/components/worktree-jump`              |                      9,192 | T74                    |
| `src/renderer/src/components/wsl-drive-project`          |                      2,109 | T79                    |
| `src/renderer/src/components/wsl-host-mark`              |                         99 | T74                    |
| `src/renderer/src/components/wsl-host-stopped`           |                        192 | T79                    |
| `src/renderer/src/components/wsl-move`                   |                      5,767 | T79                    |

### `src/shared` (141 directories)

| Directory                          |             Non-test Lines | Mapping                                                     |
| ---------------------------------- | -------------------------: | ----------------------------------------------------------- |
| `src/shared/__fixtures__`          |                         98 | Not ported (section 6)                                      |
| `src/shared/__tests__`             | 0 non-test (457 test/mock) | Not ported (section 6)                                      |
| `src/shared/agent-accounts`        |                      2,324 | T42                                                         |
| `src/shared/agent-conversations`   |                        249 | T50                                                         |
| `src/shared/agent-hook-listener`   |                     24,766 | T45                                                         |
| `src/shared/agent-icons`           |         0 code (40 assets) | T73                                                         |
| `src/shared/agent-launch`          |                     16,539 | T85                                                         |
| `src/shared/agent-session`         |                     40,631 | T02                                                         |
| `src/shared/agent-status`          |                     18,988 | T84                                                         |
| `src/shared/agent-usage`           |                      3,490 | T46                                                         |
| `src/shared/ai-vault`              |                      4,589 | T48                                                         |
| `src/shared/app-lifecycle`         |                        807 | T73                                                         |
| `src/shared/archives`              |                         43 | T26                                                         |
| `src/shared/artifacts`             |                        252 | T62                                                         |
| `src/shared/attachment-text`       |                        518 | T76                                                         |
| `src/shared/automations`           |                      5,988 | T56                                                         |
| `src/shared/avatar-generation`     |                         69 | T62                                                         |
| `src/shared/backend`               |                      2,132 | T31                                                         |
| `src/shared/background-worker`     |                          5 | Not ported (section 6)                                      |
| `src/shared/bitbucket`             |                         48 | T24                                                         |
| `src/shared/bot-mascots`           |        0 code (105 assets) | T77                                                         |
| `src/shared/bots`                  |                     28,805 | T51                                                         |
| `src/shared/browser`               |                     10,294 | T35, T36                                                    |
| `src/shared/cli`                   |                        367 | T80                                                         |
| `src/shared/clipboard`             |                        396 | T67                                                         |
| `src/shared/collections`           |                        836 | T02                                                         |
| `src/shared/color`                 |                        147 | T03                                                         |
| `src/shared/composio`              |                        254 | T53                                                         |
| `src/shared/computer`              |                        645 | T60                                                         |
| `src/shared/concurrency`           |                      1,206 | T05                                                         |
| `src/shared/connectors`            |                      2,760 | T53                                                         |
| `src/shared/crash-reporting`       |                        815 | T70                                                         |
| `src/shared/desktop-distribution`  |                        165 | Not ported (section 6)                                      |
| `src/shared/diagnostics`           |                        173 | T04                                                         |
| `src/shared/document-preview`      |                        828 | T39                                                         |
| `src/shared/editor`                |                        759 | T75                                                         |
| `src/shared/editor-language`       |                        285 | T75                                                         |
| `src/shared/emulator`              |                        378 | T61                                                         |
| `src/shared/errors`                |                         55 | T02                                                         |
| `src/shared/execution-host`        |                      2,296 | T02                                                         |
| `src/shared/feature-education`     |                      1,816 | T78                                                         |
| `src/shared/feedback`              |                        103 | T04                                                         |
| `src/shared/file-access`           |                      1,449 | T26                                                         |
| `src/shared/file-content`          |                        653 | T26                                                         |
| `src/shared/file-import`           |                        241 | T26                                                         |
| `src/shared/file-links`            |                        594 | T26                                                         |
| `src/shared/file-listing`          |                        704 | T26                                                         |
| `src/shared/file-names`            |                         43 | T26                                                         |
| `src/shared/file-preview`          |                      2,324 | T26                                                         |
| `src/shared/file-review`           |                        280 | T75                                                         |
| `src/shared/file-search`           |                        685 | T27                                                         |
| `src/shared/file-watch`            |                        186 | T25                                                         |
| `src/shared/file-write`            |                        511 | T26                                                         |
| `src/shared/filesystem`            |                        259 | T26                                                         |
| `src/shared/fixtures`              |          0 code (1 assets) | Not ported (section 6)                                      |
| `src/shared/folder-workspaces`     |                      1,118 | T29                                                         |
| `src/shared/git`                   |                     12,944 | T20–T23                                                     |
| `src/shared/github`                |                      4,293 | T24                                                         |
| `src/shared/gitlab`                |                        505 | T24                                                         |
| `src/shared/google`                |                      2,030 | T52                                                         |
| `src/shared/hashing`               |                        116 | T02                                                         |
| `src/shared/hermes`                |                         64 | T44                                                         |
| `src/shared/history-swipe`         |                        181 | Not ported (section 6)                                      |
| `src/shared/host-copy`             |                        157 | T26                                                         |
| `src/shared/i18n`                  |                        480 | T03                                                         |
| `src/shared/identifiers`           |                         31 | T02                                                         |
| `src/shared/jira`                  |                      1,347 | T52                                                         |
| `src/shared/json`                  |                        295 | T02                                                         |
| `src/shared/json-stream`           |                      1,032 | T41                                                         |
| `src/shared/keybindings`           |                      4,394 | T66                                                         |
| `src/shared/linear`                |                      1,894 | T52                                                         |
| `src/shared/markdown`              |                      3,695 | T76                                                         |
| `src/shared/mcp`                   |                      1,145 | T54                                                         |
| `src/shared/mcp-servers`           |                      1,106 | T54                                                         |
| `src/shared/mobile-bridge`         |                         12 | T18                                                         |
| `src/shared/mobile-web-bundle`     |                        458 | T82                                                         |
| `src/shared/native-chat`           |                     33,913 | T50                                                         |
| `src/shared/network`               |                      2,132 | T28                                                         |
| `src/shared/new-tab-menu`          |                        120 | T74                                                         |
| `src/shared/new-workspace`         |                      1,368 | T74                                                         |
| `src/shared/node-runtime`          |                        284 | Not ported (section 6)                                      |
| `src/shared/notifications`         |                        778 | T64                                                         |
| `src/shared/observability`         |                        505 | T04                                                         |
| `src/shared/onboarding`            |                         60 | T78                                                         |
| `src/shared/orca-profiles`         |                      1,843 | T07                                                         |
| `src/shared/orcad-migration`       |                      3,401 | T10                                                         |
| `src/shared/orchestration`         |                      4,867 | T50                                                         |
| `src/shared/palette-match`         |                      2,223 | T74                                                         |
| `src/shared/perf-notices`          |                         47 | T04                                                         |
| `src/shared/pets`                  |                        196 | Not ported (section 6)                                      |
| `src/shared/plugins`               |                     23,218 | T57                                                         |
| `src/shared/process-observation`   |                      2,768 | T05                                                         |
| `src/shared/process-streams`       |                        216 | T05                                                         |
| `src/shared/program-status`        |                      1,250 | T84                                                         |
| `src/shared/project`               |                      3,812 | T02                                                         |
| `src/shared/quick-open`            |                      1,110 | T27                                                         |
| `src/shared/remote-runtime`        |                     34,457 | T02                                                         |
| `src/shared/repository`            |                        969 | T29                                                         |
| `src/shared/ripgrep`               |                        612 | T27                                                         |
| `src/shared/rpc-contract`          |                     19,160 | T02, T17                                                    |
| `src/shared/runtime`               |                        780 | Not ported (section 6)                                      |
| `src/shared/schema`                |                        132 | Not ported (section 6)                                      |
| `src/shared/secure-storage`        |                      1,827 | T63                                                         |
| `src/shared/settings`              |                      2,977 | T08                                                         |
| `src/shared/shell`                 |                      4,249 | T11, T14                                                    |
| `src/shared/sidebar-feed-client`   |                        216 | T29                                                         |
| `src/shared/sidebar-list`          |                     11,575 | T29 (feed/sidebar-inputs-switch.ts: Not ported (section 6)) |
| `src/shared/skills`                |                      3,197 | T55                                                         |
| `src/shared/source-control`        |                     13,698 | T23                                                         |
| `src/shared/source-scan`           |                        234 | T26                                                         |
| `src/shared/speech`                |                      1,786 | T59                                                         |
| `src/shared/status-bar`            |                        207 | T74                                                         |
| `src/shared/styles`                |                        193 | T03                                                         |
| `src/shared/telemetry`             |                      4,619 | T04                                                         |
| `src/shared/terminal`              |                     18,687 | T02, T12                                                    |
| `src/shared/terminal-themes`       |                      1,881 | T03                                                         |
| `src/shared/testing`               |                        130 | Not ported (section 6)                                      |
| `src/shared/text`                  |                      1,799 | T03                                                         |
| `src/shared/text-generation`       |                        914 | T62                                                         |
| `src/shared/text-search`           |                        138 | T27                                                         |
| `src/shared/theme`                 |                        262 | T03                                                         |
| `src/shared/time-format`           |                         28 | T02                                                         |
| `src/shared/timers`                |                         12 | Not ported (section 6)                                      |
| `src/shared/ui-chrome`             |                        783 | T73                                                         |
| `src/shared/uninstall`             |                        153 | T72                                                         |
| `src/shared/updater`               |                        881 | T71                                                         |
| `src/shared/validation`            |                        199 | T02 (zod-salvage.ts: Not ported (section 6))                |
| `src/shared/web-client`            |                         57 | T82                                                         |
| `src/shared/window-ownership`      |                      4,461 | T33, T73                                                    |
| `src/shared/work-items`            |                      1,425 | T24, T52                                                    |
| `src/shared/workspace`             |                      1,712 | T29                                                         |
| `src/shared/workspace-attachments` |                      1,585 | T29                                                         |
| `src/shared/workspace-cards`       |                        603 | T74                                                         |
| `src/shared/workspace-cleanup`     |                      1,446 | T79                                                         |
| `src/shared/workspace-disk-space`  |                        858 | T30                                                         |
| `src/shared/workspace-layout`      |                     18,537 | T02, T29                                                    |
| `src/shared/workspace-session`     |                      3,797 | T08, T29                                                    |
| `src/shared/workspace-setup`       |                      2,414 | T29                                                         |
| `src/shared/workspace-view`        |                        738 | T74                                                         |
| `src/shared/worktree`              |                      7,996 | T02, T22                                                    |
| `src/shared/wsl-move`              |                      2,623 | T10, T34                                                    |

### `src/cli` (43 directories)

| Directory                        | Non-test Lines | Mapping                |
| -------------------------------- | -------------: | ---------------------- |
| `src/cli/accounts`               |          1,791 | T80                    |
| `src/cli/agents`                 |          1,554 | T80                    |
| `src/cli/arguments`              |            867 | T80                    |
| `src/cli/artifacts`              |            268 | T80                    |
| `src/cli/automations`            |          2,885 | T56, T80               |
| `src/cli/bot-automation-eval`    |          5,021 | Not ported (section 6) |
| `src/cli/bot-orchestration-eval` |          6,142 | Not ported (section 6) |
| `src/cli/bots`                   |          3,015 | T51, T80               |
| `src/cli/browser`                |          2,015 | T80                    |
| `src/cli/chat-apps`              |            546 | T80                    |
| `src/cli/computer`               |          1,412 | T60, T80               |
| `src/cli/diagnostics`            |            137 | T04, T80               |
| `src/cli/discovery`              |          1,443 | T80                    |
| `src/cli/dispatch`               |            392 | T80                    |
| `src/cli/emulator`               |            431 | T61, T80               |
| `src/cli/files`                  |            540 | T80                    |
| `src/cli/google`                 |          1,921 | T80                    |
| `src/cli/hosts`                  |          2,171 | T80                    |
| `src/cli/jira`                   |            631 | T80                    |
| `src/cli/lark`                   |             10 | T80                    |
| `src/cli/linear`                 |          1,842 | T80                    |
| `src/cli/mcp`                    |            936 | T54, T80               |
| `src/cli/orchestration`          |          5,432 | T50, T80               |
| `src/cli/output`                 |            437 | T80                    |
| `src/cli/plugins`                |          5,008 | T57, T80               |
| `src/cli/profiles`               |            218 | T80                    |
| `src/cli/projects`               |            807 | T80                    |
| `src/cli/references`             |            326 | T80                    |
| `src/cli/runtime`                |          8,931 | T80                    |
| `src/cli/screenshots`            |             96 | T80                    |
| `src/cli/server`                 |            646 | T80                    |
| `src/cli/session-search`         |            392 | T49, T80               |
| `src/cli/skills`                 |          6,616 | T55, T80               |
| `src/cli/slack`                  |            805 | T80                    |
| `src/cli/specs`                  |          6,780 | T80                    |
| `src/cli/speech`                 |             66 | T80                    |
| `src/cli/tab-reference`          |            157 | T80                    |
| `src/cli/terminals`              |          1,334 | T80                    |
| `src/cli/webhooks`               |            288 | T80                    |
| `src/cli/windows`                |            719 | T80                    |
| `src/cli/workspace-ports`        |            237 | T28, T80               |
| `src/cli/workspace-selection`    |          1,015 | T80                    |
| `src/cli/workspaces`             |          4,301 | T80                    |

### `src/packages` (1 directories)

| Directory                   | Non-test Lines | Mapping |
| --------------------------- | -------------: | ------- |
| `src/packages/process-host` |          3,889 | T05     |

### `src/wsl-guest` (4 directories)

| Directory                   | Non-test Lines | Mapping |
| --------------------------- | -------------: | ------- |
| `src/wsl-guest/agent-hooks` |          2,901 | T34     |
| `src/wsl-guest/commands`    |            645 | T34     |
| `src/wsl-guest/plugins`     |            833 | T34     |
| `src/wsl-guest/transport`   |          2,774 | T34     |

### `native` (24 directories)

| Directory                          | Non-test Lines | Mapping                                     |
| ---------------------------------- | -------------: | ------------------------------------------- |
| `native/computer-use-linux`        |          2,986 | T60 (reused)                                |
| `native/computer-use-macos`        |          9,897 | T60 (reused)                                |
| `native/computer-use-windows`      |          3,083 | T60 (reused)                                |
| `native/journal-file-lock`         |            421 | T06 (ported to Rust; C kept only if shared) |
| `native/keyboard-layout-macos`     |            110 | T66 (reused or objc2)                       |
| `native/linux-launcher-badge`      |            162 | T65 (replaced by zbus)                      |
| `native/macos-history-swipe`       |             87 | Not ported (section 6)                      |
| `native/macos-menu-dead-key`       |             97 | Not ported (section 6)                      |
| `native/macos-shipit-scheduling`   |             95 | Not ported (section 6)                      |
| `native/menu-bar-macos`            |            208 | T65 (reused or tray-icon)                   |
| `native/notification-status-macos` |             28 | T64 (replaced by objc2)                     |
| `native/orca-sidecar`              |          8,979 | T25 (reused in-process)                     |
| `native/orca-terminal-host`        |         10,715 | T11 (reused)                                |
| `native/process-footprint-macos`   |             23 | T04 (replaced by proc_pid_rusage)           |
| `native/provider-exec`             |          2,249 | T41 (reused)                                |
| `native/socket-owner-macos`        |            105 | T28 (replaced by libproc)                   |
| `native/wayland-clipboard`         |            782 | T67 (reused)                                |
| `native/windows-agent-hook`        |            937 | T45 (reused)                                |
| `native/windows-cli-launcher`      |            538 | T80 (reused pattern)                        |
| `native/windows-notifications`     |             47 | Not ported (section 6)                      |
| `native/windows-power`             |            138 | Not ported (section 6)                      |
| `native/windows-registry`          |            215 | Not ported (section 6)                      |
| `native/windows-security`          |          1,143 | Not ported (section 6)                      |
| `native/worktree-cow-clone`        |          1,454 | T22 (reused)                                |

### `mobile/src` (49 directories)

| Directory                       | Non-test Lines | Mapping                                       |
| ------------------------------- | -------------: | --------------------------------------------- |
| `mobile/src/accounts`           |          4,387 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/activity`           |            991 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/agent-history`      |          3,683 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/agents`             |          2,813 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/app-move`           |            427 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/app-update`         |            456 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/artifacts`          |            733 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/automations`        |          7,219 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/bots`               |         57,631 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/browser`            |          7,319 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/components`         |         26,636 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/device-store`       |          1,090 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/diagnostics`        |          4,875 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/dictation`          |          3,238 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/drafts`             |          1,432 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/files`              |         21,983 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/home`               |         13,233 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/hooks`              |          2,301 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/host-catalog`       |          1,514 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/host-credentials`   |          1,150 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/host-descriptors`   |            565 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/host-folders`       |            409 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/host-screen`        |         14,360 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/host-update-notice` |            257 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/i18n`               |            752 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/layout`             |            636 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/mcp-servers`        |          3,684 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/mobile-web-shell`   |         19,132 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/navigation`         |          1,769 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/new-workspace`      |          9,832 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/notifications`      |          2,059 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/onboarding`         |            508 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/pairing`            |          2,628 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/platform`           |          4,538 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/project-admission`  |          1,477 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/query`              |          2,888 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/session`            |         98,202 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/settings`           |          2,798 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/source-control`     |         39,402 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/stats`              |            111 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/storage`            |            808 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/style-scoping`      |            100 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/tasks`              |         27,083 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/terminal`           |         29,271 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/test-support`       |         14,165 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/theme`              |            596 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/transport`          |         16,973 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/ui`                 |          5,124 | Keep unchanged (mobile; consumes T17/T18 RPC) |
| `mobile/src/worktree`           |          7,518 | Keep unchanged (mobile; consumes T17/T18 RPC) |

### `cloud/apps` (6 directories)

| Directory                       | Non-test Lines | Mapping                                     |
| ------------------------------- | -------------: | ------------------------------------------- |
| `cloud/apps/connector-wake`     |          1,766 | Keep unchanged (cloud; consumed by T53)     |
| `cloud/apps/push`               |          2,788 | Keep unchanged (cloud; consumed by T18/T64) |
| `cloud/apps/relay`              |         32,827 | Keep unchanged (cloud; consumed by T18)     |
| `cloud/apps/relay-edge`         |          9,450 | Keep unchanged (cloud; consumed by T18)     |
| `cloud/apps/relay-fence-broker` |            675 | Keep unchanged (cloud; consumed by T18)     |
| `cloud/apps/relay-ingress`      |            241 | Keep unchanged (cloud; consumed by T18)     |

### Extended Roots Summary (7 additional roots, 103 directories)

All directories under `mobile` (12), `mobile/packages` (1), `cloud` (7), `cloud/packages` (5), `config` (11), `config/scripts` (53), and `resources` (14) — **103 additional directories** (**660 total** across all 17 roots) — are mapped below.

### `mobile` (12 directories)

| Directory               |     Non-test Lines | Mapping                                                                   |
| ----------------------- | -----------------: | ------------------------------------------------------------------------- |
| `mobile/app`            |              4,109 | Kept as-is (section 6b; Expo Router screens)                              |
| `mobile/assets`         |  0 code (38 files) | Kept as-is (section 6b; mobile static assets)                             |
| `mobile/fastlane`       |                 51 | Kept as-is (section 6b; iOS/Android store release)                        |
| `mobile/locales`        |  0 code (11 files) | Kept as-is (section 6b; mobile locale catalogs)                           |
| `mobile/modules`        |              3,331 | Kept as-is (section 6b; Expo native modules)                              |
| `mobile/packages`       |              1,419 | Kept as-is (section 6b; see mobile/packages table)                        |
| `mobile/patches`        |  0 code (10 files) | Kept as-is (section 6b; mobile pnpm patches)                              |
| `mobile/plugins`        |                546 | Kept as-is (section 6b; Expo config plugins)                              |
| `mobile/rpc-foundation` | 0 code (122 files) | Kept as-is (section 6b; wire contract goldens tested in T17, T18, T86)    |
| `mobile/scripts`        |              6,203 | Kept as-is (section 6b; 10 scripts touch desktop paths — decouple in T86) |
| `mobile/src`            |            471,085 | Kept as-is (section 6b; consumes T17/T18 RPC — see mobile/src table)      |
| `mobile/web-entry`      |                462 | Kept as-is (section 6b; mobile web entrypoint)                            |

### `mobile/packages` (1 directories)

| Directory                            | Non-test Lines | Mapping                                                   |
| ------------------------------------ | -------------: | --------------------------------------------------------- |
| `mobile/packages/expo-two-way-audio` |          1,419 | Kept as-is (section 6b; Expo native two-way audio module) |

### `cloud` (7 directories)

| Directory        |   Non-test Lines | Mapping                                                    |
| ---------------- | ---------------: | ---------------------------------------------------------- |
| `cloud/apps`     |           47,747 | Kept as-is (section 6b; TS servers — see cloud/apps table) |
| `cloud/dev`      |              126 | Kept as-is (section 6b; TS cloud local dev scripts)        |
| `cloud/docs`     | 0 code (1 files) | Kept as-is (section 6b; relay security doc)                |
| `cloud/packages` |            8,258 | Kept as-is (section 6b; see cloud/packages table)          |
| `cloud/patches`  | 0 code (1 files) | Kept as-is (section 6b; cloud pnpm patch)                  |
| `cloud/scripts`  |               97 | Kept as-is (section 6b; cloud TS typecheck script)         |
| `cloud/security` | 0 code (2 files) | Kept as-is (section 6b; Trivy/security findings)           |

### `cloud/packages` (5 directories)

| Directory                           | Non-test Lines | Mapping                                                             |
| ----------------------------------- | -------------: | ------------------------------------------------------------------- |
| `cloud/packages/cloud-database`     |            995 | Kept as-is (section 6b; server-only DB layer, not spoken by Rust)   |
| `cloud/packages/connector-contract` |          5,158 | Kept as-is (section 6b; Rust desktop MUST speak via T53)            |
| `cloud/packages/postgres-schema`    |            555 | Kept as-is (section 6b; server-only SQL schema, not spoken by Rust) |
| `cloud/packages/push-contract`      |            322 | Kept as-is (section 6b; Rust desktop MUST speak via T18/T64)        |
| `cloud/packages/relay-contract`     |          1,228 | Kept as-is (section 6b; Rust desktop MUST speak via T18)            |

### `config` (11 directories)

| Directory               |    Non-test Lines | Mapping                                                                         |
| ----------------------- | ----------------: | ------------------------------------------------------------------------------- |
| `config/agent-plugins`  |  0 code (3 files) | Not ported (section 6; TS-only agent lint config)                               |
| `config/ast-grep`       | 0 code (31 files) | Not ported (section 6; TS/JS ast-grep rules — replaced by clippy in T01)        |
| `config/audit-tools`    |  0 code (4 files) | Not ported (section 6; JS knip/react-doctor — replaced by cargo-deny in T01)    |
| `config/benchmarks`     |             2,205 | T83 (port bench harnesses to Rust criterion/hyper)                              |
| `config/build-plugins`  |             5,204 | Not ported (section 6; electron-vite/Rollup plugins — replaced by Cargo in T01) |
| `config/bun-aot-policy` |  0 code (2 files) | Not ported (section 6; Bun AOT policy retired with Bun/Node)                    |
| `config/docker`         |             1,582 | T81 (update Docker smoke images for Rust orcad/CLI + glibc 2.31)                |
| `config/nsis`           |  0 code (4 files) | T81 (reused/adapted for Windows NSIS installer)                                 |
| `config/oxlint-plugins` |             4,982 | Not ported (section 6; JS oxlint plugins — replaced by clippy in T01)           |
| `config/patches`        | 0 code (43 files) | Not ported (section 6; 35 npm patches retired with npm deps)                    |
| `config/scripts`        |           109,663 | See config/scripts table below                                                  |

### `config/scripts` (53 directories)

| Directory                                | Non-test Lines | Mapping                                                                                 |
| ---------------------------------------- | -------------: | --------------------------------------------------------------------------------------- |
| `config/scripts/acp`                     |            294 | T43 (replace generate-protocol.mjs with Rust build.rs/typify)                           |
| `config/scripts/archives`                |             90 | T81 (7z Windows helper replaced by zip/tar crates or NSIS)                              |
| `config/scripts/artifact-storage`        |            297 | T81 (atomic publication / reflink helper ported into Rust release CLI)                  |
| `config/scripts/assets`                  |            618 | T03 (feature-wall asset verifier replaced by Rust build check)                          |
| `config/scripts/bot-apps`                |            587 | T51 (bot app catalog smoke script runs against orcad-rs RPC)                            |
| `config/scripts/build`                   |          2,853 | T82 (mobile-web-app bundle build; keep only if web client stays)                        |
| `config/scripts/build-identity`          |             19 | T01, T81 (replace with build.rs ORCA_BUILD_COMMIT env!())                               |
| `config/scripts/ci`                      |          4,815 | T81 (replace JS shard/unit-cache CI with cargo nextest + clippy + glibc check)          |
| `config/scripts/cli-build`               |            201 | T80 (replaced by cargo build -p orca-cli)                                               |
| `config/scripts/cli-distribution`        |             97 | Not ported (section 6; Bun AOT CLI build retired)                                       |
| `config/scripts/component-fixtures`      |            997 | Not ported (section 6; replaced by GPUI examples/)                                      |
| `config/scripts/daemon-protocol`         |            353 | T13 (replace protocol-crossing ratchets with Rust workspace crate boundaries)           |
| `config/scripts/dependency-security`     |            285 | T01, T81 (replaced by cargo-deny + cargo-audit)                                         |
| `config/scripts/desktop-build`           |          1,702 | Not ported (section 6; electron-vite / Bun AOT desktop build retired)                   |
| `config/scripts/desktop-distribution`    |          7,090 | T81 (signing/notarization/AppImage/NSIS logic ported to Cargo release pipeline)         |
| `config/scripts/development`             |          2,828 | Not ported (section 6; electron-vite dev launcher — replaced by cargo run)              |
| `config/scripts/diagnostics`             |          6,461 | T04, T70 (port diagnostic repro helpers to Rust CLI/examples)                           |
| `config/scripts/dictation`               |            115 | T59 (english word-list builder reused or invoked from build.rs)                         |
| `config/scripts/electron-installation`   |            712 | Not ported (section 6; Electron download cache retired)                                 |
| `config/scripts/git`                     |             33 | T81 (CI PR diff-base helper; keep or simplify)                                          |
| `config/scripts/locale-catalog`          |          5,409 | T03 (locale validation adapted to embedded Rust catalogs)                               |
| `config/scripts/localization`            |          5,552 | T03 (i18n extraction/sync adapted to Rust catalog format)                               |
| `config/scripts/macos`                   |            516 | T13, T81 (macOS Orca Agents.app signing/LC_UUID helper adapted for Rust binary)         |
| `config/scripts/mobile-crash`            |            169 | Kept as-is (section 6b; Expo mobile crash symbolication)                                |
| `config/scripts/mobile-web`              |            219 | T82 (mobile-web entry check; keep if mobile web client stays)                           |
| `config/scripts/mobile-web-app`          |            967 | T82 (mobile-web bundle build; keep if mobile web client stays)                          |
| `config/scripts/native-build`            |          7,098 | T01, T81 (rust-clippy/rust-binary-build merged into Cargo workspace; drop node-addons/) |
| `config/scripts/node-resolution`         |             40 | Not ported (section 6; Node module resolution helper retired)                           |
| `config/scripts/node-runtime`            |            640 | Not ported (section 6; pinned Node runtime policy retired)                              |
| `config/scripts/node-server`             |            521 | Not ported (section 6; Node server qualification retired with orcad-rs)                 |
| `config/scripts/orcad-distribution`      |          6,404 | T31, T32 (replace Node/Bun template+prebuilds with single cargo release orcad binary)   |
| `config/scripts/package-manager`         |             82 | Kept as-is (section 6b; pnpm lockfile check while mobile/ & cloud/ remain JS)           |
| `config/scripts/performance`             |         16,883 | T83 (port idle-CPU, startup, VT, and refresh benchmarks to Rust harness)                |
| `config/scripts/plugin-authoring`        |            679 | T57 (RPC/plugin schema generators adapted to Rust schemars)                             |
| `config/scripts/plugin-build`            |            103 | T57 (declarative plugin runtime builder adapted to Rust or kept static)                 |
| `config/scripts/preflight`               |          2,489 | T81 (replace JS preflight/lint checks with cargo fmt/clippy/nextest hooks)              |
| `config/scripts/release`                 |          4,945 | T71, T81 (release feed, versioning, Ed25519 signing, GitHub release publish in CI)      |
| `config/scripts/remote-host-build`       |             81 | T34, T81 (replace JS wsl-guest build with cross-compiled cargo orca-wsl-guest)          |
| `config/scripts/runtime-verification`    |          4,949 | T83 (replace Playwright/Node runtime smoke scripts with Rust E2E harness)               |
| `config/scripts/skills`                  |          1,361 | T55 (skill guide/manifest generators adapted to Rust build or kept offline)             |
| `config/scripts/static-analysis`         |         11,226 | Not ported (section 6; JS/TS ratchets & oxlint gates — replaced by clippy)              |
| `config/scripts/telemetry`               |            151 | T04 (PostHog dashboard helper kept as optional ops script)                              |
| `config/scripts/terminal-dependencies`   |            732 | Not ported (section 6; xterm.js patch regenerator retired with T12/T15)                 |
| `config/scripts/test-fixtures`           |             30 | Not ported (section 6; JS test fixture helper)                                          |
| `config/scripts/test-runtime`            |          2,187 | Not ported (section 6; Vitest execution policy — replaced by cargo nextest)             |
| `config/scripts/tool-invocation`         |            212 | Not ported (section 6; Node/Bun/oxlint CLI wrapper scripts retired)                     |
| `config/scripts/typecheck`               |          2,603 | Not ported (section 6; Bun/TS typecheck runners — replaced by cargo check)              |
| `config/scripts/web-build`               |             48 | T82 (Vite web client build; keep only if web client stays)                              |
| `config/scripts/windows-apphang-repro`   |          1,267 | Not ported (section 6; Electron Windows AppHang repro scripts)                          |
| `config/scripts/workflow`                |          1,387 | T81 (PR routing/admission CI config updated for Cargo crates)                           |
| `config/scripts/workspace`               |            104 | Not ported (section 6; JS workspace export helper)                                      |
| `config/scripts/workspace-package-build` |            120 | Not ported (section 6; TS @orca/process-host build retired with T05)                    |
| `config/scripts/worktree-storage`        |          2,348 | T81 (replace Electron cache reclaim with cargo target cleanup script)                   |

### `resources` (14 directories)

| Directory                       |    Non-test Lines | Mapping                                                                |
| ------------------------------- | ----------------: | ---------------------------------------------------------------------- |
| `resources/app-icons`           |  0 code (3 files) | T03, T81 (bundled PNG app icons)                                       |
| `resources/build`               |  0 code (5 files) | T81 (macOS entitlements plists + icon.icns/icon.ico/icon.png)          |
| `resources/darwin`              |  0 code (1 files) | T81 (macOS bundled bin/ staging dir)                                   |
| `resources/icon-source`         |                79 | T81 (generate.sh icon pipeline kept as asset tool)                     |
| `resources/licenses`            | 0 code (16 files) | T81 (third-party notices; augment with cargo-about/cargo-deny)         |
| `resources/linux`               |                82 | T81 (Linux bundled bin/ and packaging metadata)                        |
| `resources/native-chat-visuals` |  0 code (2 files) | T50, T76 (keep plain files on disk for native agent plugins)           |
| `resources/notebook`            |               118 | T62 (kernel-bridge.py Python helper kept/supervised if notebooks ship) |
| `resources/notification-sounds` |  0 code (9 files) | T64 (9 bundled MP3 sounds; decode via rodio/symphonia or OS sound)     |
| `resources/onboarding`          | 0 code (37 files) | T78 (feature-wall images/videos lazy-loaded only when visible)         |
| `resources/plugins`             |             2,344 | T57 (bundled launch plugins and declarative authoring typings)         |
| `resources/skills`              |  0 code (2 files) | T55 (current-manifest.json and released-digests.json)                  |
| `resources/tray`                |  0 code (2 files) | T65 (macOS template PNG menu bar icons)                                |
| `resources/win32`               |  0 code (1 files) | T81 (Windows bundled bin/ staging dir)                                 |
