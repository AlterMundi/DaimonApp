#!/bin/bash
# deploy_core_held_test.sh [DEPLOY_CORE_SH]
# Sandbox check of deploy-core.sh's held-message guard (review r4 of #1838). DEPLOY_CORE_SH (default: the live
# /srv/development/debian/releases/daimon-core/deploy-core.sh) is only READ: a copy runs against a throwaway
# releases dir and HOME under mktemp, with systemctl and curl stubbed. Nothing live is touched.
# Scenario: current=A (knows held messages: marker + scripts/core_rollback_guard.py), previous=B (does not);
# `--rollback` must leave entry x (its store holds a message) on A, pinned, with rollback-held.txt and exit 3,
# while entry y (nothing held) moves to B as before.
set -u
SRC=${1:-/srv/development/debian/releases/daimon-core/deploy-core.sh}
HERE=$(cd "$(dirname "$0")" && pwd)
[ -r "$SRC" ] || { echo "FAIL: cannot read $SRC"; exit 1; }
grep -q core_rollback_guard "$SRC" || { echo "FAIL: $SRC has no held-message guard (see docs/runbooks/deploy-core-held.patch)"; exit 1; }
T=$(mktemp -d "${TMPDIR:-/tmp}/deploy-held.XXXXXXXX"); trap 'rm -rf "$T"' EXIT
R=$T/daimon-core H=$T/home U=$T/home/.config/systemd/user ST=$T/home/.local/state STUB=$T/stub
mkdir -p $R/A/bin $R/A/scripts $R/B/bin $U $ST $STUB
printf '#!/bin/sh\n# daimon-store-features: handover-turn held-originals\n' > $R/A/bin/daimon-entry
printf '#!/bin/sh\n# an older core\n' > $R/B/bin/daimon-entry
chmod +x $R/A/bin/daimon-entry $R/B/bin/daimon-entry
cp "$HERE/core_rollback_guard.py" $R/A/scripts/
ln -s A $R/current; echo B > $R/previous
printf '#!/bin/sh\n[ "$2" = is-active ] && { echo active; echo active; }\nexit 0\n' > $STUB/systemctl
cat > $STUB/curl <<'C'
#!/bin/sh
case "$*" in *observe*) echo '{"turns":[],"deliveries":[],"conversations":[{"id":"cx","session_state":"open"},{"id":"cy","session_state":"open"}]}';; *) echo ok;; esac
C
chmod +x $STUB/systemctl $STUB/curl
for n in x y; do
  S=$ST/daimon-$n; mkdir -p $S/core
  printf '{"status":"127.0.0.1:1","conversation":{"id":"c%s"},"program":"%s/current/bin/daimon-entry"}\n' $n $R > $S/entry.json
  printf '[Service]\nExecStart=%s/current/bin/daimon-entry\n' $R > $U/daimon-$n.service
  printf '[Service]\nExecStart=%s/current/bin/daimon-entry relay\n' $R > $U/daimon-$n-relay.service
  python3 -I - "$S/core/core.sqlite" $n <<'P'
import json, sqlite3, sys
c = sqlite3.connect(sys.argv[1]); c.execute("create table docs(kind text, id text, body text, primary key(kind,id))")
held = sys.argv[2] == "x"
c.execute("insert into docs values('original','o1',?)", (json.dumps({"conversation": "c" + sys.argv[2], "held": held, "phase": {"phase": "unanswered", "turn": "t1"}}),))
c.commit()
P
done
sed "s#^R=.*#R=$R#" "$SRC" > $T/deploy-core.sh; chmod +x $T/deploy-core.sh
HOME=$H PATH=$STUB:$PATH VERIFY_TRIES=1 timeout 60 $T/deploy-core.sh --rollback; rc=$?
fail=0; ok() { if eval "$2"; then echo "ok: $1"; else echo "FAIL: $1"; fail=1; fi; }
ok "exit 3 (held)" '[ $rc = 3 ]'
ok "current -> B" '[ "$(readlink $R/current)" = B ]'
ok "x pinned to A (entry.json)" 'grep -q "$R/A/bin/daimon-entry" $ST/daimon-x/entry.json'
ok "x pinned to A (units)" 'grep -q "$R/A/bin" $U/daimon-x.service && grep -q "$R/A/bin" $U/daimon-x-relay.service'
ok "x has rollback-held.txt" '[ -s $ST/daimon-x/rollback-held.txt ]'
ok "log: x held" 'grep -q "x: HELD for a human decision, not moved to B" $R/deploy-log.txt'
ok "log: HELD summary" 'grep -q "HELD current=B: x" $R/deploy-log.txt'
ok "y moved to current" 'grep -q "y: changed" $R/deploy-log.txt && grep -q "$R/current/bin" $ST/daimon-y/entry.json && [ ! -e $ST/daimon-y/rollback-held.txt ]'
ok "y not held" '! grep -q "y: HELD" $R/deploy-log.txt'
[ $fail = 0 ] || { echo "--- log"; cat $R/deploy-log.txt; exit 1; }
echo "deploy held guard: ok"
