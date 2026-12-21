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
sandbox retry A B clear
rm -r "$ST/daimon-y"
touch "$T/ctl/fail-daemon-reload-once"
deploy --rollback
first=$rc
deploy --rollback
ok "single-entry retry reloads pins before publication" '[ "$first" = 5 ] && [ "$rc" = 0 ] && grep -q "^--user daemon-reload | current=A x-names-current=0" "$T/systemctl.log"'

sandbox staging A B held
deploy --rollback
python3 -I "$T/hold.py" "$ST/daimon-x/core/core.sqlite" 0
cp "$ST/daimon-y/entry.json" "$ST/daimon-y/entry.json.next"
printf '#!/bin/sh\ntouch %s/ran\n' "$T" >"$ST/daimon-y/entry.json.next.hook"
chmod +x "$ST/daimon-y/entry.json.next.hook"
deploy --resume
ok "resume preserves y's valid staged file and executable hook" '[ "$rc" = 0 ] && [ ! -e "$T/ran" ] && [ -f "$ST/daimon-y/entry.json.next" ] && [ -x "$ST/daimon-y/entry.json.next.hook" ]'

sandbox stop A B clear
touch "$T/ctl/fail-stop-daimon-x" "$T/ctl/hold-x-on-reload-B"
deploy --rollback
python3 -I "$HERE/core_rollback_guard.py" "$ST/daimon-x/core/core.sqlite" "$R/B" >/dev/null
guard=$?
ok "after failed stop the late hold really exists" '[ "$rc" = 5 ] && [ "$guard" = 3 ] && pinned x A'

sandbox publication A B held
deploy --rollback
cp -a "$R/A" "$R/C"
echo '# new aware build' >>"$R/C/bin/daimon-entry"
# Make replacement of the global symlink fail.
mkdir "$R/current.tmp"
deploy C
echo "publish rc=$rc link=$(readlink "$R/current")"
grep 'start daimon-x-relay' "$T/systemctl.log" || :
ok "a failed publication never starts held x on B" '[ "$rc" = 5 ] && pinned x A && ! grep -q "stop daimon-x" "$T/systemctl.log" && [ "$(readlink "$R/current")" = B ] && [ "$(cat "$R/previous")" = A ]'

sandbox interrupted A B held
deploy --rollback
cp -a "$R/A" "$R/C"
echo '# new aware build' >>"$R/C/bin/daimon-entry"
# Snapshot the durable state just before pending() cleans the former pending file.
cp "$R/held-pending" "$T/prior"
deploy C
cp "$T/prior" "$R/held-pending"
python3 -I "$T/hold.py" "$ST/daimon-y/core/core.sqlite" 1
deploy --resume
echo "stale resume rc=$rc link=$(readlink "$R/current")"
ok "a stale partial resume never republishes B under unlisted y" '[ "$rc" != 0 ] && [ "$(readlink "$R/current")" = C ] && ! grep -q "stop daimon-" "$T/systemctl.log"'

sandbox relay A B clear
touch "$T/ctl/fail-start-daimon-x-relay"
deploy --rollback
echo "relay rc=$rc units=$(cat "$T/state/daimon-x" "$T/state/daimon-x-relay" | xargs)"
ok "entry open and relay failed is an operational failure" '[ "$rc" = 5 ] && grep -qx x "$R/held-pending"'

sandbox down B none clear
# The writer fails to start on A. It would start normally on B.
sed -i '/^op=/a if [ "$op" = start ] && [ "$(readlink '"$R"'/current)" = B ]; then rm -f '"$T"'/ctl/fail-start-daimon-x; fi' "$T/stub/systemctl"
touch "$T/ctl/fail-start-daimon-x"
sed -i '/^cur=/a case "$*" in *:1/v1/observe*) if grep -qs failed '"$T"'/state/daimon-x; then echo "$cur" >> '"$T"'/observations; exit 7; fi;; esac' "$T/stub/curl"
HOME=$T/home PATH=$T/stub:$PATH VERIFY_TRIES=1 timeout 8 "$T/deploy-core.sh" A >"$T/out.txt" 2>&1
rc=$?
cp "$R/deploy-log.txt" "$T/run.log"
echo "failed writer rc=$rc observations by release"
sort "$T/observations" | uniq -c
ok "failed writer recovers or returns an actionable failure" '[ "$rc" != 124 ] && { { [ "$rc" = 5 ] && grep -qx x "$R/held-pending"; } || { [ "$(readlink "$R/current")" = B ] && [ "$(cat "$T/state/daimon-x")" = active ]; }; }'
exit "$fail"
CHECK
PATH="$box/bin:$PATH" timeout 85 bash "$box/check" "$src"
