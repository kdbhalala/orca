_orca_wsl_shell=$(getent passwd "$(id -un)" 2>/dev/null | cut -d: -f7)
if [ -z "$_orca_wsl_shell" ] || [ ! -x "$_orca_wsl_shell" ]; then
  _orca_wsl_shell="${SHELL:-/bin/bash}"
fi
if [ -z "$_orca_wsl_shell" ] || [ ! -x "$_orca_wsl_shell" ]; then
  _orca_wsl_shell=/bin/sh
fi
_orca_wsl_shell_name=$(basename "$_orca_wsl_shell" | tr "[:upper:]" "[:lower:]")
case "$_orca_wsl_shell_name" in
  sh|dash) exec "$_orca_wsl_shell" -lc '__ORCA_COMMAND__' ;;
  bash|zsh|ksh|mksh|ash) exec "$_orca_wsl_shell" -ilc '__ORCA_COMMAND__' ;;
  *) exec /bin/sh -lc '__ORCA_COMMAND__' ;;
esac