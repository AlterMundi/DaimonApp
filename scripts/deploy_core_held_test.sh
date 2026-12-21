#!/bin/bash
# deploy_core_held_test.sh [DEPLOY_CORE_SH]
# Sandbox check of deploy-core.sh's held-message guard (reviews r4 to r13 of #1838). DEPLOY_CORE_SH (default: the
# live /srv/development/debian/releases/daimon-core/deploy-core.sh) is only READ: copies run against throwaway
# releases dirs and HOMEs under mktemp, with systemctl and curl stubbed. Nothing live is touched.
# Releases: A knows held messages (marker + scripts/core_rollback_guard.py), B does not. Entries: x (port 1) and
# y (port 2). Scenarios:
#  1 rollback A -> B with x held: x stays pinned on A, y moves, exit 3, held-pending; deploying B again keeps x on
#    A (A's guard, though neither B nor current ships one); --rollback is refused while pending; after the hold is
#    resolved --resume moves x alone (y is not restarted, current stays B).
#  2 the same, then naming A abandons the pending deploy: x's stale hold record goes, y returns to A.
#  3 x becomes held during its idle wait: decided again once stopped, started again on A; x never names
#    current while current is B.
#  4 a forward deploy B -> A fails for y; on the automatic rollback x becomes held during its wait: it stays on A.
#  5 x's store is exclusively locked: not moved (fail closed), reported as unreadable (exit 4), not as a hold.
#  6-8 (r6) a unit lookup that fails (also on --resume) and a failed reload abort before current moves (exit 5);
#    a retry reloads the pins. 9-10 a failed stop, and a failed recovery of a late hold, are failures (exit 5),
#    never a switch (13: also on an automatic rollback). 11-12 --resume touches only the pending entries and
#    keeps a failed one until it is open.
#  14 (r7) a writer that never comes to rest is not interrupted: a bounded wait, exit 5. 15 one deploy at a time.
#  16-20 (#1840) off a wake-class release onto one without it: rollback.safe true at rest proceeds; false,
#    missing, an error, no JSON or no answer keeps the entry on its release (exit 5, pending); a source before the
#    field, or a target with it, is not asked.
#  21-24 (r8) the automatic rollback goes to the captured source, a failed publication puts previous back,
#    held-pending survives into the rollback, a wake-class source that cannot answer on its stopped store keeps x;
#    25 safety that changes between the health check and the stop is decided on the stopped store.
#  26-29 (r9) a deploy never edits a goal (a human pause and a loop brake survive); a listed entry whose entry.json
#    is gone stays pending as a FAILURE on an automatic rollback, a named deploy and --resume.
#  30-32 (r10) such an entry's units are pinned to the release they run before current moves, and a later --resume
#    or named deploy asks the guard for it (config gone, or naming no release); a listed entry already on the
#    target leaves held-pending only if the guard passes.
#  33-35 (#1844) onto a release without the media format, the source's rollback-check on the stopped entry: a
#    blocker (or any answer but {"ok":true}) keeps it on its source (exit 5, pending); ok moves it, checking a
#    staged entry.json.next once installed; a target with the format, or a source without the subcommand, is not
#    asked.
#  36-37 (r11) a staged entry.json.next that cannot be installed (its backup or its rename failing) never lets the
#    target start: recovered on the source, staged file kept, exit 5; the media check is of the active config, after
#    any hook; a listed entry with no guard anywhere stays pending (exit 5), on --resume and a named deploy.
#  38-42 (r12) every check reads the store the target opens: an active or staged config (or a hook) naming another
#    store directory is refused (kept on the source); a failed switch, or a failed set-aside of the staged file,
#    restores and verifies the source's own entry.json before any start on it (else left stopped) and puts the
#    staged file back on its own; a failed start whose source config cannot be restored is not rolled back
#    automatically; any pin written is reloaded before current moves, also with no guard.
#  43-48 (r13) y fails on B and the automatic rollback undoes only what the run moved: x held on A, or recovered there
#    after a failed set-aside, is never restarted with its staged file (nor its hook run); x left stopped (its config
#    not verified back) blocks the rollback and every later run leaves it and its backup untouched; x that moved with
#    a staged config returns with its own entry.json.before-B; a staged store path through a release alias, and a hook
#    that sets a hold, are refused (the final checks run after every install and hook); #1862: the source's
#    rollback-check on every downgrade (also between media-aware releases, a --resume of one and the automatic
#    rollback) and onto a release without the publication hold.
#  SabioAstra's r7 and r8 probes, kept verbatim: scripts/sabioastra-1838-r7-probes.sh and -r8-probes.sh
#  DEPLOY_CORE_SH (from the repository root).
set -u
SRC=${1:-/srv/development/debian/releases/daimon-core/deploy-core.sh}
HERE=$(cd "$(dirname "$0")" && pwd)
[ -r "$SRC" ] || { echo "FAIL: cannot read $SRC"; exit 1; }
grep -q core_rollback_guard "$SRC" || { echo "FAIL: $SRC has no held-message guard (see docs/runbooks/deploy-core-held.patch)"; exit 1; }
TOP=$(mktemp -d "${TMPDIR:-/tmp}/deploy-held.XXXXXXXX"); trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$TOP"' EXIT
fail=0
ok() { if eval "$2"; then echo "ok: $1"; else echo "FAIL: $1"; sed 's/^/    | /' $T/run.log; fail=1; fi; }

# sandbox NAME CURRENT PREVIOUS X_HELD: a fresh releases dir, HOME and stubs under $TOP/NAME; sets T R U ST.
sandbox() {
  T=$TOP/$1 R=$TOP/$1/daimon-core U=$TOP/$1/home/.config/systemd/user ST=$TOP/$1/home/.local/state
  mkdir -p $R/A/bin $R/A/scripts $R/B/bin $U $ST $T/stub $T/ctl
  # A's entry also answers `rollback-safe ENTRY.json` (#1840) from what its health says now (ctl/health-PORT).
  cat > $R/A/bin/daimon-entry <<A
#!/bin/sh
# daimon-store-features: handover-turn held-originals
if [ "\$1" = rollback-safe ]; then
  port=\$(python3 -I -c "import json,sys;print(json.load(open(sys.argv[1]))['status'].split(':')[1])" "\$2") || exit 4
  [ -f $T/ctl/health-\$port ] || { echo '{"safe":false,"error":"no store"}'; exit 4; }
  exec python3 -I -c "import json,sys
r = json.load(open(sys.argv[1])).get('rollback', {})
print(json.dumps(r)); sys.exit(0 if r.get('safe') is True else 3)" $T/ctl/health-\$port
fi
# ... and \`rollback-check CONFIG\` (#1844) from ctl/rbcheck-PORT, noting the config it was given (ctl/rbcheck-asked-PORT).
if [ "\$1" = rollback-check ]; then
  port=\$(python3 -I -c "import json,sys;print(json.load(open(sys.argv[1]))['status'].split(':')[1])" "\$2") || exit 1
  echo "\$2" > $T/ctl/rbcheck-asked-\$port
  # As the real one: a setting an earlier entry refuses blocks.
  if grep -q '"max_file_bytes"' "\$2"; then echo '{"ok":false,"blockers":["remove \`max_file_bytes\` from the configuration"]}'; exit 1; fi
  [ -f $T/ctl/rbcheck-\$port ] || { echo '{"ok":false,"error":"no store"}'; exit 1; }
  echo 'a warning on stderr' >&2
  exec python3 -I -c "import json,sys
r = json.load(open(sys.argv[1])); print(json.dumps(r)); sys.exit(0 if r.get('ok') is True else 1)" $T/ctl/rbcheck-\$port
fi
A
  printf '#!/bin/sh\n# an older core\n' > $R/B/bin/daimon-entry
  chmod +x $R/A/bin/daimon-entry $R/B/bin/daimon-entry
  cp "$HERE/core_rollback_guard.py" $R/A/scripts/
  ln -s $2 $R/current; echo $3 > $R/previous
  # systemctl: units run (state/) unless stopped; ctl/fail-OP-UNIT, ctl/fail-daemon-reload[-once] inject failures;
  # ctl/hold-x-on-reload-B: a writer still alive holds x's message at a reload while current is B.
  mkdir -p $T/state
  cat > $T/stub/systemctl <<S
#!/bin/bash
echo "\$* | current=\$(readlink $R/current) x-names-current=\$(grep -c '$R/current/' $U/daimon-x.service)" >> $T/systemctl.log
[ "\$1" = --user ] && shift
op=\$1; shift; rc=0
state() { cat $T/state/\$1 2>/dev/null || { [ -e $U/\$1.service ] && echo active || echo inactive; }; }
case \$op in
  cat) for u; do { [ -e $U/\$u.service ] && [ ! -e $T/ctl/fail-cat-\$u ]; } || rc=1; done;;
  stop) for u; do if [ -e $T/ctl/fail-stop-\$u ] || [ -e $T/ctl/fail-stop-\$u-on-\$(readlink $R/current) ]; then rc=1; else echo inactive > $T/state/\$u; fi; done;;
  start) for u; do if [ -e $T/ctl/fail-start-\$u ]; then rc=1; echo failed > $T/state/\$u; else echo active > $T/state/\$u; fi; done;;
  daemon-reload)
    if [ -e $T/ctl/fail-daemon-reload-once ]; then rm -f $T/ctl/fail-daemon-reload-once; rc=1; fi
    [ -e $T/ctl/fail-daemon-reload ] && rc=1
    if [ -e $T/ctl/hold-x-on-reload-\$(readlink $R/current) ]; then
      rm -f $T/ctl/hold-x-on-reload-*; python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 1
    fi;;
  is-active) for u; do s=\$(state \$u); echo \$s; [ "\$s" = active ] || rc=3; done;;
esac
exit \$rc
S
  cat > $T/stub/curl <<S
#!/bin/sh
cur=\$(readlink $R/current)
case "\$*" in
  *:1/v1/observe*)
    if [ -e $T/ctl/hold-x ] || { [ -e $T/ctl/hold-x-on-\$cur ]; }; then
      rm -f $T/ctl/hold-x $T/ctl/hold-x-on-\$cur; python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 1
    fi;;
esac
y=open; [ -e $T/ctl/fence-y-on-\$cur ] && y=fenced
x=open; [ -e $T/ctl/fence-x-on-\$cur ] && x=fenced
turns=; case "\$*" in *:1/v1/observe*) [ -e $T/ctl/busy-x ] && turns='{"state":"running"}';; esac
case "\$*" in
  *observe*) echo "{\"turns\":[\$turns],\"deliveries\":[],\"conversations\":[{\"id\":\"cx\",\"session_state\":\"\$x\"},{\"id\":\"cy\",\"session_state\":\"\$y\"}]}";;
  *v1/health*) port=\$(echo "\$*" | sed -E 's#.*127[.]0[.]0[.]1:([0-9]+)/.*#\\1#')
    # ctl/on-health-PORT-REL: runs once, at that entry's health call while current is REL.
    hook=$T/ctl/on-health-\$port-\$cur; [ -f \$hook ] && { mv -f \$hook \$hook.ran; sh \$hook.ran; }
    if [ -e $T/ctl/health-\$port ]; then cat $T/ctl/health-\$port
    elif [ -e $T/ctl/health-down-\$port ]; then exit 7
    else echo ok; fi;;
  *) echo ok;;
esac
S
  cat > $T/hold.py <<'P'
import json, sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("update docs set body=? where kind='original' and id='o1'",
          (json.dumps({"id": "o1", "conversation": "cx", "held": sys.argv[2] == "1", "phase": {"phase": "unanswered", "turn": "t1"}}),))
c.commit()
P
  # cp and mv: ctl/fail-cp-before fails the copy of x's entry.json to entry.json.before-*, ctl/fail-mv-entry a
  # rename onto x's entry.json; everything else is the real command.
  cat > $T/stub/cp <<S
#!/bin/sh
for a; do last=\$a; done
case "\$last" in *daimon-x/entry.json.before-*) [ -e $T/ctl/fail-cp-before ] && exit 1;; esac
# ctl/fail-cp-restore: a copy FROM x's entry.json.before-* (the source's configuration put back) fails.
src=; prev=; for a; do src=\$prev; prev=\$a; done
case "\$src" in *daimon-x/entry.json.before-*) [ -e $T/ctl/fail-cp-restore ] && exit 1;; esac
exec /usr/bin/cp "\$@"
S
  cat > $T/stub/mv <<S
#!/bin/sh
for a; do last=\$a; done
case "\$last" in */daimon-x/entry.json) [ -e $T/ctl/fail-mv-entry ] && exit 1;; esac
# ctl/fail-mv-next: putting x's staged file back fails; ctl/fail-mv-aside: setting it aside fails.
case "\$last" in */daimon-x/entry.json.next) [ -e $T/ctl/fail-mv-next ] && exit 1;; esac
case "\$last" in */daimon-x/entry.json.next.installed-*) [ -e $T/ctl/fail-mv-aside ] && exit 1;; esac
exec /usr/bin/mv "\$@"
S
  chmod +x $T/stub/systemctl $T/stub/curl $T/stub/cp $T/stub/mv
  local n port=0
  for n in x y; do
    port=$((port+1)); S=$ST/daimon-$n; mkdir -p $S/core
    printf '{"dir":"%s/core","status":"127.0.0.1:%s","conversation":{"id":"c%s"},"adapter":{"program":"%s/current/bin/daimon-entry"}}\n' $S $port $n $R > $S/entry.json
    printf '[Service]\nExecStart=%s/current/bin/daimon-entry %s/entry.json\n' $R $S > $U/daimon-$n.service
    printf '[Service]\nExecStart=%s/current/bin/daimon-entry relay\n' $R > $U/daimon-$n-relay.service
    python3 -I - "$S/core/core.sqlite" <<'P'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1]); c.execute("pragma journal_mode=wal")
c.execute("create table docs(kind text, id text, body text, primary key(kind,id))")
c.execute("insert into docs values('original','o1','{}')"); c.commit()
P
    python3 -I $T/hold.py $S/core/core.sqlite 0
  done
  [ "$4" = held ] && python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 1
  sed "s#^R=.*#R=$R#" "$SRC" > $T/deploy-core.sh; chmod +x $T/deploy-core.sh
}
# deploy ARGS...: runs the sandbox's copy; rc in $rc; this run's log in $T/run.log.
deploy() {
  local before; before=$(cat $R/deploy-log.txt 2>/dev/null | wc -l)
  : > $T/systemctl.log
  HOME=$T/home PATH=$T/stub:$PATH VERIFY_TRIES=1 timeout 120 $T/deploy-core.sh "$@" > $T/out.txt 2>&1; rc=$?
  tail -n +$((before+1)) $R/deploy-log.txt > $T/run.log 2>/dev/null
}
# wake_aware: release A's entry has the wake class (#1840) and answers rollback.safe; B does not.
wake_aware() { printf '# goals_waiting_behind_routine\n' >> $R/A/bin/daimon-entry; }
# media_aware REL...: those releases' entries have #1844's media format (and answer rollback-check: only A's does).
media_aware() { local r; for r; do printf '# usage: daimon-entry rollback-check <config.json>\n' >> $R/$r/bin/daimon-entry; done; }
# rbcheck PORT JSON: what A's rollback-check answers for that entry.
rbcheck() { printf '%s\n' "$2" > $T/ctl/rbcheck-$1; }
# health PORT JSON: what that entry's /v1/health answers.
health() { printf '%s\n' "$2" > $T/ctl/health-$1; }
pinned() { grep -q "$R/$2/bin/daimon-entry" $ST/daimon-$1/entry.json && grep -q "$R/$2/bin" $U/daimon-$1.service && grep -q "$R/$2/bin" $U/daimon-$1-relay.service; }
oncurrent() { grep -q "$R/current/bin" $ST/daimon-$1/entry.json && grep -q "$R/current/bin" $U/daimon-$1.service; }

echo "== 1: rollback with x held, B again, --rollback refused, --resume"
sandbox s1 A B held
deploy --rollback
ok "exit 3 (held)" '[ $rc = 3 ]'
ok "current -> B, previous A" '[ "$(readlink $R/current)" = B ] && [ "$(cat $R/previous)" = A ]'
ok "x pinned to A (entry.json and units)" 'pinned x A'
ok "x has rollback-held.txt" '[ -s $ST/daimon-x/rollback-held.txt ]'
ok "log: x held" 'grep -q "x: HELD for a human decision, not moved to B (stays on A)" $T/run.log'
ok "x not stopped" '! grep -q "stop daimon-x" $T/systemctl.log'
ok "y moved to current" 'grep -q "y: changed" $T/run.log && oncurrent y && [ ! -e $ST/daimon-y/rollback-held.txt ]'
ok "held-pending: B, x" '[ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
deploy B
ok "B again while held: exit 3" '[ $rc = 3 ]'
ok "B again: x still pinned to A, record kept, not stopped" 'pinned x A && [ -s $ST/daimon-x/rollback-held.txt ] && ! grep -q "stop daimon-x" $T/systemctl.log'
ok "B again: y unchanged, previous still A" 'grep -q "y: unchanged" $T/run.log && [ "$(cat $R/previous)" = A ]'
deploy --rollback
ok "--rollback refused while pending" '[ $rc = 1 ] && [ "$(readlink $R/current)" = B ] && grep -q "pending for held entries (x )" $T/out.txt'
python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 0
deploy --resume
ok "--resume after the hold is resolved: exit 0" '[ $rc = 0 ]'
ok "--resume: current stays B" '[ "$(readlink $R/current)" = B ]'
ok "--resume: x moved to current, record and pending gone" 'oncurrent x && [ ! -e $ST/daimon-x/rollback-held.txt ] && [ ! -e $R/held-pending ]'
ok "--resume: y not touched" '! grep -q "y:" $T/run.log && ! grep -q "daimon-y" $T/systemctl.log'
deploy --resume
ok "--resume with nothing pending: refused" '[ $rc = 1 ]'

echo "== 2: naming A abandons the pending deploy"
sandbox s2 A B held
deploy --rollback
ok "rollback held: exit 3" '[ $rc = 3 ]'
deploy A
ok "A: exit 0, current A" '[ $rc = 0 ] && [ "$(readlink $R/current)" = A ]'
ok "A: x unchanged, its stale record gone, pending gone" 'grep -q "x: unchanged" $T/run.log && [ ! -e $ST/daimon-x/rollback-held.txt ] && [ ! -e $R/held-pending ]'
ok "A: y back on current (A)" 'grep -q "y: changed" $T/run.log && oncurrent y'

echo "== 3: x becomes held during its idle wait"
sandbox s3 A B clear
touch $T/ctl/hold-x
deploy --rollback
ok "exit 3 (held)" '[ $rc = 3 ]'
ok "log: held at its stop" 'grep -q "x: HELD for a human decision, not moved to B (stays on A): held: .*(at its stop)" $T/run.log'
ok "x stopped, then started again, pinned to A" 'grep -q "^--user stop daimon-x daimon-x-relay" $T/systemctl.log && grep -q "^--user start daimon-x-relay daimon-x" $T/systemctl.log && pinned x A'
ok "x never named current while current was B" '! grep -q "current=B x-names-current=[1-9]" $T/systemctl.log'
ok "x pinned before current moved" 'grep -q "^--user daemon-reload | current=A x-names-current=0" $T/systemctl.log'
ok "held-pending: B, x; y moved" '[ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && oncurrent y'

echo "== 4: automatic rollback, x becomes held during its wait"
sandbox s4 B none clear
touch $T/ctl/fence-y-on-A $T/ctl/hold-x-on-B
deploy A
ok "the deploy to A failed for y and rolled back" 'grep -q "FAILED current=A: y fenced" $T/run.log && grep -q "auto-rollback to B" $T/run.log'
ok "exit 3 (held), current B" '[ $rc = 3 ] && [ "$(readlink $R/current)" = B ]'
ok "x held at its stop, pinned to A" 'grep -q "x: HELD for a human decision, not moved to B (stays on A)" $T/run.log && pinned x A'
ok "held-pending: B, x; y back on current" '[ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && oncurrent y'

echo "== 5: x's store exclusively locked"
sandbox s5 A B held
python3 -I -c "
import sqlite3, sys, time
c = sqlite3.connect(sys.argv[1], isolation_level=None); c.execute('pragma locking_mode=exclusive'); c.execute('begin exclusive')
c.execute(\"update docs set body=body where kind='original'\"); open(sys.argv[2], 'w').close(); time.sleep(300)" $ST/daimon-x/core/core.sqlite $T/ctl/locked &
LOCKER=$!
for i in $(seq 50); do [ -e $T/ctl/locked ] && break; sleep 0.1; done
deploy --rollback
kill $LOCKER 2>/dev/null; wait $LOCKER 2>/dev/null
ok "exit 4 (unreadable)" '[ $rc = 4 ]'
ok "log: x not moved, store unreadable, not a hold" 'grep -q "x: NOT MOVED: its store could not be read (an error, not a hold), not moved to B (stays on A): unreadable" $T/run.log && ! grep -q "x: HELD" $T/run.log'
ok "x pinned to A, y moved" 'pinned x A && oncurrent y'

echo "== 6 (r6 #1): the unit lookup of a held x fails"
sandbox s6 A B held
touch $T/ctl/fail-cat-daimon-x
deploy --rollback
ok "aborted with exit 5 before current moved" '[ $rc = 5 ] && [ "$(readlink $R/current)" = A ] && grep -q "ABORTED: the unit of x cannot be inspected" $T/run.log'
ok "nothing restarted, no pending deploy" '! grep -q " stop " $T/systemctl.log && [ ! -e $R/held-pending ]'

echo "== 7 (r6 #1): the unit lookup fails during --resume"
sandbox s7 A B held
deploy --rollback
ok "rollback held: exit 3, pending B x" '[ $rc = 3 ] && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
touch $T/ctl/fail-cat-daimon-x
deploy --resume
ok "--resume aborted (exit 5), pending kept, x still pinned to A" '[ $rc = 5 ] && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && pinned x A'

echo "== 8 (r6 #1): a failed reload of the pins, then a retry"
sandbox s8 A B clear
touch $T/ctl/fail-daemon-reload-once
deploy --rollback
ok "first run aborted (exit 5) on A" '[ $rc = 5 ] && [ "$(readlink $R/current)" = A ] && grep -q "ABORTED: the service manager did not reload the pins" $T/run.log'
deploy --rollback
ok "the retry reloads the pins before current moves" '[ $rc = 0 ] && grep -q "^--user daemon-reload | current=A x-names-current=0" $T/systemctl.log && [ "$(readlink $R/current)" = B ]'

echo "== 9 (r6 #2): x's stop fails; a surviving writer holds a message later"
sandbox s9 A B clear
touch $T/ctl/fail-stop-daimon-x $T/ctl/hold-x-on-reload-B
deploy --rollback
ok "exit 5, reported as a failure" '[ $rc = 5 ] && grep -q "FAILURE x: could not be stopped" $T/run.log && ! grep -q "x: HELD" $T/run.log'
ok "x kept on A, never named current while current was B, not started on B" 'pinned x A && ! grep -q "current=B x-names-current=[1-9]" $T/systemctl.log'
ok "x pending; y moved" '[ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && oncurrent y'

echo "== 10 (r6 #2): x becomes held during its wait and its recovery on A fails"
sandbox s10 A B clear
touch $T/ctl/hold-x $T/ctl/fail-start-daimon-x
deploy --rollback
ok "exit 5, the hold kept and the failed recovery said" '[ $rc = 5 ] && grep -q "x: HELD for a human decision" $T/run.log && grep -q "FAILURE x: RECOVERY FAILED: not back on A" $T/run.log && ! grep -q "started again on A" $T/run.log'
ok "x pinned to A and pending" 'pinned x A && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'

echo "== 11 (r6 #3): --resume leaves the staged configuration of a completed entry alone"
sandbox s11 A B held
deploy --rollback
python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 0
echo '{"staged": true}' > $ST/daimon-y/entry.json.next
deploy --resume
ok "--resume: exit 0, x moved" '[ $rc = 0 ] && oncurrent x'
ok "--resume: y untouched (not stopped, its entry.json.next kept)" '! grep -q "daimon-y" $T/systemctl.log && [ -e $ST/daimon-y/entry.json.next ] && ! grep -q "y:" $T/run.log'

echo "== 12 (r6 #3): a failed entry stays pending until its session is open"
sandbox s12 A B held
deploy --rollback
python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 0
touch $T/ctl/fence-x-on-B
deploy --resume
ok "--resume: exit 1, x pending, current B" '[ $rc = 1 ] && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && [ "$(readlink $R/current)" = B ]'
deploy --resume
ok "--resume again: x unchanged but fenced, still pending (exit 1)" '[ $rc = 1 ] && grep -q "x: unchanged, but its session is fenced: kept pending" $T/run.log && [ -e $R/held-pending ]'
deploy B
ok "naming B: still not done (exit 1, pending kept)" '[ $rc = 1 ] && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
rm -f $T/ctl/fence-x-on-B
deploy --resume
ok "once open, with no guard to ask (x is on B, which ships none): exit 5, still pending (r11)" '[ $rc = 5 ] && grep -q "FAILURE x: pending, and noguard" $T/run.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
cp $R/A/scripts/core_rollback_guard.py $R/
deploy --resume
ok "once open: exit 0, pending gone" '[ $rc = 0 ] && [ ! -e $R/held-pending ]'

echo "== 13 (r6 #2): on the automatic rollback, x's stop fails"
sandbox s13 B none clear
touch $T/ctl/fence-y-on-A $T/ctl/fail-stop-daimon-x-on-B
deploy A
ok "rolled back automatically; exit 5 for x's stop" 'grep -q "auto-rollback to B" $T/run.log && [ $rc = 5 ] && grep -q "FAILURE x: could not be stopped" $T/run.log'
ok "x kept on A, never started on B; pending B x" 'pinned x A && ! grep -q "start daimon-x-relay daimon-x | current=B x-names-current=[1-9]" $T/systemctl.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'

echo "== 14 (r7 #4): x never comes to rest while its writer runs"
sandbox s14 A B clear
touch $T/ctl/busy-x
DEPLOY_IDLE_MAX=9 deploy --rollback
ok "bounded: exit 5, kept on A, not stopped" '[ $rc = 5 ] && grep -q "FAILURE x: no idle moment within 9 s" $T/run.log && pinned x A && ! grep -q "stop daimon-x" $T/systemctl.log'
ok "x pending; y moved" '[ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && oncurrent y'

echo "== 15 (r7 #1): one deploy at a time"
sandbox s15 A B held
flock $R/.deploy.lock sleep 20 &
LOCKER=$!
sleep 0.5
deploy --rollback
ok "a second deploy is refused (exit 5), nothing changed" '[ $rc = 5 ] && grep -q "another deploy-core.sh is running" $T/out.txt && [ "$(readlink $R/current)" = A ] && [ ! -s $T/systemctl.log ]'
kill $LOCKER 2>/dev/null; wait $LOCKER 2>/dev/null

echo "== 16 (#1840 gate): rollback.safe true at rest: the downgrade proceeds"
sandbox s16 A B clear
wake_aware; health 1 '{"rollback":{"safe":true,"goals_waiting_behind_routine":[]}}'; health 2 '{"rollback":{"safe":true,"goals_waiting_behind_routine":[]}}'
deploy --rollback
ok "exit 0, x and y on current (B)" '[ $rc = 0 ] && oncurrent x && oncurrent y && grep -q "x: rollback.safe is true at rest on A" $T/run.log'
ok "asked before the stop" 'awk "/x: rollback.safe is true/{a=NR} /x: restart into current=B/{b=NR} END{exit !(a && b && a<b)}" $T/run.log'

echo "== 17 (#1840 gate): rollback.safe false: x stays on A"
sandbox s17 A B clear
wake_aware; health 1 '{"rollback":{"safe":false,"goals_waiting_behind_routine":["g1"]}}'; health 2 '{"rollback":{"safe":true,"goals_waiting_behind_routine":[]}}'
deploy --rollback
ok "exit 5, a FAILURE naming the goals" '[ $rc = 5 ] && grep -q "FAILURE x: rollback.safe is false {\"goals_waiting_behind_routine\": \[\"g1\"\]} at rest on A" $T/run.log'
ok "x pinned to A, not stopped; pending B x; y moved" 'pinned x A && ! grep -q "stop daimon-x" $T/systemctl.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && oncurrent y'

echo "== 18 (#1840 gate): the field missing, an error, or no answer: refused"
for kind in missing error nojson unreachable; do
  sandbox s18-$kind A B clear
  wake_aware; health 2 '{"rollback":{"safe":true}}'
  case $kind in
    missing) health 1 '{"status":"ok"}';;
    error) health 1 '{"rollback":{"safe":false,"error":"the core did not answer"}}';;
    nojson) health 1 'ok';;
    unreachable) touch $T/ctl/health-down-1;;
  esac
  deploy --rollback
  ok "$kind: exit 5, x kept on A and not stopped, pending" '[ $rc = 5 ] && grep -q "FAILURE x: rollback.safe is" $T/run.log && pinned x A && ! grep -q "stop daimon-x" $T/systemctl.log && grep -qx x $R/held-pending'
done

echo "== 19 (#1840 gate): a source release before the field is not asked"
sandbox s19 A B clear
touch $T/ctl/health-down-1 $T/ctl/health-down-2
deploy --rollback
ok "exit 0 with health unreachable; x moved" '[ $rc = 0 ] && oncurrent x && ! grep -q "rollback.safe" $T/run.log'

echo "== 20 (#1840 gate): onto a release with the wake class: not asked"
sandbox s20 B none clear
wake_aware; touch $T/ctl/health-down-1 $T/ctl/health-down-2
deploy A
ok "exit 0, x and y on A" '[ $rc = 0 ] && oncurrent x && oncurrent y && ! grep -q "rollback.safe" $T/run.log'

echo "== 21 (r8 #1): the automatic rollback goes to the release this run replaced, not to what previous says"
sandbox s21 A C clear
cp -a $R/B $R/C; echo '# third release' >> $R/C/bin/daimon-entry
# While y starts on B, something writes C into previous.
sed -i '/^op=/a if [ "$op" = start ] && [ "$1" = daimon-y-relay ] && [ "$(readlink '"$R"'/current)" = B ]; then echo C > '"$R"'/previous; fi' $T/stub/systemctl
touch $T/ctl/fence-y-on-B
deploy B
ok "auto-rollback to A (the captured source), never to C" 'grep -q "auto-rollback to A" $T/run.log && [ "$(readlink $R/current)" = A ] && ! grep -q "current: B -> C" $T/run.log'

echo "== 22 (r8 #1): a failed publication puts previous back"
sandbox s22 A C clear
cp -a $R/B $R/C
mkdir $R/current.tmp
deploy B
ok "exit 5, current A, previous C again" '[ $rc = 5 ] && [ "$(readlink $R/current)" = A ] && [ "$(cat $R/previous)" = C ] && grep -q "previous restored to C" $T/run.log'

echo "== 23 (r8 #1): held-pending is kept for the automatic rollback to account for"
sandbox s23 A B held
cp -a $R/A $R/D; echo '# an unaware build' > $R/D/bin/daimon-entry; chmod +x $R/D/bin/daimon-entry; rm -rf $R/D/scripts
touch $T/ctl/fence-y-on-D
deploy D
ok "run 1 held x and rolled back to A" 'grep -q "x: HELD for a human decision, not moved to D" $T/run.log && grep -q "auto-rollback to A" $T/run.log'
ok "the rollback accounted for x (listed, unchanged, open) and y; exit 0, no pending" '[ $rc = 0 ] && grep -q "x: unchanged between D and A" $T/run.log && [ "$(readlink $R/current)" = A ] && [ ! -e $R/held-pending ] && oncurrent y'

echo "== 24 (r8 #2): a wake-class source that cannot answer on its stopped store"
sandbox s24 A B clear
wake_aware; health 1 '{"rollback":{"safe":true}}'; health 2 '{"rollback":{"safe":true}}'
sed -i 's/^if \[ "\$1" = rollback-safe \]; then$/if [ "$1" = rollback-safe ] \&\& false; then/' $R/A/bin/daimon-entry
deploy --rollback
ok "exit 5: not safe on the stopped store, back on A, pending" '[ $rc = 5 ] && grep -q "FAILURE x: rollback.safe is not true on its stopped store" $T/run.log && grep -q "back on A: session=open" $T/run.log && pinned x A && grep -qx x $R/held-pending'

echo "== 25 (r8 #2): safe when observed, unsafe by the time the writer is stopped (TOCTOU)"
sandbox s25 A B clear
wake_aware; health 1 '{"rollback":{"safe":true,"goals_waiting_behind_routine":[]}}'; health 2 '{"rollback":{"safe":true}}'
# A goal is admitted behind a routine turn between the health observation and the stop of x's writer.
sed -i '/^op=/a if [ "$op" = stop ] \&\& [ "$1" = daimon-x ]; then echo '"'"'{"rollback":{"safe":false,"goals_waiting_behind_routine":["g9"]}}'"'"' > '"$T"'/ctl/health-1; fi' $T/stub/systemctl
deploy --rollback
ok "exit 5: the stopped store says g9, x recovered on A, nothing switched for x, pending" '[ $rc = 5 ] && grep -q "FAILURE x: rollback.safe is not true on its stopped store (source A said, exit 3: .*g9" $T/run.log && grep -q "back on A: session=open" $T/run.log && pinned x A && grep -qx x $R/held-pending'

# goal STORE JSON: puts the conversation's goal doc; goalis STORE PYEXPR: checks it (g is the goal's body).
goal() { python3 -I - "$1" "$2" <<'P'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1]); c.execute("insert or replace into docs values('goal','cx',?)", (sys.argv[2],)); c.commit()
P
}
goalis() { python3 -I -c "import json,sqlite3,sys
g = json.loads(sqlite3.connect(sys.argv[1]).execute(\"select body from docs where kind='goal' and id='cx'\").fetchone()[0])
sys.exit(0 if $2 else 1)" "$1"; }
# restore_goal_helper: the live switch directory's restore-goal.py (sha256 9d4b60f7...), verbatim, in the sandbox.
restore_goal_helper() {
  mkdir -p $ST/daimon-rewrite/switch
  cat > $ST/daimon-rewrite/switch/restore-goal.py <<'P'
#!/usr/bin/python3 -I
"""restore-goal.py STORE CONV: while the entry is stopped, set the conversation's goal back to active (revision+1)."""
import json, sqlite3, sys
store, conv = sys.argv[1], sys.argv[2]
c = sqlite3.connect(store)
body = c.execute("select body from docs where kind='goal' and id=?", (conv,)).fetchone()
if not body:
    sys.exit("no goal")
g = json.loads(body[0])
g["status"] = "active"; g["revision"] += 1; g["braked"] = None; g["paused_by"] = None
c.execute("update docs set body=? where kind='goal' and id=?", (json.dumps(g, ensure_ascii=False), conv))
c.commit()
print(f"goal {conv} active revision {g['revision']}")
P
  chmod +x $ST/daimon-rewrite/switch/restore-goal.py
}

echo "== 26 (r9 #1): a human pause made before the stop survives the deploy"
sandbox s26 A B clear
wake_aware; restore_goal_helper
health 1 '{"rollback":{"safe":true,"goals_waiting_behind_routine":[]}}'; health 2 '{"rollback":{"safe":true}}'
goal $ST/daimon-x/core/core.sqlite '{"status":"active","revision":1,"braked":null,"paused_by":null,"waiting":{"kind":"human"}}'
# The human pauses the goal after the health observation, before x's writer stops.
cat > $T/pause.json <<'P'
{"status":"paused","revision":2,"braked":null,"paused_by":{"human":"100"},"waiting":null}
P
sed -i '/^op=/a if [ "$op" = stop ] \&\& [ "$1" = daimon-x ]; then python3 -I -c "import sqlite3,sys;c=sqlite3.connect(sys.argv[1]);c.execute(\\"update docs set body=? where kind=\x27goal\x27 and id=\x27cx\x27\\",(open(sys.argv[2]).read(),));c.commit()" '"$ST"'/daimon-x/core/core.sqlite '"$T"'/pause.json; fi' $T/stub/systemctl
deploy --rollback
ok "x moved; its goal still paused by the human at revision 2" '[ $rc = 0 ] && oncurrent x && goalis $ST/daimon-x/core/core.sqlite "g[\"status\"] == \"paused\" and g[\"revision\"] == 2 and g[\"paused_by\"] == {\"human\": \"100\"}" && ! grep -q "goal: goal" $T/run.log'

echo "== 27 (r9 #1): a loop brake survives the deploy"
sandbox s27 A B clear
restore_goal_helper
goal $ST/daimon-x/core/core.sqlite '{"status":"active","revision":1,"braked":{"turns":20},"paused_by":null,"waiting":null}'
deploy B
ok "x moved; its goal keeps revision 1 and its brake" '[ $rc = 0 ] && oncurrent x && goalis $ST/daimon-x/core/core.sqlite "g[\"revision\"] == 1 and g[\"braked\"] == {\"turns\": 20}" && ! grep -q "goal: goal" $T/run.log'

echo "== 28 (r9 #2): a pending entry whose entry.json is gone during the run is kept by the automatic rollback"
sandbox s28 A B held
cp -a $R/A $R/D; echo '# an unaware build' > $R/D/bin/daimon-entry; chmod +x $R/D/bin/daimon-entry; rm -rf $R/D/scripts
touch $T/ctl/fence-y-on-D
# At y's first start on D, x's entry.json is moved aside.
sed -i '/^op=/a if [ "$op" = start ] \&\& [ "$1" = daimon-y-relay ] \&\& [ "$(readlink '"$R"'/current)" = D ]; then mv -f '"$ST"'/daimon-x/entry.json '"$ST"'/daimon-x/entry.json.aside 2>/dev/null; fi' $T/stub/systemctl
deploy D
ok "rolled back to A with y open; x a FAILURE, exit 5, still pending" '[ $rc = 5 ] && grep -q "auto-rollback to A" $T/run.log && [ "$(readlink $R/current)" = A ] && oncurrent y && grep -q "FAILURE x: is pending but .*daimon-x/entry.json is gone" $T/run.log && [ "$(head -1 $R/held-pending)" = A ] && grep -qx x $R/held-pending'

echo "== 29 (r9 #2): naming the release, or --resume, with a listed entry.json gone keeps it pending"
sandbox s29 A B held
deploy B
ok "run 1: x held, pending B x" '[ $rc = 3 ] && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
mv $ST/daimon-x/entry.json $ST/daimon-x/entry.json.aside
deploy B
ok "named deploy: exit 5, x a FAILURE, pending B x" '[ $rc = 5 ] && grep -q "FAILURE x: is pending but .*daimon-x/entry.json is gone" $T/run.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
deploy --resume
ok "--resume: exit 5, pending B x" '[ $rc = 5 ] && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'

# r10: x (listed) loses its config at its last health call on A, after its writer opened, with a held message
# then; its relay failed, so the run rolls back to B. KIND gone: entry.json moved aside; norel: it names no release.
r10_run1() {
  sandbox $1 B none clear
  cp $ST/daimon-x/entry.json $T/x-entry.json
  touch $T/ctl/fail-start-daimon-x-relay
  case $2 in
    gone) echo "python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 1; mv -f $ST/daimon-x/entry.json $ST/daimon-x/entry.json.aside" > $T/ctl/on-health-1-A;;
    norel) echo "python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 1; sed -i 's#$R/current/bin/daimon-entry#/usr/bin/false#' $ST/daimon-x/entry.json" > $T/ctl/on-health-1-A;;
  esac
  deploy A
}
r10_repair() { cp $T/x-entry.json $ST/daimon-x/entry.json; rm -f $T/ctl/fail-start-daimon-x-relay; echo active > $T/state/daimon-x-relay; }
xon() { grep -q "$R/$1/bin/daimon-entry" $U/daimon-x.service && grep -q "$R/$1/bin" $U/daimon-x-relay.service && ! grep -q "$R/current/" $U/daimon-x.service $U/daimon-x-relay.service; }
for kind in gone norel; do
  echo "== 30-$kind (r10): a listed entry whose config is unusable keeps its units on its release; --resume asks the guard"
  r10_run1 s30-$kind $kind
  ok "$kind: rolled back to B, exit 5, y on B, pending B x, x's units pinned to A (not current)" '[ $rc = 5 ] && grep -q "auto-rollback to B" $T/run.log && [ "$(readlink $R/current)" = B ] && oncurrent y && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && xon A && grep -q "FAILURE x: is pending but .*; its units stay on A" $T/run.log'
  r10_repair
  deploy --resume
  ok "$kind: config back, --resume: x held on A (guard 3), exit 3, pending B x" '[ $rc = 3 ] && grep -q "x: HELD for a human decision, not moved to B" $T/run.log && xon A && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'

  echo "== 31-$kind (r10): the same, then the release named again"
  r10_run1 s31-$kind $kind
  r10_repair
  deploy B
  ok "$kind: named deploy: x held on A, exit 3, pending B x" '[ $rc = 3 ] && grep -q "x: HELD for a human decision, not moved to B" $T/run.log && xon A && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
done

echo "== 32 (r10): a listed entry already on the target leaves held-pending only if the guard passes"
sandbox s32 B none held
# x reached B with a held message (as through the r9 hole); the guard is installed beside the deploy script.
cp $R/A/scripts/core_rollback_guard.py $R/
printf 'B\nx\n' > $R/held-pending
deploy --resume
ok "x unchanged on B with a held message: exit 3, pending B x, never 'unchanged ... not restarted'" '[ $rc = 3 ] && grep -q "x: HELD for a human decision" $T/run.log && ! grep -q "x: unchanged between" $T/run.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 0
deploy --resume
ok "once resolved: exit 0, held-pending gone" '[ $rc = 0 ] && grep -q "x: unchanged between B and B" $T/run.log && [ ! -e $R/held-pending ]'

echo "== 33 (#1844): onto a release without the media format, a blocking rollback-check keeps x on its source"
sandbox s33 A B clear
media_aware A
rbcheck 1 '{"ok":false,"blockers":["an original that waits carries a kept file"]}'; rbcheck 2 '{"ok":true,"blockers":[]}'
deploy --rollback
ok "exit 5: x recovered on A (verified), pending, the blocker said; y moved to B" '[ $rc = 5 ] && grep -q "FAILURE x: rollback-check does not pass on its stopped store (source A said, exit 1: .*kept file" $T/run.log && grep -q "back on A: session=open" $T/run.log && pinned x A && grep -qx x $R/held-pending && oncurrent y && [ "$(readlink $R/current)" = B ]'
rbcheck 1 'not json'
deploy --resume
ok "an answer that is not {\"ok\":true} also keeps it: exit 5, pending" '[ $rc = 5 ] && grep -q "FAILURE x: rollback-check does not pass" $T/run.log && pinned x A && grep -qx x $R/held-pending'

echo "== 34 (#1844): rollback-check ok: the entries move; a staged entry.json.next is checked once installed"
sandbox s34 A B clear
media_aware A
rbcheck 1 '{"ok":true,"blockers":[]}'; rbcheck 2 '{"ok":true,"blockers":[]}'
cp $ST/daimon-x/entry.json $ST/daimon-x/entry.json.next
deploy --rollback
ok "exit 0, x and y on B, each checked on its active entry.json (x's the installed staged one)" '[ $rc = 0 ] && oncurrent x && oncurrent y && [ "$(grep -c "rollback-check passes on its stopped store (A, the active entry.json)" $T/run.log)" = 2 ] && [ "$(cat $T/ctl/rbcheck-asked-1)" = $ST/daimon-x/entry.json ] && [ "$(cat $T/ctl/rbcheck-asked-2)" = $ST/daimon-y/entry.json ] && [ ! -e $ST/daimon-x/entry.json.next ] && [ -e $ST/daimon-x/entry.json.next.installed-B ]'

echo "== 35 (#1844): not asked on an upgrade onto a release that has the media format, nor from a source without it"
sandbox s35 A none clear
media_aware A B
deploy B
ok "upgrade to a target with #1844: exit 0, x and y on B, never asked" '[ $rc = 0 ] && oncurrent x && oncurrent y && ! ls $T/ctl/rbcheck-asked-* >/dev/null 2>&1 && ! grep -q "rollback-check" $T/run.log'
sandbox s35b A B clear
# Neither release carries the marker (A's binary would still answer if it were asked).
deploy --rollback
ok "source without the subcommand: exit 0, moved, never asked" '[ $rc = 0 ] && oncurrent x && oncurrent y && ! ls $T/ctl/rbcheck-asked-* >/dev/null 2>&1 && ! grep -q "rollback-check" $T/run.log'

# r11: x's active entry.json carries max_file_bytes (A's rollback-check refuses it); the staged one does not.
r11_sandbox() {
  sandbox $1 A B clear
  media_aware A
  rbcheck 1 '{"ok":true,"blockers":[]}'; rbcheck 2 '{"ok":true,"blockers":[]}'
  cp $ST/daimon-x/entry.json $ST/daimon-x/entry.json.next
  python3 -I -c "import json,sys;p=sys.argv[1];c=json.load(open(p));c['max_file_bytes']=1;open(p,'w').write(json.dumps(c))" $ST/daimon-x/entry.json
}
# x never started through current (B): every start of x names its own release.
nob() { ! grep -q "start daimon-x-relay daimon-x | .*x-names-current=[1-9]" $T/systemctl.log; }
for fault in cp-before mv-entry; do
  echo "== 36-$fault (r11 #1): the staged config cannot be installed ($fault): the target never starts"
  r11_sandbox s36-$fault
  touch $T/ctl/fail-$fault
  deploy --rollback
  ok "$fault: exit 5, x recovered on A, never started on B, staged kept, active unchanged, pending; y moved" '[ $rc = 5 ] && grep -q "FAILURE x: entry.json.next could not be installed" $T/run.log && ! grep -q "entry.json.next installed" $T/run.log && grep -q "back on A: session=open" $T/run.log && nob && pinned x A && [ -e $ST/daimon-x/entry.json.next ] && grep -q max_file_bytes $ST/daimon-x/entry.json && grep -qx x $R/held-pending && oncurrent y'
done

echo "== 36-hook (r11 #1): a hook changes the installed config: the check is of what the target would start with"
r11_sandbox s36-hook
printf '#!/bin/sh\npython3 -I -c "import json,sys;p=sys.argv[1];c=json.load(open(p));c[\\"max_file_bytes\\"]=1;open(p,\\"w\\").write(json.dumps(c))" "$1/entry.json"\n' > $ST/daimon-x/entry.json.next.hook
chmod +x $ST/daimon-x/entry.json.next.hook
deploy --rollback
ok "exit 5, the active config refused, entry.json put back, staged kept, x recovered on A, never on B" '[ $rc = 5 ] && grep -q "FAILURE x: rollback-check does not pass on its stopped store (source A said, exit 1: .*max_file_bytes.*the staged file is kept" $T/run.log && cmp -s $ST/daimon-x/entry.json $ST/daimon-x/entry.json.before-B && grep -q "back on A: session=open" $T/run.log && nob && pinned x A && [ -e $ST/daimon-x/entry.json.next ] && grep -qx x $R/held-pending'

echo "== 36-ok (r11 #1): installed and checked: it moves with the staged config"
r11_sandbox s36-ok
deploy --rollback
ok "exit 0, x on B with the staged config (no max_file_bytes), checked on the active entry.json" '[ $rc = 0 ] && oncurrent x && ! grep -q max_file_bytes $ST/daimon-x/entry.json && grep -q "rollback-check passes on its stopped store (A, the active entry.json)" $T/run.log && [ ! -e $ST/daimon-x/entry.json.next ]'

echo "== 37 (r11 #2): a listed entry with no guard anywhere stays pending (case 32 without the guard beside the script)"
sandbox s37 B none held
printf 'B\nx\n' > $R/held-pending
deploy --resume
ok "--resume: exit 5, x a FAILURE (no guard), pending B x" '[ $rc = 5 ] && grep -q "FAILURE x: pending, and noguard: no core_rollback_guard.py" $T/run.log && ! grep -q "x: unchanged between" $T/run.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
deploy B
ok "named deploy: exit 5, pending B x" '[ $rc = 5 ] && grep -q "FAILURE x: pending, and noguard" $T/run.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'
cp $R/A/scripts/core_rollback_guard.py $R/
deploy --resume
ok "with the guard beside the script: held (exit 3), still pending" '[ $rc = 3 ] && grep -q "x: HELD for a human decision" $T/run.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'

# r12 helpers. only_x: the sandbox without y. staged_x: x's staged config, marked. held_store DIR: a store there
# with o1 held. xstarts: how many times x was started in this deploy.
only_x() { rm -rf $ST/daimon-y $U/daimon-y.service $U/daimon-y-relay.service; }
staged_x() { python3 -I -c "import json,sys;c=json.load(open(sys.argv[1]));c['staged']=1;open(sys.argv[2],'w').write(json.dumps(c))" $ST/daimon-x/entry.json $ST/daimon-x/entry.json.next; }
held_store() { mkdir -p $1 && cp $ST/daimon-x/core/core.sqlite $1/ && python3 -I $T/hold.py $1/core.sqlite 1; }
setdir() { python3 -I -c "import json,sys;c=json.load(open(sys.argv[1]));c['dir']=sys.argv[2];open(sys.argv[1],'w').write(json.dumps(c))" "$1" "$2"; }
xstarts() { grep -c "start daimon-x-relay daimon-x " $T/systemctl.log; }

for where in staged active; do
  echo "== 38-$where (r12 #1): the $where config opens another store (held there): refused before the stop"
  sandbox s38-$where A B clear
  cp $R/A/scripts/core_rollback_guard.py $R/
  held_store $ST/daimon-x/restored
  staged_x
  case $where in staged) setdir $ST/daimon-x/entry.json.next $ST/daimon-x/restored;; active) setdir $ST/daimon-x/entry.json $ST/daimon-x/restored;; esac
  deploy --rollback
  ok "$where: exit 5, x not stopped and pinned to A, pending; y moved" '[ $rc = 5 ] && grep -q "FAILURE x: not moved to B: entry.json.* opens the store in .*restored" $T/run.log && ! grep -q "stop daimon-x " $T/systemctl.log && [ "$(xstarts)" = 0 ] && pinned x A && grep -qx x $R/held-pending && oncurrent y'
done
echo "== 38-resume (r12, own pass): a named deploy of a listed entry whose staged config opens another store"
sandbox s38-resume A B clear
only_x; cp $R/A/scripts/core_rollback_guard.py $R/
printf 'B\nx\n' > $R/held-pending
staged_x; setdir $ST/daimon-x/entry.json.next $ST/daimon-x/restored
held_store $ST/daimon-x/restored
deploy B
ok "refused before any stop or start, kept pending" '[ $rc = 5 ] && grep -q "FAILURE x: not moved to B: entry.json.next opens the store in" $T/run.log && ! grep -q "stop daimon-x " $T/systemctl.log && [ "$(xstarts)" = 0 ] && grep -qx x $R/held-pending'
echo "== 38-unchanged (r12, own pass): a listed entry already on the target whose config opens another store (held there)"
sandbox s38-unchanged B none clear
only_x; cp $R/A/scripts/core_rollback_guard.py $R/
held_store $ST/daimon-x/restored; setdir $ST/daimon-x/entry.json $ST/daimon-x/restored
printf 'B\nx\n' > $R/held-pending
deploy --resume
ok "--resume: exit 5, kept (the guard could not be bound to the store it opens), never cleared" '[ $rc = 5 ] && grep -q "FAILURE x: its checks cannot be bound to its store" $T/run.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ]'

echo "== 38-hook (r12 #1): a hook points the installed config at another store: the source's config back, x on A"
sandbox s38-hook A B clear
cp $R/A/scripts/core_rollback_guard.py $R/
held_store $ST/daimon-x/restored
staged_x
printf '#!/bin/sh\npython3 -I -c "import json,sys;p=sys.argv[1];c=json.load(open(p));c[\\"dir\\"]=sys.argv[2];open(p,\\"w\\").write(json.dumps(c))" "$1/entry.json" "$1/restored"\n' > $ST/daimon-x/entry.json.next.hook
chmod +x $ST/daimon-x/entry.json.next.hook
deploy --rollback
ok "exit 5, not bound to the checked store, entry.json the source's, staged kept, back on A, never on B" '[ $rc = 5 ] && grep -q "FAILURE x: the configuration it would start with is not bound to the checked store" $T/run.log && cmp -s $ST/daimon-x/entry.json $ST/daimon-x/entry.json.before-B && [ -e $ST/daimon-x/entry.json.next ] && grep -q "back on A: session=open" $T/run.log && nob && pinned x A && grep -qx x $R/held-pending'

# r12 #2: x alone, staged; its hook arms a failure of the next reload (the switch's).
r12_switch() {
  sandbox $1 A B clear
  only_x; staged_x
  printf '#!/bin/sh\ntouch %s/ctl/fail-daemon-reload-once\n' $T > $ST/daimon-x/entry.json.next.hook; chmod +x $ST/daimon-x/entry.json.next.hook
}
echo "== 39-plain (r12 #2): the switch fails: the source's config and pins back, verified, the staged file back"
r12_switch s39-plain
deploy --rollback
ok "exit 5, restored (entry.json = before-B, staged back), back on A, never on B" '[ $rc = 5 ] && grep -q "FAILURE x: the switch to B, its reload or current failed; its entry.json and pins to A are restored; the staged file is back as entry.json.next" $T/run.log && cmp -s $ST/daimon-x/entry.json $ST/daimon-x/entry.json.before-B && [ -e $ST/daimon-x/entry.json.next ] && grep -q "back on A: session=open" $T/run.log && nob && pinned x A && grep -qx x $R/held-pending'
echo "== 39-cp (r12 #2): the switch fails and the source's config cannot be copied back: left stopped, never started"
r12_switch s39-cp
touch $T/ctl/fail-cp-restore
deploy --rollback
ok "exit 5, x never started (not on A with the staged config, not on B), left stopped, staged back, pending" '[ $rc = 5 ] && grep -q "FAILURE x: the switch to B failed and the source.s entry.json could not be restored (kept: .*entry.json.before-B.*); left stopped.*the staged file is back as entry.json.next" $T/run.log && [ "$(xstarts)" = 0 ] && [ -e $ST/daimon-x/entry.json.next ] && grep -qx x $R/held-pending'
echo "== 39-mv (r12 #2): the switch fails and the staged file cannot be put back: said, the source recovered"
r12_switch s39-mv
touch $T/ctl/fail-mv-next
deploy --rollback
ok "exit 5, back on A with its own config, the staged file named where it is" '[ $rc = 5 ] && grep -q "the staged file could NOT be put back (it is entry.json.next.installed-B)" $T/run.log && cmp -s $ST/daimon-x/entry.json $ST/daimon-x/entry.json.before-B && [ -e $ST/daimon-x/entry.json.next.installed-B ] && grep -q "back on A: session=open" $T/run.log && nob && grep -qx x $R/held-pending'

echo "== 40 (r12 #2): the staged file cannot be set aside after its checks: never a start on B, back on A"
sandbox s40 A B clear
only_x; staged_x
touch $T/ctl/fail-mv-aside
deploy --rollback
ok "exit 5, the source's config back, staged kept, back on A, never on B, pending" '[ $rc = 5 ] && grep -q "FAILURE x: the staged entry.json.next could not be set aside after its checks; entry.json is the source.s (the staged file is kept)" $T/run.log && cmp -s $ST/daimon-x/entry.json $ST/daimon-x/entry.json.before-B && [ -e $ST/daimon-x/entry.json.next ] && grep -q "back on A: session=open" $T/run.log && nob && pinned x A && grep -qx x $R/held-pending'

echo "== 41 (r12, own pass): a failed start whose source config cannot be restored is not rolled back automatically"
sandbox s41 A B clear
only_x; staged_x
touch $T/ctl/fence-x-on-B $T/ctl/fail-cp-restore
deploy B
ok "exit 5, NO auto-rollback (it would start A on B's config), current B, pending" '[ $rc = 5 ] && grep -q "could NOT be restored after the failed start" $T/run.log && grep -q "NO auto-rollback" $T/run.log && ! grep -q "auto-rollback to A" $T/run.log && [ "$(readlink $R/current)" = B ] && grep -qx x $R/held-pending'

echo "== 42 (r12 #3): with no guard, the pins written for a listed entry are still reloaded before current moves"
sandbox s42 B none clear
only_x
cp -a $R/B $R/C; echo '# C' >> $R/C/bin/daimon-entry
printf 'B\nx\n' > $R/held-pending
touch $T/ctl/fail-daemon-reload-once
deploy C
ok "B -> C: the reload was asked and failed: aborted, current B, pending B x" '[ $rc = 5 ] && grep -q "ABORTED: the service manager did not reload the pins" $T/run.log && [ "$(readlink $R/current)" = B ] && [ "$(cat $R/held-pending | tr "\n" " ")" = "B x " ] && grep -q "$R/B/bin/daimon-entry" $U/daimon-x.service'
sandbox s42b A B clear
only_x; rm -rf $R/A/scripts
printf 'B\nx\n' > $R/held-pending
touch $T/ctl/fail-daemon-reload-once
deploy B
ok "A -> B with A's guard unavailable: aborted at the reload, current A" '[ $rc = 5 ] && grep -q "ABORTED: the service manager did not reload the pins" $T/run.log && [ "$(readlink $R/current)" = A ]'

# r13 helpers. r13_sib NAME: A -> B by name (automatic rollback on), A media-aware, the guard beside the script; x has a
# staged copy of its config while its active one carries a source setting; y is fenced on B (the run rolls back).
# srcset FILE: FILE carries x's source setting.
r13_sib() {
  sandbox $1 A B clear
  cp $R/A/scripts/core_rollback_guard.py $R/
  media_aware A; rbcheck 1 '{"ok":true,"blockers":[]}'; rbcheck 2 '{"ok":true,"blockers":[]}'
  cp $ST/daimon-x/entry.json $ST/daimon-x/entry.json.next
  python3 -I -c "import json,sys;p=sys.argv[1];c=json.load(open(p));c['source_setting']=123456;open(p,'w').write(json.dumps(c))" $ST/daimon-x/entry.json
  touch $T/ctl/fence-y-on-B
}
srcset() { grep -q '"source_setting": 123456' "$1"; }
xstops() { grep -c "stop daimon-x daimon-x-relay" $T/systemctl.log; }

echo "== 43-held (r13 #1): y fails on B, x held on A all along: the rollback leaves x, its staged file and hook untouched"
r13_sib s43-held
python3 -I $T/hold.py $ST/daimon-x/core/core.sqlite 1
printf '#!/bin/sh\ntouch %s/ctl/hook-ran\n' $T > $ST/daimon-x/entry.json.next.hook; chmod +x $ST/daimon-x/entry.json.next.hook
deploy B
ok "rolled back to A; x never stopped or started, its own config, staged file and hook untouched; y back on A" 'grep -q "auto-rollback to A" $T/run.log && [ "$(readlink $R/current)" = A ] && [ "$(xstops)" = 0 ] && [ "$(xstarts)" = 0 ] && srcset $ST/daimon-x/entry.json && [ -e $ST/daimon-x/entry.json.next ] && [ -x $ST/daimon-x/entry.json.next.hook ] && [ ! -e $T/ctl/hook-ran ] && ! ls $ST/daimon-x/entry.json.next.installed-* >/dev/null 2>&1 && oncurrent y'
ok "x accounted for where it runs (unchanged on A, the guard of A), exit 0, nothing pending" '[ $rc = 0 ] && grep -q "x: unchanged between B and A" $T/run.log && [ ! -e $R/held-pending ]'

echo "== 43-stopped (r13 #1): y fails on B, x's set-aside and its config's restore fail: left stopped, no rollback starts it"
r13_sib s43-stopped
touch $T/ctl/fail-mv-aside $T/ctl/fail-cp-restore
deploy B
ok "exit 5, NO auto-rollback, x never started, its source config in entry.json.before-B, pending" '[ $rc = 5 ] && grep -q "FAILURE x: the staged entry.json.next could not be set aside after its checks; the source.s entry.json could NOT be put back" $T/run.log && grep -q "NO auto-rollback: left stopped" $T/run.log && ! grep -q "auto-rollback to A" $T/run.log && [ "$(xstarts)" = 0 ] && srcset $ST/daimon-x/entry.json.before-B && [ -e $ST/daimon-x/.deploy-unrecovered ] && grep -qx x $R/held-pending'

echo "== 43-aside (r13 #1): y fails on B, x's set-aside fails, its config restored: recovered once, never restarted with the stage"
r13_sib s43-aside
touch $T/ctl/fail-mv-aside
deploy B
ok "rolled back to A; x started once (its recovery), its own config, staged file kept, still a FAILURE (exit 5, pending A x)" 'grep -q "auto-rollback to A" $T/run.log && [ "$(xstarts)" = 1 ] && srcset $ST/daimon-x/entry.json && [ -e $ST/daimon-x/entry.json.next ] && ! ls $ST/daimon-x/entry.json.next.installed-A >/dev/null 2>&1 && [ $rc = 5 ] && grep -q "FAILURE x: not moved by the deploy this rollback undoes, and a FAILURE of the deploy this rollback undoes" $T/run.log && [ "$(cat $R/held-pending | tr "\n" " ")" = "A x " ] && oncurrent y'

echo "== 43-moved (r13 #1): y fails on B, x moved with its staged config: it returns to A with its own config"
r13_sib s43-moved
deploy B
ok "rolled back to A; x moved (staged config) and returned with entry.json.before-B, never a B stage on A" 'grep -q "auto-rollback to A" $T/run.log && [ "$(xstarts)" = 2 ] && grep -q "entry.json.before-B installed" $T/run.log && srcset $ST/daimon-x/entry.json && oncurrent x && [ -e $ST/daimon-x/entry.json.next.installed-B ] && ! srcset $ST/daimon-x/entry.json.next.installed-B && ! ls $ST/daimon-x/entry.json.next.installed-A >/dev/null 2>&1 && [ "$(readlink $R/current)" = A ] && oncurrent y && [ $rc = 0 ] && [ ! -e $R/held-pending ]'

echo "== 44 (r13 #1): the retry of an entry left stopped never overwrites its source config's backup nor starts it"
sandbox s44 A B clear
only_x; staged_x
python3 -I -c "import json,sys;p=sys.argv[1];c=json.load(open(p));c['source_setting']=123456;open(p,'w').write(json.dumps(c))" $ST/daimon-x/entry.json
touch $T/ctl/fail-mv-aside $T/ctl/fail-cp-restore
deploy --rollback
ok "run 1: exit 5, left stopped, the source config in entry.json.before-B" '[ $rc = 5 ] && grep -q "left stopped" $T/run.log && [ "$(xstarts)" = 0 ] && srcset $ST/daimon-x/entry.json.before-B'
rm -f $T/ctl/fail-mv-aside $T/ctl/fail-cp-restore
deploy --resume
ok "--resume: exit 5, x untouched (never stopped, started or installed), entry.json.before-B still its source config" '[ $rc = 5 ] && grep -q "FAILURE x: left stopped by an earlier run, its configuration not verified back" $T/run.log && [ "$(xstarts)" = 0 ] && [ "$(xstops)" = 0 ] && srcset $ST/daimon-x/entry.json.before-B && grep -qx x $R/held-pending'
deploy B
ok "a named deploy: the same" '[ $rc = 5 ] && grep -q "FAILURE x: left stopped by an earlier run" $T/run.log && [ "$(xstarts)" = 0 ] && srcset $ST/daimon-x/entry.json.before-B'

echo "== 45 (r13 #2): a staged dir through a release alias (A/data: the store; B/data: another, held) is refused before the stop"
sandbox s45 A B clear
only_x; cp $R/A/scripts/core_rollback_guard.py $R/
held_store $ST/daimon-x/restored
ln -s $ST/daimon-x/core $R/A/data; ln -s $ST/daimon-x/restored $R/B/data
staged_x; setdir $ST/daimon-x/entry.json.next $R/A/data
deploy --rollback
ok "exit 5, x never stopped nor started, not an absolute path outside the releases, pending" '[ $rc = 5 ] && grep -q "FAILURE x: not moved to B: entry.json.next names its store .*not an absolute path outside the releases" $T/run.log && [ "$(xstops)" = 0 ] && [ "$(xstarts)" = 0 ] && pinned x A && grep -qx x $R/held-pending'

echo "== 46 (r13 #2): a hook sets a hold in the store after the stopped-store guard: the final guard keeps x on A"
sandbox s46 A B clear
only_x; cp $R/A/scripts/core_rollback_guard.py $R/
staged_x
printf '#!/bin/sh\npython3 -I %s/hold.py "$1/core/core.sqlite" 1\n' $T > $ST/daimon-x/entry.json.next.hook; chmod +x $ST/daimon-x/entry.json.next.hook
deploy --rollback
ok "exit 3 (held), the source config back, staged kept, back on A, never on B, pending" '[ $rc = 3 ] && grep -q "x: HELD for a human decision, not moved to B (stays on A): held: .*after its configuration was installed" $T/run.log && cmp -s $ST/daimon-x/entry.json $ST/daimon-x/entry.json.before-B && [ -e $ST/daimon-x/entry.json.next ] && grep -q "back on A: session=open" $T/run.log && nob && pinned x A && grep -qx x $R/held-pending'

# #1862: pub_aware REL...: those releases' entries have the durable publication hold (`daimon-entry publication-hold`).
pub_aware() { local r; for r; do printf '# usage: daimon-entry publication-hold <config.json> status\n' >> $R/$r/bin/daimon-entry; done; }
PUBHOLD='{"ok":false,"blockers":["publication hold c1 (drain) holds this conversation'"'"'s journal"]}'
echo "== 47-rollback (#1862): both media-aware, a rollback: the source's rollback-check is asked, a publication hold keeps x"
sandbox s47-rollback A B clear
media_aware A B; pub_aware A
rbcheck 1 "$PUBHOLD"; rbcheck 2 '{"ok":true,"blockers":[]}'
deploy --rollback
ok "exit 5, x back on A (publication hold), y checked and moved, pending" '[ $rc = 5 ] && grep -q "FAILURE x: rollback-check does not pass on its stopped store (source A said, exit 1: .*publication hold c1" $T/run.log && grep -q "back on A: session=open" $T/run.log && nob && pinned x A && oncurrent y && [ -e $T/ctl/rbcheck-asked-2 ] && grep -qx x $R/held-pending'
deploy --resume
ok "--resume of that rollback asks again: exit 5, still pending" '[ $rc = 5 ] && grep -q "FAILURE x: rollback-check does not pass .*publication hold c1" $T/run.log && pinned x A && grep -qx x $R/held-pending'

echo "== 47-forward (#1862): onto a media-aware release without the publication hold: asked; onto one with it: not"
sandbox s47-forward A none clear
media_aware A B; pub_aware A
rbcheck 1 "$PUBHOLD"; rbcheck 2 '{"ok":true,"blockers":[]}'
deploy B
ok "B without the hold: exit 5, x kept on A, y moved" '[ $rc = 5 ] && grep -q "FAILURE x: rollback-check does not pass .*publication hold c1" $T/run.log && pinned x A && oncurrent y'
sandbox s47-upgrade A none clear
media_aware A B; pub_aware A B
rbcheck 1 "$PUBHOLD"; rbcheck 2 "$PUBHOLD"
deploy B
ok "B with the hold (an upgrade): exit 0, never asked" '[ $rc = 0 ] && oncurrent x && oncurrent y && ! ls $T/ctl/rbcheck-asked-* >/dev/null 2>&1'

echo "== 47-auto (#1862): the automatic rollback to a media-aware predecessor asks the release it leaves; a hold keeps x there"
sandbox s47-auto A none clear
cp $R/A/scripts/core_rollback_guard.py $R/
mkdir -p $R/C/bin; cp $R/A/bin/daimon-entry $R/C/bin/; media_aware A C; pub_aware C
rbcheck 1 "$PUBHOLD"; rbcheck 2 '{"ok":true,"blockers":[]}'
staged_x; touch $T/ctl/fence-y-on-C
deploy C
ok "x moved to C (an upgrade, not asked) with its staged config; y failed: rolled back to A" 'grep -q "current: A -> C" $T/run.log && grep -q "auto-rollback to A" $T/run.log && [ "$(readlink $R/current)" = A ]'
ok "x's return refused by C's rollback-check: back on C with the config it ran there, exit 5, pending A x; y back on A" '[ $rc = 5 ] && grep -q "FAILURE x: rollback-check does not pass on its stopped store (source C said, exit 1: .*publication hold c1" $T/run.log && pinned x C && cmp -s $ST/daimon-x/entry.json $ST/daimon-x/entry.json.before-A && grep -q "\"staged\": 1" $ST/daimon-x/entry.json && oncurrent y && [ "$(cat $R/held-pending | tr "\n" " ")" = "A x " ]'

echo "== 48-gone (r13, own pass): the source config a moved entry returns with is gone: it stays where it runs, pending"
r13_sib s48-gone
# At x's health check on B (after its start there), its entry.json.before-B disappears.
printf 'rm -f %s/entry.json.before-B\n' $ST/daimon-x > $T/ctl/on-health-1-B
deploy B
ok "rolled back; x pinned to B, never started on A with B's config, exit 5, pending A x; y back on A" 'grep -q "auto-rollback to A" $T/run.log && grep -q "FAILURE x: moved off A with a staged config, and the source.s own config it would return with (entry.json.before-B) is gone" $T/run.log && pinned x B && [ "$(xstarts)" = 1 ] && ! srcset $ST/daimon-x/entry.json && [ $rc = 5 ] && [ "$(cat $R/held-pending | tr "\n" " ")" = "A x " ] && oncurrent y'

echo "== 48-restaged (r13, own pass): a file staged for the rollback while x ran on B is never installed by it"
sandbox s48-restaged A B clear
touch $T/ctl/fence-y-on-B
# At x's health check on B, something stages a config (and a hook) for x.
printf 'cp %s/entry.json %s/entry.json.next; printf "{}" > %s/entry.json.next.marker; printf "#!/bin/sh\\ntouch %s/ctl/hook-ran\\n" > %s/entry.json.next.hook; chmod +x %s/entry.json.next.hook\n' $ST/daimon-x $ST/daimon-x $ST/daimon-x $T $ST/daimon-x $ST/daimon-x > $T/ctl/on-health-1-B
deploy B
ok "rolled back; x returned to A, the staged file and its hook kept and never run, exit 0" 'grep -q "auto-rollback to A" $T/run.log && oncurrent x && [ "$(readlink $R/current)" = A ] && grep -q "entry.json.next is kept, not installed" $T/run.log && [ -e $ST/daimon-x/entry.json.next ] && [ ! -e $T/ctl/hook-ran ] && ! ls $ST/daimon-x/entry.json.next.installed-* >/dev/null 2>&1 && [ $rc = 0 ]'

echo "== 48-marker (r13, own pass): the record of a move cannot be written: the switch is undone, x back on A"
sandbox s48-marker A B clear
only_x; mkdir $ST/daimon-x/.deploy-moved
deploy --rollback
ok "exit 5, x's entry.json and pins back to A, recovered there, never started on B" '[ $rc = 5 ] && grep -q "FAILURE x: the switch to B, its reload or current failed; its entry.json and pins to A are restored" $T/run.log && grep -q "back on A: session=open" $T/run.log && nob && pinned x A && grep -qx x $R/held-pending'

echo "== 48-returnfail (r13, own pass): a moved entry's return start fails: it keeps the source's own config for A"
r13_sib s48-returnfail
touch $T/ctl/fence-x-on-A
deploy B
ok "rolled back; x not open on A, its entry.json the source's own (never B's), exit 1, pending A x" 'grep -q "auto-rollback to A" $T/run.log && grep -q "FAIL x: session=fenced after restart into A" $T/run.log && srcset $ST/daimon-x/entry.json && ! grep -q "restored entry.json from entry.json.before-A" $T/run.log && [ $rc = 1 ] && grep -qx x $R/held-pending'

[ $fail = 0 ] || { echo "deploy held guard: FAILED"; exit 1; }
echo "deploy held guard: ok"
