set -eu
umask 077
cd "$root"
mkdir update.lock
cleanup() {
    if [ -n "${pid:-}" ]; then kill "$pid" 2>/dev/null || true; wait "$pid" || true; fi
    rm -rf update.lock
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
if ! command -v zstd >/dev/null; then PATH="$PATH:/opt/homebrew/bin:/usr/local/bin"; fi
zstd -dq "$file" -o update.lock/bin
if command -v sha256sum >/dev/null; then
    sum=$(sha256sum update.lock/bin)
else
    sum=$(shasum -a 256 update.lock/bin)
fi
[ "${sum%% *}" = "$hash" ]
chmod 700 update.lock/bin
update.lock/bin serve --data-dir "$root/update.lock/probe" --no-pairing --port 0 --json </dev/null >update.lock/ready 2>/dev/null &
pid=$!
tries=0
until grep -q '"orca_server_ready"' update.lock/ready; do
    kill -0 "$pid" 2>/dev/null || exit 1
    tries=$((tries+1))
    [ "$tries" -lt 100 ] || exit 1
    sleep 0.1
done
kill "$pid"
wait "$pid" || true
pid=
slot="./orcad-$hash"
mv -f update.lock/bin "$slot"
printf '%s' "$hash" >update.lock/active
if [ "$live" = 1 ]; then
    ./handover-v75 "$root/orcad-$hash" </dev/null
fi
mv -f update.lock/active active
