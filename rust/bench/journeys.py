#!/usr/bin/env python3
"""Run T83 golden journeys against the real orca-app binary with a hidden window.

Build first, from rust/:
  cargo build -p orca-app --features orca-app/gate,orca-app/runtime-shaders
"""
from owned_daemon import stop_daemon
import argparse
import json
import os
import shutil
import struct
import zlib
import subprocess as sp
import sys
import tempfile
import time
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
STUB_AGENT_DIR = REPO_ROOT / "tests/e2e/fixtures/golden-stub-agent"
DEFAULT_SHOTS = (
    Path("/Volumes/KD/Dev/orca-journeys-shots")
    if Path("/Volumes/KD/Dev").is_dir()
    else REPO_ROOT / "rust/bench/screenshots"
)
DEFAULT_TMP_PARENT = (
    Path("/Volumes/KD/Dev") if Path("/Volumes/KD/Dev").is_dir() else Path(tempfile.gettempdir())
)

JOURNEYS = [
    "golden-fresh-profile-terminal",
    "golden-restart-terminals",
    "golden-settings-persist",
    "golden-preflight",
    "golden-shell-command",
    "golden-agent-tui-launch",
    "golden-shell-after-agent-exit",
    "golden-worktree-create-switch",
    "golden-file-open-edit-save",
    "golden-source-control-commit",
    "golden-conflict-review", "golden-source-control-open-diff",
    "golden-workspace-terminals",
    "golden-tab-bar-new-and-agent",
    "golden-worktree-remove-dirty",
    "golden-agent-status",
    "golden-agent-hooks",
    "golden-review-checks",
    "golden-gitlab-checks",
    "golden-markdown-preview",
    "golden-workspace-scripts",
    "golden-chat",
    "golden-chat-edges",
]

REAL_HOME = Path.home()
# Exclude ~/Library/Application Support/orca because the owner's live Electron Orca writes to it.
# ~/.orca is excluded for the same reason; run_journey asserts HOME is the temp folder.
# Isolation of orca-app itself is verified via lsof open-file inspection on its process tree.
WATCHED_DIRS = [
    REAL_HOME / "Library/Application Support/orca-rust",
    REAL_HOME / "Library/Caches/com.stablyai.orca",
    REAL_HOME / "Library/Logs/orca",
    REAL_HOME / ".config/orca",
    REAL_HOME / ".local/share/orca",
]
WATCHED_FILES = []


def check_open_files(pid: int, folder: Path, shots: Path) -> list[str]:
    """Verify no process in the orca-app tree holds writable files outside temp/shots."""
    pids = [pid]
    todo = [pid]
    while todo:
        cur = todo.pop()
        found = sp.run(["pgrep", "-P", str(cur)], capture_output=True, text=True)
        for x in found.stdout.split():
            child = int(x)
            if child not in pids:
                pids.append(child)
                todo.append(child)
    res = sp.run(
        ["lsof", "-n", "-P", "-w", "-F", "fan", "-p", ",".join(map(str, pids))],
        capture_output=True,
        text=True,
    )
    leaked: list[str] = []
    allowed_prefixes = (
        str(folder.resolve()),
        str(shots.resolve()),
        "/dev/",
        "/private/var/db/",
        "/private/var/folders/",
    )
    access = ""
    for line in res.stdout.splitlines():
        if line.startswith("a"):
            access = line[1:]
        elif line.startswith("n"):
            path = line[1:]
            if not path.startswith("/"):
                continue
            if ("w" in access or "u" in access) and not path.startswith(allowed_prefixes):
                leaked.append(f"{access}:{path}")
    return leaked


def find_binary(explicit: str | None) -> Path:
    if explicit:
        return Path(explicit).resolve()
    target = Path(os.environ.get("CARGO_TARGET_DIR", REPO_ROOT / "rust/target"))
    candidates = [target / profile / "orca-app" for profile in ("debug", "release")]
    binaries = sorted(
        (path for path in candidates if path.is_file()),
        key=lambda path: path.stat().st_mtime_ns,
        reverse=True,
    )
    for binary in binaries:
        if b"GATE_MODE" in binary.read_bytes():
            return binary
    if binaries:
        return binaries[0]
    raise SystemExit("orca-app binary not found. Build with --features orca-app/gate,orca-app/runtime-shaders")


def snapshot_outside() -> dict[str, tuple[int, int]]:
    snap: dict[str, tuple[int, int]] = {}
    for base in WATCHED_DIRS:
        if not base.exists():
            continue
        for root, _, files in os.walk(base):
            for name in files:
                p = Path(root) / name
                try:
                    st = p.lstat()
                    snap[str(p)] = (st.st_mtime_ns, st.st_size)
                except OSError:
                    pass
    for p in WATCHED_FILES:
        if p.exists():
            try:
                st = p.lstat()
                snap[str(p)] = (st.st_mtime_ns, st.st_size)
            except OSError:
                pass
    return snap


def minimal_env(folder: Path, journey: str, shots: Path, repo: Path | None) -> dict[str, str]:
    path_parts = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
    if journey in (
        "golden-agent-tui-launch",
        "golden-shell-after-agent-exit",
        "golden-tab-bar-new-and-agent",
    ):
        node = shutil.which("node")
        if not node:
            raise RuntimeError("node is required to run golden-stub-agent.js")
        path_parts = [str(STUB_AGENT_DIR), str(Path(node).parent), *path_parts]
    if journey == "golden-agent-status":
        stub_dir = folder / "bin"
        stub_dir.mkdir(parents=True, exist_ok=True)
        stub = stub_dir / "stub-agent-status"
        stub.write_text(
            "#!/bin/sh\n"
            'ctrl="$1"\n'
            'printf "\\033]7501;state=working:app=claude-code:msg=UnVubmluZyB0ZXN0cw==\\007"\n'
            'printf "STUB_STATE_WORKING\\n"\n'
            'while [ ! -f "$ctrl/go-needs-input" ]; do sleep 0.02; done\n'
            'printf "\\033]7501;state=blocked:kind=permission:app=claude-code:msg=QWxsb3cgcm0/\\007"\n'
            'printf "STUB_STATE_NEEDS_INPUT\\n"\n'
            'while [ ! -f "$ctrl/go-done" ]; do sleep 0.02; done\n'
            'printf "\\033]7501;state=done:app=claude-code:msg=QWxsIHRlc3RzIHBhc3NlZA==\\007"\n'
            'printf "STUB_STATE_DONE\\n"\n'
            'while [ ! -f "$ctrl/go-exit" ]; do sleep 0.02; done\n'
            'printf "STUB_EXITED\\n"\n'
        )
        stub.chmod(0o755)
        hooks = stub_dir / "stub-agent-hooks"
        hooks.write_text(HOOK_STUB)
        hooks.chmod(0o755)
        path_parts = [str(stub_dir), *path_parts]
    if journey == "golden-agent-hooks":
        tools = folder / "home" / "tools"
        tools.mkdir()
        (tools / "claude").write_text(FAKE_CLAUDE)
        (tools / "codex").write_text("#!/bin/sh\nexit 0\n")
        for file in tools.iterdir():
            file.chmod(0o755)
        (folder / "home" / ".claude").mkdir()
        (folder / "home" / ".claude" / "settings.json").write_text(
            '{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"my-own-hook"}]}]}}\n'
        )
        path_parts.insert(0, str(tools))
    if journey == "golden-workspace-scripts":
        # A fixed prompt, so screenshots carry no user or host name.
        (folder / "home" / ".zshrc").write_text("PS1='%1~ %% '\n")
    if journey in ("golden-chat", "golden-chat-edges"):
        tools = folder / "home" / "tools"
        tools.mkdir()
        shutil.copy(REPO_ROOT / "rust/crates/orca-orcad/tests/fake_claude.py", tools / "claude")
        (tools / "claude").chmod(0o755)
        (folder / "home" / ".fake-chat").touch()
        path_parts.insert(0, str(tools))
    if journey == "golden-preflight":
        tools = folder / "home" / "tools"
        tools.mkdir()
        for name, version, status in (
            ("gh", "gh version 2.73.0", 0),
            ("glab", "glab 1.60.0", 1),
            ("codex.new", "codex-cli 0.93.0", 0),
        ):
            file = tools / name
            file.write_text(f'#!/bin/sh\nif [ "$1" = "--version" ]; then echo "{version}"; exit 0; fi\nexit {status}\n')
            file.chmod(0o755)
        path_parts.insert(0, str(tools))
    if journey == "golden-review-checks":
        path_parts = [str(fake_gh(folder)), *path_parts]
    if journey == "golden-gitlab-checks":
        # A `gh` that is signed in nowhere, so the self-managed host is `glab`'s to claim.
        path_parts = [str(fake_cli(folder, "gh", "#!/bin/sh\nexit 0\n")),
                      str(fake_cli(folder, "glab", FAKE_GLAB)), *path_parts]
    env = {
        "HOME": str(folder / "home"),
        "CFFIXED_USER_HOME": str(folder / "home"),
        "ZDOTDIR": str(folder / "home"),
        "HISTFILE": str(folder / "home" / ".zsh_history"),
        "TMPDIR": str(folder / "tmp"),
        "XDG_CONFIG_HOME": str(folder / "xdg-config"),
        "XDG_DATA_HOME": str(folder / "xdg-data"),
        "XDG_CACHE_HOME": str(folder / "xdg-cache"),
        "ORCA_WORKBENCH_DATA_DIR": str(folder / "data"),
        "ORCA_APP_INSTANCE_DIR": str(folder / "instance"),
        "ORCA_UI_GEOMETRY_PATH": str(folder / "geometry.json"),
        "PATH": os.pathsep.join(path_parts),
        "SHELL": "/bin/zsh",
        # The login shell would put the machine's real tools, `gh` included, ahead of the fakes.
        "ORCA_SKIP_LOGIN_SHELL_PATH": "1",
        "LANG": "en_US.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "ORCA_BACKGROUND_LAUNCH": "1",
        "GATE_MODE": "journey",
        "GATE_JOURNEY": journey,
        "GATE_SHOTS": str(shots),
    }
    if repo is not None:
        env["GATE_REPO"] = str(repo)
    if journey == "golden-review-checks":
        env["GATE_GH_STATE"] = str(folder / "gh")
        env["GH_CONFIG_DIR"] = str(folder / "gh" / "config")
    if journey == "golden-gitlab-checks":
        env["GATE_GLAB_STATE"] = str(folder / "glab")
        env["GLAB_CONFIG_DIR"] = str(folder / "glab" / "config")
        env["GH_CONFIG_DIR"] = str(folder / "gh" / "config")
    if journey == "golden-source-control-commit":
        env["GATE_HOOK_MARKER"] = str(folder / "hooks" / ".e2e-pre-commit-ran")
    return env


# Posts hook events with the variables of its own terminal. With GATE_HOOK_SCRIPTS set, through
# the managed scripts that Electron Orca installs; else with the same request from curl.
HOOK_STUB = r"""#!/bin/sh
ctrl="$1"
send() {
  if [ -n "${GATE_HOOK_SCRIPTS:-}" ]; then
    printf '%s' "$2" | /bin/sh "$GATE_HOOK_SCRIPTS/$1-hook.sh" >/dev/null
  else
    . "$ORCA_AGENT_HOOK_ENDPOINT"
    printf '%s' "$2" | curl -sS -X POST "http://127.0.0.1:$ORCA_AGENT_HOOK_PORT/hook/$1" \
      -H "X-Orca-Agent-Hook-Token: $ORCA_AGENT_HOOK_TOKEN" -H "X-Orca-Pane-Key: $ORCA_PANE_KEY" \
      -H "Content-Type: application/json" --data-binary @-
  fi
}
step() { while [ ! -f "$ctrl/$1" ]; do sleep 0.02; done; }
sent() { printf 'HOOK_%s_SENT\n' "$1"; }
step prompt
send claude '{"hook_event_name":"SessionStart","source":"startup","session_id":"s1"}'
send claude '{"hook_event_name":"UserPromptSubmit","session_id":"s1","prompt":"run tests"}'
sent prompt
step subagent
send claude '{"hook_event_name":"SubagentStart","session_id":"s1","agent_id":"a1"}'
send claude '{"hook_event_name":"SubagentStop","session_id":"s1","agent_id":"a1"}'
sent subagent
step permission
send claude '{"hook_event_name":"PermissionRequest","session_id":"s1","tool_name":"Bash","tool_input":{"command":"rm -r build"}}'
sent permission
step stop
send claude '{"hook_event_name":"Stop","session_id":"s1","last_assistant_message":"All tests passed"}'
sent stop
step codex-prompt
send codex '{"hook_event_name":"UserPromptSubmit","session_id":"c1","turn_id":"t1","prompt":"go"}'
sent codex-prompt
step codex-stop
send codex '{"hook_event_name":"Stop","session_id":"c1","turn_id":"t1"}'
sent codex-stop
# The rest runs behind the prompt, which the relaunched gate waits for.
{
  step restarted
  send claude '{"hook_event_name":"UserPromptSubmit","session_id":"s2","prompt":"again"}'
  sent restarted
  step restarted-stop
  send claude '{"hook_event_name":"Stop","session_id":"s2"}'
  sent restarted-stop
} &
"""

FAKE_GH = r"""#!/bin/sh
# A stand-in for the GitHub CLI: answers from files in $GATE_GH_STATE, never the network.
d="$GATE_GH_STATE"
echo "$@" | tr '\n' ' ' >> "$d/calls"
echo >> "$d/calls"
mode=$(cat "$d/mode" 2>/dev/null || echo mixed)
if [ "$mode" = signedout ]; then
  echo 'To get started with GitHub CLI, please run:  gh auth login' >&2
  exit 4
fi
case "$*" in
  *rerun-failed-jobs*) touch "$d/rerun"; exit 0 ;;
  "pr view"*) echo '{"baseRefName":"main"}'; exit 0 ;;
  "pr merge"*) touch "$d/merged"; exit 0 ;;
  "pr create"*) cat > "$d/body"; echo mixed > "$d/mode"; exit 0 ;;
  "api graphql"*) ;;
  *) echo "unexpected gh call" >&2; exit 1 ;;
esac
state=OPEN; lint=FAILURE; test_status=IN_PROGRESS; test_conclusion=null
[ -f "$d/rerun" ] && lint=SUCCESS && test_status=COMPLETED && test_conclusion='"SUCCESS"'
[ -f "$d/merged" ] && state=MERGED
head=$(git rev-parse HEAD)
run() {
  printf '{"__typename":"CheckRun","name":"%s","databaseId":%s,"status":"%s","conclusion":%s,"startedAt":"2026-01-01T10:00:00Z","completedAt":%s,"checkSuite":{"databaseId":%s,"workflowRun":{"databaseId":%s,"event":"push","workflow":{"databaseId":%s}}}}' "$1" "$2" "$3" "$4" "$5" "$2" "$2" "$2"
}
checks="$(run build 1 COMPLETED '"SUCCESS"' '"2026-01-01T10:03:12Z"'),$(run lint 2 COMPLETED "\"$lint\"" '"2026-01-01T10:00:41Z"'),$(run 'test (macos)' 3 "$test_status" "$test_conclusion" null),$(run docs 4 COMPLETED '"SKIPPED"' null)"
pr=$(printf '{"number":42,"title":"Add the widget exporter","state":"%s","url":"https://github.com/acme/widgets/pull/42","isDraft":false,"mergeable":"MERGEABLE","mergeStateStatus":"UNSTABLE","reviewDecision":"APPROVED","baseRefName":"main","headRefOid":"%s","headRepositoryOwner":{"login":"acme"},"commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":false},"nodes":[%s]}},"checkSuites":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}]}}' "$state" "$head" "$checks")
[ "$mode" = none ] && pr=
printf '{"data":{"rateLimit":{"remaining":4999,"resetAt":"2026-01-01T11:00:00Z"},"r0":{"mergeCommitAllowed":true,"squashMergeAllowed":true,"rebaseMergeAllowed":false,"defaultBranchRef":{"name":"main"},"pullRequests":{"nodes":[%s]}}}}\n' "$pr"
"""


# Runs the hook command the journey copied out of the settings, with an event on stdin.
FAKE_CLAUDE = r"""#!/bin/sh
if [ "$1" = --version ]; then echo "2.1.300 (Claude Code)"; exit 0; fi
printf '{"hook_event_name":"%s","session_id":"s1","prompt":"hi"}' "$1" | /bin/sh "$HOME/hook-$1"
"""


def fake_cli(folder: Path, name: str, body: str) -> Path:
    bin_dir = folder / name / "bin"
    (folder / name / "config").mkdir(parents=True, exist_ok=True)
    bin_dir.mkdir(parents=True, exist_ok=True)
    script = bin_dir / name
    script.write_text(body)
    script.chmod(0o755)
    return bin_dir


def fake_gh(folder: Path) -> Path:
    return fake_cli(folder, "gh", FAKE_GH)


FAKE_GLAB = r"""#!/bin/sh
# A stand-in for the GitLab CLI: answers from files in $GATE_GLAB_STATE, never the network.
d="$GATE_GLAB_STATE"
echo "$@" | tr '\n' ' ' >> "$d/calls"
echo >> "$d/calls"
mode=$(cat "$d/mode" 2>/dev/null || echo mixed)
if [ "$1 $2" = "auth status" ]; then
  printf 'git.corp.example\n  Logged in to git.corp.example as dev\n' >&2
  exit 0
fi
if [ "$mode" = signedout ]; then
  echo 'glab: 401 Unauthorized (HTTP 401). Run glab auth login.' >&2
  exit 1
fi
for endpoint; do :; done
state=opened; lint=failed; macos=running
[ -f "$d/retried" ] && lint=success && macos=success
[ -f "$d/merged" ] && state=merged
head=$(git rev-parse HEAD)
job() { printf '{"id":%s,"name":"%s","status":"%s","allow_failure":%s,"duration":%s}' "$1" "$2" "$3" "$4" "$5"; }
mr=$(printf '{"iid":12,"title":"Add the widget exporter","state":"%s","draft":false,"web_url":"https://git.corp.example/acme/platform/widgets/-/merge_requests/12","sha":"%s","source_branch":"%s","source_project_id":7,"target_branch":"main","detailed_merge_status":"mergeable","has_conflicts":false}' "$state" "$head" "$(git symbolic-ref --short HEAD)")
case "$*" in
  *"-X POST"*"/jobs/2/retry"|*"-X POST"*"/jobs/4/retry") touch "$d/retried" ;;
  *"-X PUT"*"/merge_requests/12/merge") cat > "$d/merge-body"; touch "$d/merged" ;;
  *"-X POST"*"/merge_requests") cat > "$d/body"; echo mixed > "$d/mode" ;;
  *"-X GET"*) case "$endpoint" in
      *"/approvals") echo '{"approvals_left":0,"approved_by":[{"user":{}}]}' ;;
      *"/jobs?"*) printf '[%s,%s,%s,%s,%s]\n' "$(job 1 build success false 192)" "$(job 2 lint $lint false 41)" \
          "$(job 3 'test (macos)' $macos false null)" "$(job 4 audit failed true 12)" "$(job 5 deploy manual false null)" ;;
      *"/bridges?"*) echo '[]' ;;
      *"merge_requests?"*) if [ "$mode" = none ]; then echo '[]'; else echo "[$mr]"; fi ;;
      *"/merge_requests/"*) printf '%s,"head_pipeline":{"id":31,"project_id":7}}\n' "${mr%\}}" ;;
      *) echo '{"id":7,"default_branch":"main","merge_method":"merge","squash_option":"default_off"}' ;;
    esac ;;
  *) echo "unexpected glab call" >&2; exit 1 ;;
esac
"""


def tiny_png(width: int, height: int) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + bytes((40, 120, 200)) * width) * height
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows))
            + chunk(b"IEND", b""))


def seed_repo(folder: Path, journey: str) -> Path:
    repo = folder / "repo"
    (repo / "src").mkdir(parents=True)
    (repo / "README.md").write_text("# Orca E2E Test Repo\n\nSynthetic fixture.\n")
    (repo / "src/index.ts").write_text('export const hello = "world"\n')
    if journey == "golden-workspace-scripts":
        (repo / "orca.yaml").write_text(
            "scripts:\n"
            '  setup: echo "SETUP-v1 $ORCA_WORKSPACE_NAME"\n'
            "  archive: |\n    echo archive-ran\n    exit 3\n"
            "defaultTabs:\n"
            "  - title: Dev\n    command: echo TAB-OK\n"
        )
    if journey == "golden-markdown-preview":
        filler = "".join(f"Filler line {i}.\n\n" for i in range(60))
        (repo / "guide.md").write_text(
            "# Guide\n\n[Jump to the end](#the-end)\n\n[Other page](other.md)\n\n"
            f"{filler}## The End\n\n{filler}")
        (repo / "other.md").write_text("# Other\n\nSecond page.\n")
        (repo / "pic.png").write_bytes(tiny_png(64, 48))
    git_env = {
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        "HOME": str(folder / "home"),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_AUTHOR_NAME": "Orca E2E",
        "GIT_AUTHOR_EMAIL": "orca-e2e@example.invalid",
        "GIT_COMMITTER_NAME": "Orca E2E",
        "GIT_COMMITTER_EMAIL": "orca-e2e@example.invalid",
    }
    for args in (
        ["init", "-q", "-b", "main"],
        ["config", "user.name", "Orca E2E"],
        ["config", "user.email", "orca-e2e@example.invalid"],
        ["add", "."],
        ["commit", "-q", "-m", "initial"],
    ):
        sp.run(["git", *args], cwd=repo, env=git_env, check=True)
    if journey == "golden-source-control-commit":
        hooks = folder / "hooks"
        hooks.mkdir()
        hook = hooks / "pre-commit"
        hook.write_text('#!/bin/sh\nprintf ran > "$(dirname "$0")/.e2e-pre-commit-ran"\n')
        hook.chmod(0o755)
        sp.run(["git", "config", "core.hooksPath", str(hooks)], cwd=repo, env=git_env, check=True)
    return repo


def measure_footprint(pid: int, folder: Path) -> float:
    if sys.platform != "darwin":
        return 0.0
    report = folder / "footprint.json"
    pids = [pid]
    found = sp.run(["pgrep", "-P", str(pid)], capture_output=True, text=True)
    pids.extend(int(x) for x in found.stdout.split())
    res = sp.run(["footprint", "-j", report, *map(str, pids)], capture_output=True)
    if res.returncode != 0 or not report.exists():
        return 0.0
    data = json.loads(report.read_text())
    return sum(p["footprint"] for p in data.get("processes", [])) / (2**20)


def tree_pids(root_pid: int) -> list[int]:
    pids = [root_pid]
    todo = [root_pid]
    while todo:
        cur = todo.pop()
        found = sp.run(["pgrep", "-P", str(cur)], capture_output=True, text=True)
        for x in found.stdout.split():
            child = int(x)
            if child not in pids:
                pids.append(child)
                todo.append(child)
    return pids


def run_journey(binary: Path, journey: str, shots: Path) -> dict:
    before = snapshot_outside()
    with tempfile.TemporaryDirectory(prefix=f"orca-j-{journey}-", dir=DEFAULT_TMP_PARENT) as td:
        folder = Path(td).resolve()
        for sub in ("home", "tmp", "xdg-config", "xdg-data", "xdg-cache", "data", "instance"):
            (folder / sub).mkdir(parents=True)
        repo = (
            seed_repo(folder, journey)
            if journey
            in (
                "golden-worktree-create-switch",
                "golden-file-open-edit-save",
                "golden-source-control-commit",
                "golden-conflict-review", "golden-source-control-open-diff",
                "golden-worktree-remove-dirty",
                "golden-review-checks",
                "golden-gitlab-checks",
                "golden-markdown-preview",
                "golden-workspace-scripts",
                "golden-chat",
                "golden-chat-edges",
            )
            else None
        )
        env = minimal_env(folder, journey, shots, repo)
        # Measurement switch for the large conflicted file.
        env.update({k: v for k, v in os.environ.items() if k in ("GATE_BIG_CONFLICT", "GATE_HOOK_SCRIPTS")})
        if Path(env["HOME"]).resolve() != folder / "home" or folder == REAL_HOME:
            raise RuntimeError("Journey HOME must be inside the temporary fixture")
        if journey == "golden-workspace-terminals":
            # Seed 2 workspaces so workspace 0 opens normally and workspace 1 is a never-opened missing dir.
            seed_env = dict(env, GATE_MODE="seed", GATE_WORKSPACES="2")
            sp.run([str(binary)], cwd=folder, env=seed_env, check=True, stdout=sp.DEVNULL)
            missing_dir = (folder / "workspaces" / "project-001").resolve()
            shutil.rmtree(missing_dir)
            env["GATE_MISSING_DIR"] = str(missing_dir)
        started = time.monotonic()
        startup_ms = 0.0
        footprint_mib = 0.0
        stderr_buf: list[str] = []
        ok = False
        error_msg = ""
        leaked_files: list[str] = []
        child_pids: list[int] = []

        if journey in (
            "golden-restart-terminals", "golden-settings-persist", "golden-agent-status", "golden-chat",
        ):
            try:
                sp.run([binary], cwd=folder, env=dict(env, GATE_FIRST="1"),
                       input="\n", text=True, check=True, timeout=120 if journey == "golden-chat" else 20)
            except BaseException:
                stop_daemon(folder, binary.with_name("orcad"))
                raise
            if journey == "golden-chat":
                # The app and its daemon both restart.
                stop_daemon(folder, binary.with_name("orcad"))
        launched_wall = time.time()
        proc = sp.Popen(
            [str(binary)],
            cwd=folder,
            env=env,
            stdin=sp.PIPE,
            stdout=sp.PIPE,
            stderr=sp.PIPE,
            text=True,
        )
        try:
            assert proc.stdout is not None
            for line in proc.stdout:
                line = line.strip()
                if line.startswith("mark ready "):
                    at = float(line.split()[2])
                    startup_ms = (at - launched_wall) * 1000.0
                elif line.startswith(("image ", "conflict_open ", "conflict_typing ")):
                    print(line, flush=True)
                elif line == f"journey_ok {journey}":
                    ok = True
                elif line == "footprint_ready":
                    child_pids = [p for p in tree_pids(proc.pid) if p != proc.pid]
                    leaked_files = check_open_files(proc.pid, folder, shots)
                    footprint_mib = measure_footprint(proc.pid, folder)
                    if proc.stdin:
                        proc.stdin.write("\n")
                        proc.stdin.flush()
            rc = proc.wait(timeout=15)
            stop_daemon(folder, binary.with_name("orcad"))
            # Verify quitting left no orphan child processes.
            orphans = []
            for _ in range(40):
                orphans = []
                for cp in child_pids:
                    try:
                        os.kill(cp, 0)
                        orphans.append(cp)
                    except ProcessLookupError:
                        pass
                if not orphans:
                    break
                time.sleep(0.025)
            if orphans:
                ok = False
                error_msg = (error_msg + f"\nOrphan child processes survived quit: {orphans}").strip()
            stderr_text = proc.stderr.read() if proc.stderr else ""
            if stderr_text:
                stderr_buf.append(stderr_text)
            if rc != 0 or not ok:
                ok = False
                error_msg = error_msg or stderr_text.strip() or f"exit={rc}"
        except Exception as exc:  # noqa: BLE001
            proc.kill()
            proc.wait()
            error_msg = str(exc)
        finally:
            stop_daemon(folder, binary.with_name("orcad"))
        duration_ms = (time.monotonic() - started) * 1000.0

    after = snapshot_outside()
    changed = sorted(k for k in set(before) | set(after) if before.get(k) != after.get(k))
    if changed:
        ok = False
        error_msg = (error_msg + f"\nWrote outside temp dir: {changed[:10]}").strip()
    if leaked_files:
        ok = False
        error_msg = (error_msg + f"\nOpen writable files outside temp dir: {leaked_files[:10]}").strip()

    shot_name = f"gate-journey-{journey}.png" if ok else f"gate-fail-{journey}.png"
    shot_path = shots / shot_name
    return {
        "journey": journey,
        "ok": ok,
        "duration_ms": duration_ms,
        "startup_ms": startup_ms,
        "footprint_mib": footprint_mib,
        "shot": str(shot_path) if shot_path.exists() else "(missing)",
        "error": error_msg,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", help="Path to orca-app binary built with --features gate")
    parser.add_argument("--journey", action="append", help="Run only named journey (repeatable)")
    parser.add_argument("--shots", default=str(DEFAULT_SHOTS), help="Screenshot output directory")
    args = parser.parse_args()

    binary = find_binary(args.bin)
    print(f"orca-app binary: {binary}", flush=True)
    if b"GATE_MODE" not in binary.read_bytes():
        raise SystemExit(f"{binary} was not built with the gate feature")

    shots = Path(args.shots).resolve()
    shots.mkdir(parents=True, exist_ok=True)
    selected = args.journey or JOURNEYS

    results = []
    suite_start = time.monotonic()
    for name in selected:
        results.append(run_journey(binary, name, shots))
    total_s = time.monotonic() - suite_start

    print(f"{'JOURNEY':<34} {'STATUS':<6} {'DURATION':>9} {'STARTUP':>9} {'FOOTPRINT':>10}  SCREENSHOT")
    for r in results:
        status = "PASS" if r["ok"] else "FAIL"
        print(
            f"{r['journey']:<34} {status:<6} "
            f"{r['duration_ms']:>6.0f} ms {r['startup_ms']:>6.0f} ms "
            f"{r['footprint_mib']:>6.1f} MiB  {r['shot']}"
        )
        if not r["ok"]:
            print(f"  ERROR ({r['journey']}):\n{r['error']}\n", file=sys.stderr)
    print(f"Total: {sum(r['ok'] for r in results)}/{len(results)} passed in {total_s:.2f} s")
    return 0 if all(r["ok"] for r in results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
