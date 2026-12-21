#!/bin/bash
# Run from an exported #1838 tree. Pass the patched copy of deploy-core.sh.
# Reuse the submitted sandbox helpers. No real unit or API is contacted.
set -eu
src=$(realpath "${1:?patched copy of deploy-core.sh}")
suite=scripts/deploy_core_held_test.sh
grep -q '^sandbox()' "$suite"
grep -q '^echo "== 1:' "$suite"
grep -q '^R=/srv/development/debian/releases/daimon-core$' "$src"
box=$(mktemp -d)
trap 'rm -rf -- "$box"' EXIT
cp scripts/core_rollback_guard.py "$box/"
export TMPDIR=$box
mkdir "$box/bin"
printf '#!/bin/sh\nif [ "$1" = 3 ]; then exec /usr/bin/sleep 0.04; else exec /usr/bin/sleep "$@"; fi\n' >"$box/bin/sleep"
chmod +x "$box/bin/sleep"
sed '/^echo "== 1:/,$d' "$suite" >"$box/check"
cat >>"$box/check" <<'CHECK'
sandbox late A B clear
wake_aware
health 2 '{"rollback":{"safe":true}}'
# A routine original arrives after the health snapshot and before the writer
# stops. Model the resulting changed decision on the source with a marker.
health 1 '{"rollback":{"safe":true}}'
printf '%s\n' '{"rollback":{"safe":false,"goals_waiting_behind_routine":["cx"]}}' > "$T/ctl/unsafe"
sed -i '/^cur=/a case "$*" in *:1/v1/health*) if [ ! -f '"$T"'/observed ]; then cat '"$T"'/ctl/health-1; touch '"$T"'/observed; cp '"$T"'/ctl/unsafe '"$T"'/ctl/health-1; exit 0; fi;; esac' "$T/stub/curl"
sed -i '/^op=/a if [ "$op" = stop ] && [ "$1" = daimon-x ] && cmp -s '"$T"'/ctl/health-1 '"$T"'/ctl/unsafe; then touch '"$T"'/unsafe-at-stop; fi' "$T/stub/systemctl"
deploy --rollback
if [ -e "$T/unsafe-at-stop" ]; then echo "x unsafe at stop"; fi
echo "late: rc=$rc current=$(readlink "$R/current")"
ok "late unsafe status prevents a downgrade" '[ "$rc" = 5 ] && pinned x A && grep -qx x "$R/held-pending"'

sandbox stale A C clear
cp -a "$R/B" "$R/C"
echo '# third release' >>"$R/C/bin/daimon-entry"
# Only the first publication of previous fails. The old previous is C.
cat >"$T/stub/mv" <<MV
#!/bin/sh
case "\$*" in *previous.next*) if [ ! -e "$T/missed" ]; then touch "$T/missed"; exit 1; fi;; esac
exec /usr/bin/mv "\$@"
MV
chmod +x "$T/stub/mv"
touch "$T/ctl/fence-y-on-B"
deploy B
echo "previous: rc=$rc current=$(readlink "$R/current")"
ok "a failed previous update never rolls back to a third release" '[ "$rc" = 5 ] && [ "$(readlink "$R/current")" != C ] && ! grep -q "auto-rollback to C" "$T/run.log"'

sandbox switch A B clear
# Reload of the target fails. Restoring the source works but starting x fails.
sed -i '/^op=/a if [ "$op" = daemon-reload ] && [ "$(readlink '"$R"'/current)" = B ] && [ ! -e '"$T"'/missed ]; then touch '"$T"'/missed; exit 1; fi' "$T/stub/systemctl"
rm -r "$ST/daimon-y"
touch "$T/ctl/fail-start-daimon-x"
deploy --rollback
echo "restore: rc=$rc x=$(cat "$T/state/daimon-x")"
ok "the failed start during source recovery is explicit" '[ "$rc" = 5 ] && grep -q "RECOVERY FAILED" "$T/run.log" && grep -qx x "$R/held-pending"'
exit "$fail"
CHECK
PATH="$box/bin:$PATH" timeout 85 bash "$box/check" "$src"
