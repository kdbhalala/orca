sh -c '
export LC_ALL=C GIT_TERMINAL_PROMPT=0 GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1 GLAB_CHECK_UPDATE=false GLAB_SEND_TELEMETRY=false
cd "$HOME" || exit 1
kill_tree() {
    kill -STOP "$1" 2>/dev/null
    for pid in $(ps -A -o pid= -o ppid= | while read -r p parent; do [ "$parent" = "$1" ] && echo "$p"; done); do
        kill_tree "$pid"
    done
    kill -KILL "$1" 2>/dev/null
}
# macOS has no timeout(1); the trap takes the sleep down with its watchdog.
bounded() {
    seconds=$1
    shift
    "$@" </dev/null &
    child=$!
    (
        trap "kill \$! 2>/dev/null; exit" TERM
        sleep "$seconds" &
        wait $!
        kill_tree "$child"
    ) >/dev/null 2>&1 &
    dog=$!
    status=0
    wait "$child" 2>/dev/null || status=$?
    kill "$dog" 2>/dev/null
    wait "$dog" 2>/dev/null
    return "$status"
}
shell=${SHELL:-}
case "${shell##*/}" in
    bash | zsh | fish) mode=-ilc ;;
    sh | dash) mode=-lc ;;
    *) mode= ;;
esac
if [ -n "$mode" ]; then
    login=$(HISTFILE=/dev/null bounded 5 "$shell" "$mode" "printf \"__ORCA_PATH__%s\n\" \"\$PATH\"" 2>/dev/null | grep "^__ORCA_PATH__" | tail -n 1)
    [ -n "$login" ] && PATH=${login#__ORCA_PATH__}:$PATH
fi
while IFS= read -r name; do
    command -v "$name" >/dev/null 2>&1 && printf "agent %s\n" "$name"
done
probe() {
    command -v "$1" >/dev/null 2>&1 || return 0
    version=$(bounded 4 "$1" --version 2>/dev/null | head -c 256 | head -n 1)
    status=0
    if [ "$#" -gt 1 ]; then
        bounded 4 "$@" >/dev/null 2>&1 || status=$?
    fi
    printf "%s %s %s\n" "$1" "$status" "$version"
}
probe git &
probe gh auth status &
probe glab auth status &
probe claude auth status &
probe codex login status &
wait
echo end
'
