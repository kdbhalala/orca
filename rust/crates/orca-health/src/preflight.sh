sh -c '
export LC_ALL=C GIT_TERMINAL_PROMPT=0 GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1 GLAB_CHECK_UPDATE=false GLAB_SEND_TELEMETRY=false
cd "$HOME" || exit 1
while IFS= read -r name; do
    command -v "$name" >/dev/null 2>&1 && printf "agent %s\n" "$name"
done
probe() {
    command -v "$1" >/dev/null 2>&1 || return 0
    version=$(timeout -k 1 4 "$1" --version 2>/dev/null | head -c 256 | head -n 1)
    status=0
    if [ "$#" -gt 1 ]; then
        timeout -k 1 4 "$@" </dev/null >/dev/null 2>&1 || status=$?
    fi
    printf "%s %s %s\n" "$1" "$status" "$version"
}
command -v timeout >/dev/null 2>&1 || exit 125
probe git &
probe gh auth status &
probe glab auth status &
probe claude auth status &
probe codex login status &
wait
echo end
'
