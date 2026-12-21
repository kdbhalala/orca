# Orca-generated. Loaded only because Orca put this directory on
# XDG_DATA_DIRS for one fish launch; the first thing it does is take it off.
function __orca_fish_xdg_handoff
    set -q ORCA_FISH_XDG_DATA_DIRS_PREFIX; or return 0
    set -l prefix "$ORCA_FISH_XDG_DATA_DIRS_PREFIX"
    set -e -g ORCA_FISH_XDG_DATA_DIRS_PREFIX
    set -l dirs (string replace -- ":$prefix:" : ":$XDG_DATA_DIRS:")
    set dirs (string replace -r -a -- '^:|:$' '' "$dirs")
    if test -n "$dirs"
        set -gx XDG_DATA_DIRS "$dirs"
    else
        set -e -g XDG_DATA_DIRS
    end


    status is-interactive; or return 0
function __orca_cwd_report --on-event fish_prompt
  if not set -q __orca_cwd_reported; or test "$PWD" != "$__orca_cwd_reported"
    set -g __orca_cwd_encoded (string escape --style=url -- "$PWD")
    set -g __orca_cwd_reported "$PWD"
  end
  builtin printf '\033]7;file://localhost%s\007' "$__orca_cwd_encoded"
end
    function __orca_define_codex --on-event fish_prompt
        functions -e __orca_define_codex
        if set -q ORCA_CLI_BIN_DIR; and test -n "$ORCA_CLI_BIN_DIR"
          if not set -q PATH[1]; or test "x$PATH[1]" != "x$ORCA_CLI_BIN_DIR"
            set -l _orca_path_rest
            for _orca_path_entry in $PATH
              if test "x$_orca_path_entry" != "x$ORCA_CLI_BIN_DIR"
                set -a _orca_path_rest "$_orca_path_entry"
              end
            end
            set -gx PATH "$ORCA_CLI_BIN_DIR" $_orca_path_rest
          end
        end
        if set -q ORCA_MANAGED_AGENT_PATH
          for _orca_agent_dir in $ORCA_MANAGED_AGENT_PATH
            if test -n "$_orca_agent_dir"; and not contains -- "$_orca_agent_dir" $PATH
              set -gx PATH $PATH "$_orca_agent_dir"
            end
          end
        end
        if set -q ORCA_DATA_ACCOUNT_DATA_HOME; and test -n "$ORCA_DATA_ACCOUNT_DATA_HOME"
            set -gx XDG_DATA_HOME "$ORCA_DATA_ACCOUNT_DATA_HOME"
            set -gx XDG_STATE_HOME "$ORCA_DATA_ACCOUNT_STATE_HOME"
            if test "$ORCA_DATA_ACCOUNT_PROVIDER" = opencode
                set -gx OPENCODE_AUTH_CONTENT ''
                set -gx OPENCODE_DB opencode.db
            end
        end
# Preserve managed CODEX_HOME after user fish config.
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
    if test "$ORCA_CODEX_ISOLATE" != 0; and not string match -qr -- '^(agents|queue|--remote|--remote=.*)$' $argv
      test -n "$ORCA_TERMINAL_HANDLE"; and not string match -q -- "*'*" "$ORCA_TERMINAL_HANDLE"; and set argv -c "shell_environment_policy.set.ORCA_TERMINAL_HANDLE='$ORCA_TERMINAL_HANDLE'" $argv
      test -n "$ORCA_PANE_KEY"; and not string match -q -- "*'*" "$ORCA_PANE_KEY"; and set argv -c "shell_environment_policy.set.ORCA_PANE_KEY='$ORCA_PANE_KEY'" $argv
      test -n "$ORCA_WORKTREE_ID"; and not string match -q -- "*'*" "$ORCA_WORKTREE_ID"; and set argv -c "shell_environment_policy.set.ORCA_WORKTREE_ID='$ORCA_WORKTREE_ID'" $argv
      test -n "$ORCA_WORKSPACE_ID"; and not string match -q -- "*'*" "$ORCA_WORKSPACE_ID"; and set argv -c "shell_environment_policy.set.ORCA_WORKSPACE_ID='$ORCA_WORKSPACE_ID'" $argv
      test -n "$ORCA_USER_DATA_PATH"; and not string match -q -- "*'*" "$ORCA_USER_DATA_PATH"; and set argv -c "shell_environment_policy.set.ORCA_USER_DATA_PATH='$ORCA_USER_DATA_PATH'" $argv
      if test "$SSH_CONNECTION" = '127.0.0.1 0 127.0.0.1 0'; or begin; test "$ORCA_REMOTE_VIEWER_CLIPBOARD" = 1; and not set -q SSH_CONNECTION; and not set -q SSH_TTY; end
        set argv -c "shell_environment_policy.set.SSH_CONNECTION=''" $argv
      end
    end
    if test "$ORCA_CODEX_ISOLATE" != 0; and not string match -qr -- '^(agents|queue|--remote|--no-daemon|--remote=.*)$' $argv; and command codex --help 2>/dev/null </dev/null | string match -q -- '*--no-daemon*'
      set argv --no-daemon $argv
    end
    # A top-level and-chain keeps -l scoped to this function on fish before 3.5.
    test "$ORCA_IMAGE_PROTOCOL" = 'kitty'; and not set -q KITTY_WINDOW_ID; and set -lx KITTY_WINDOW_ID '0'
    if test "$ORCA_REMOTE_VIEWER_CLIPBOARD" = 1; and not set -q SSH_CONNECTION; and not set -q SSH_TTY
      set -lx SSH_CONNECTION '127.0.0.1 0 127.0.0.1 0'
      command codex $argv
    else
      command codex $argv
    end
  end
end
set -e __orca_codex_type
set -l __orca_claude_type (type -t claude 2>/dev/null)
if test "$__orca_claude_type" = file; and begin; test -n "$ORCA_CLAUDE_PROFILE_POINTER"; or test -n "$ORCA_CLAUDE_HOOK_PLUGIN_DIR"; or test "$ORCA_IMAGE_PROTOCOL" = 'kitty'; end
  function __orca_claude_hook_plugin
    set -l plugin "$ORCA_CLAUDE_HOOK_PLUGIN_DIR"
    test -n "$argv[1]"; and test "$argv[1]" != "$ORCA_CLAUDE_INJECTED_CONFIG_DIR"; and test -n "$plugin"; or return 0
    set -l sep ':'
    string match -qr '^[A-Za-z]:' -- "$plugin"; and set sep ';'
    contains -- "$plugin" (string split -- $sep "$CLAUDE_CODE_PLUGIN_DIRS"); and return 0
    test -f "$plugin/hooks/hooks.json"; or return 0
    test -f "$argv[1]/settings.json"; and string match -qr -- '\.orca.{1,2}agent-hooks|orca-agent-hook\.exe|-EncodedCommand JABQAHIAbwBnAHIAZQBzAHMAUAByAGUAZgBlAHIAZQBuAGMAZQA9ACcAUwBpAGwAZQBuAHQAbAB5AEMAbwBuAHQAaQBuAHUAZQAnADsA' < "$argv[1]/settings.json"; and return 0
    if test -n "$CLAUDE_CODE_PLUGIN_DIRS"; echo "$CLAUDE_CODE_PLUGIN_DIRS$sep$plugin"; else; echo "$plugin"; end
  end
  function claude
    test "$ORCA_IMAGE_PROTOCOL" = 'kitty'; and not set -q CLAUDE_CODE_FORCE_TERMINAL_IMAGES; and set -lx CLAUDE_CODE_FORCE_TERMINAL_IMAGES 1
    if test -z "$ORCA_CLAUDE_PROFILE_POINTER"
      set -l plugins (__orca_claude_hook_plugin "$CLAUDE_CONFIG_DIR")
      test -n "$plugins"; and set -lx CLAUDE_CODE_PLUGIN_DIRS "$plugins"
      command claude $argv
      return $status
    end
    set -l pointer (string replace -r '^~/' "$HOME/" -- "$ORCA_CLAUDE_PROFILE_POINTER")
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
    if not string match -qr '^(/|[A-Za-z]:)' -- "$profile"
      return 1
    end
    test -d "$profile"; or mkdir -p -m 700 -- "$profile" 2>/dev/null
    command env -u CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CONFIG_DIR="$profile" ORCA_CLAUDE_INJECTED_CONFIG_DIR="$profile" claude $argv
  end
end
set -e __orca_claude_type

    end
end
__orca_fish_xdg_handoff
functions -e __orca_fish_xdg_handoff
