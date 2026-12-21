{ _orca_root_start() { _orca_start=${20-}; }; _orca_start=; IFS= read -r _orca_boot < /proc/sys/kernel/random/boot_id && IFS= read -r _orca_stat < /proc/$$/stat && _orca_root_start ${_orca_stat##*") "} && [ -n "$_orca_start" ] && printf '\033]777;orca-wsl-root:%s:%s:%s\007' "$$" "$_orca_boot" "$_orca_start"; true; } 2>/dev/null && _orca_wsl_shell=$(getent passwd "$(id -un)" 2>/dev/null | cut -d: -f7)
if [ -z "$_orca_wsl_shell" ] || [ ! -x "$_orca_wsl_shell" ]; then
  _orca_wsl_shell="${SHELL:-/bin/bash}"
fi
if [ -z "$_orca_wsl_shell" ] || [ ! -x "$_orca_wsl_shell" ]; then
  _orca_wsl_shell=/bin/sh
fi
_orca_shell_ready_root=""
if [ -n "${ORCA_SHELL_READY_ROOT:-}" ]; then
  _orca_shell_ready_root="${ORCA_SHELL_READY_ROOT%/}"
elif [ -n "${ORCA_USER_DATA_PATH:-}" ]; then
  _orca_shell_ready_root="${ORCA_USER_DATA_PATH%/}/shell-ready"
fi
_orca_ready_pending=""
case ",${ORCA_SHELL_FEATURES:-}," in
  *,ready,*) _orca_ready_pending=1 ;;
esac
_orca_wsl_shell_name=$(basename "$_orca_wsl_shell" | tr "[:upper:]" "[:lower:]")
case "$_orca_wsl_shell_name" in
  bash)
    if [ -n "${_orca_shell_ready_root:-}" ] && [ -f "${_orca_shell_ready_root}/bash/rcfile" ]; then
      exec "$_orca_wsl_shell" --rcfile "${_orca_shell_ready_root}/bash/rcfile"
    fi
    ;;
  fish)
    _orca_fish_version=$("$_orca_wsl_shell" --version 2>&1)
    case "${_orca_fish_version##*version }" in
      [01].*|2.[0-6]|2.[0-6].*) ;;
      *)
        _orca_fish_ready=""
        if [ -n "$_orca_ready_pending" ]; then
          _orca_fish_ready='
printf "\033]777;orca-shell-ready\007"
'
          unset ORCA_SHELL_FEATURES
        fi
        exec "$_orca_wsl_shell" -l -C '# Preserve managed CODEX_HOME after user fish config.
test -n "$ORCA_CODEX_HOME"; and set -gx CODEX_HOME "$ORCA_CODEX_HOME"
# Why captured: an unquoted (type -t codex) expands to zero words when codex is
# absent, leaving "test = file" — fish then errors instead of failing closed.
# Quoting in place is not the fix; fish never substitutes inside double quotes.
set -l __orca_codex_type (type -t codex 2>/dev/null)
if test "$__orca_codex_type" = file
  function codex
    if test -x "$ORCA_CODEX_LAUNCH_PREFLIGHT"
      command "$ORCA_CODEX_LAUNCH_PREFLIGHT" agent hooks prepare-codex >/dev/null 2>&1; or true
    end
    if test "$ORCA_CODEX_ISOLATE" != 0; and not string match -qr -- '\''^(agents|queue|--remote|--remote=.*)$'\'' $argv
      test -n "$ORCA_TERMINAL_HANDLE"; and not string match -q -- "*'\''*" "$ORCA_TERMINAL_HANDLE"; and set argv -c "shell_environment_policy.set.ORCA_TERMINAL_HANDLE='\''$ORCA_TERMINAL_HANDLE'\''" $argv
      test -n "$ORCA_PANE_KEY"; and not string match -q -- "*'\''*" "$ORCA_PANE_KEY"; and set argv -c "shell_environment_policy.set.ORCA_PANE_KEY='\''$ORCA_PANE_KEY'\''" $argv
      test -n "$ORCA_WORKTREE_ID"; and not string match -q -- "*'\''*" "$ORCA_WORKTREE_ID"; and set argv -c "shell_environment_policy.set.ORCA_WORKTREE_ID='\''$ORCA_WORKTREE_ID'\''" $argv
      test -n "$ORCA_WORKSPACE_ID"; and not string match -q -- "*'\''*" "$ORCA_WORKSPACE_ID"; and set argv -c "shell_environment_policy.set.ORCA_WORKSPACE_ID='\''$ORCA_WORKSPACE_ID'\''" $argv
      test -n "$ORCA_USER_DATA_PATH"; and not string match -q -- "*'\''*" "$ORCA_USER_DATA_PATH"; and set argv -c "shell_environment_policy.set.ORCA_USER_DATA_PATH='\''$ORCA_USER_DATA_PATH'\''" $argv
      if test "$SSH_CONNECTION" = '\''127.0.0.1 0 127.0.0.1 0'\''; or begin; test "$ORCA_REMOTE_VIEWER_CLIPBOARD" = 1; and not set -q SSH_CONNECTION; and not set -q SSH_TTY; end
        set argv -c "shell_environment_policy.set.SSH_CONNECTION='\'''\''" $argv
      end
    end
    if test "$ORCA_CODEX_ISOLATE" != 0; and not string match -qr -- '\''^(agents|queue|--remote|--no-daemon|--remote=.*)$'\'' $argv; and command codex --help 2>/dev/null </dev/null | string match -q -- '\''*--no-daemon*'\''
      set argv --no-daemon $argv
    end
    # A top-level and-chain keeps -l scoped to this function on fish before 3.5.
    test "$ORCA_IMAGE_PROTOCOL" = '\''kitty'\''; and not set -q KITTY_WINDOW_ID; and set -lx KITTY_WINDOW_ID '\''0'\''
    if test "$ORCA_REMOTE_VIEWER_CLIPBOARD" = 1; and not set -q SSH_CONNECTION; and not set -q SSH_TTY
      set -lx SSH_CONNECTION '\''127.0.0.1 0 127.0.0.1 0'\''
      command codex $argv
    else
      command codex $argv
    end
  end
end
set -e __orca_codex_type
set -l __orca_claude_type (type -t claude 2>/dev/null)
if test "$__orca_claude_type" = file; and begin; test -n "$ORCA_CLAUDE_PROFILE_POINTER"; or test -n "$ORCA_CLAUDE_HOOK_PLUGIN_DIR"; or test "$ORCA_IMAGE_PROTOCOL" = '\''kitty'\''; end
  function __orca_claude_hook_plugin
    set -l plugin "$ORCA_CLAUDE_HOOK_PLUGIN_DIR"
    test -n "$argv[1]"; and test "$argv[1]" != "$ORCA_CLAUDE_INJECTED_CONFIG_DIR"; and test -n "$plugin"; or return 0
    set -l sep '\'':'\''
    string match -qr '\''^[A-Za-z]:'\'' -- "$plugin"; and set sep '\'';'\''
    contains -- "$plugin" (string split -- $sep "$CLAUDE_CODE_PLUGIN_DIRS"); and return 0
    test -f "$plugin/hooks/hooks.json"; or return 0
    test -f "$argv[1]/settings.json"; and string match -qr -- '\''\.orca.{1,2}agent-hooks|orca-agent-hook\.exe|-EncodedCommand JABQAHIAbwBnAHIAZQBzAHMAUAByAGUAZgBlAHIAZQBuAGMAZQA9ACcAUwBpAGwAZQBuAHQAbAB5AEMAbwBuAHQAaQBuAHUAZQAnADsA'\'' < "$argv[1]/settings.json"; and return 0
    if test -n "$CLAUDE_CODE_PLUGIN_DIRS"; echo "$CLAUDE_CODE_PLUGIN_DIRS$sep$plugin"; else; echo "$plugin"; end
  end
  function claude
    test "$ORCA_IMAGE_PROTOCOL" = '\''kitty'\''; and not set -q CLAUDE_CODE_FORCE_TERMINAL_IMAGES; and set -lx CLAUDE_CODE_FORCE_TERMINAL_IMAGES 1
    if test -z "$ORCA_CLAUDE_PROFILE_POINTER"
      set -l plugins (__orca_claude_hook_plugin "$CLAUDE_CONFIG_DIR")
      test -n "$plugins"; and set -lx CLAUDE_CODE_PLUGIN_DIRS "$plugins"
      command claude $argv
      return $status
    end
    set -l pointer (string replace -r '\''^~/'\'' "$HOME/" -- "$ORCA_CLAUDE_PROFILE_POINTER")
    set -l profile (cat "$pointer" 2>/dev/null)
    set -l own (string trim -r -c / -- "$ORCA_CLAUDE_USER_CONFIG_DIR")
    set -l current (string trim -r -c / -- "$CLAUDE_CONFIG_DIR")
    if test -n "$CLAUDE_CONFIG_DIR"; and test "$CLAUDE_CONFIG_DIR" != "$ORCA_CLAUDE_INJECTED_CONFIG_DIR"; and begin; test -z "$own"; or test "$current" != "$own"; end
      set -l plugins (__orca_claude_hook_plugin "$CLAUDE_CONFIG_DIR")
      test -n "$plugins"; and set -lx CLAUDE_CODE_PLUGIN_DIRS "$plugins"
      command claude $argv
      return $status
    end
    if test -z "$profile"; and test -n "$CLAUDE_CONFIG_DIR"; and test -n "$ORCA_CLAUDE_USER_CONFIG_DIR"
      set -l plugins (__orca_claude_hook_plugin "$ORCA_CLAUDE_USER_CONFIG_DIR")
      test -n "$plugins"; and set -lx CLAUDE_CODE_PLUGIN_DIRS "$plugins"
      command env -u ORCA_CLAUDE_INJECTED_CONFIG_DIR CLAUDE_CONFIG_DIR="$ORCA_CLAUDE_USER_CONFIG_DIR" claude $argv
      return $status
    end
    if test -z "$profile"
      command env -u CLAUDE_CONFIG_DIR -u ORCA_CLAUDE_INJECTED_CONFIG_DIR claude $argv
      return $status
    end
    if not string match -qr '\''^(/|[A-Za-z]:)'\'' -- "$profile"
      return 1
    end
    test -d "$profile"; or mkdir -p -m 700 -- "$profile" 2>/dev/null
    command env -u CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CONFIG_DIR="$profile" ORCA_CLAUDE_INJECTED_CONFIG_DIR="$profile" claude $argv
  end
end
set -e __orca_claude_type

function __orca_cwd_report --on-event fish_prompt
  if not set -q __orca_cwd_reported; or test "$PWD" != "$__orca_cwd_reported"
    set -g __orca_cwd_encoded (string escape --style=url -- "$PWD")
    set -g __orca_cwd_reported "$PWD"
  end
  builtin printf '\''\033]7;file://localhost%s\007'\'' "$__orca_cwd_encoded"
end
if set -q fish_pid; and not functions -q exit
    function exit
        set -l __orca_status $status
        if test (count $argv) -gt 1
            builtin exit $argv
            return
        end
        set -q argv[1]; and set __orca_status $argv[1]
        set -l __orca_handlers (functions --handlers 2>/dev/null | string replace -rf '\''^\S+ (\S+)$'\'' '\''$1'\'')
        set -l __orca_in_handler
        for __orca_frame in (status stack-trace | string replace -rf "^in function '\''([^'\'']*)'\''.*" '\''$1'\'')[2..-1]
            contains -- $__orca_frame $__orca_handlers; and set __orca_in_handler 1
        end
        if not status is-command-substitution; and not jobs -q; and not set -q __orca_in_handler[1]
            and string match -qr '\''^[0-9]+$'\'' -- $__orca_status
            printf '\''\033]777;orca-shell-exit:%s\007'\'' $__orca_status
        end
        builtin exit $__orca_status
    end
end'"$_orca_fish_ready"
        ;;
    esac
    ;;
  zsh)
    if [ -n "${_orca_shell_ready_root:-}" ] && [ -d "${_orca_shell_ready_root}/zsh" ]; then
      export ZDOTDIR="${_orca_shell_ready_root}/zsh"
      _orca_ready_pending=""
    fi
    ;;
  sh|dash|ash)
    if [ -n "${_orca_shell_ready_root:-}" ] && [ -f "${_orca_shell_ready_root}/sh/env" ]; then
      case "$_orca_shell_ready_root" in
        *'$'*|*'`'*|*'\'*) ;;
        *)
          if [ -n "${ENV+x}" ]; then export ORCA_WSL_USER_ENV="$ENV"; fi
          export ENV="${_orca_shell_ready_root}/sh/env"
          ;;
      esac
    fi
    ;;
esac
if [ -n "$_orca_ready_pending" ]; then
  unset ORCA_SHELL_FEATURES
  printf "\033]777;orca-shell-ready\007"
fi
exec "$_orca_wsl_shell" -l